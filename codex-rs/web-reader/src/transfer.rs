//! One reply channel per target. The reader has no network or approval authority.
use crate::document::MAX_BODY;
use crate::laws;
use rustix::event::PollFd;
use rustix::event::PollFlags;
use rustix::event::Timespec;
use rustix::event::poll;
use rustix::net::SendAncillaryBuffer;
use rustix::net::SendAncillaryMessage;
use rustix::net::SendFlags;
use rustix::net::sendmsg;
use serde::Deserialize;
use serde::Serialize;
use std::io;
use std::io::BufRead;
use std::io::BufReader;
use std::io::IoSlice;
use std::io::Read;
use std::io::Write;
use std::mem::MaybeUninit;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::time::Duration;
use url::Url;

#[derive(Serialize)]
pub struct Target {
    pub url: String,
    pub source: String,
}

#[derive(Deserialize)]
pub struct Header {
    pub status: u16,
    #[serde(default)]
    pub mime: String,
    #[serde(default)]
    pub charset: String,
    pub location: Option<String>,
    pub length: usize,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Receipt {
    Response(Header),
    Error { error: String },
}

pub struct Acquisition {
    pub url: Url,
    pub header: Header,
    pub body: Vec<u8>,
}

pub struct Review<'a> {
    caller: &'a UnixStream,
    replies: std::vec::IntoIter<UnixStream>,
}

fn check(caller: &UnixStream, wait: Option<&UnixStream>) -> bool {
    let mut fds = [
        PollFd::new(caller, PollFlags::IN),
        PollFd::new(wait.unwrap_or(caller), PollFlags::IN),
    ];
    let timeout = Timespec {
        tv_sec: if wait.is_some() { 220 } else { 0 },
        tv_nsec: 0,
    };
    poll(&mut fds, Some(&timeout)).is_ok()
        && fds[0].revents().is_empty()
        && (wait.is_none() || !fds[1].revents().is_empty())
}

impl<'a> Review<'a> {
    pub fn start(caller: &'a UnixStream, targets: &[Target], focus: &str) -> io::Result<Self> {
        let payload = serde_json::to_vec(&(targets, focus))?;
        let (replies, peers): (Vec<_>, Vec<_>) = (0..targets.len())
            .map(|_| UnixStream::pair())
            .collect::<io::Result<Vec<_>>>()?
            .into_iter()
            .unzip();
        let fds: Vec<_> = peers.iter().map(AsFd::as_fd).collect();
        let mut buffer = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(4))];
        let mut control = SendAncillaryBuffer::new(&mut buffer);
        if !check(caller, None)
            || !control.push(SendAncillaryMessage::ScmRights(&fds))
            || sendmsg(
                io::stdout(),
                &[IoSlice::new(&payload)],
                &mut control,
                SendFlags::NOSIGNAL,
            )? != payload.len()
        {
            return Err(io::Error::other("review unavailable"));
        }
        Ok(Self {
            caller,
            replies: replies.into_iter(),
        })
    }
}

impl Iterator for Review<'_> {
    type Item = Result<Acquisition, String>;
    fn next(&mut self) -> Option<Self::Item> {
        self.replies.next().map(|reply| receive(self.caller, reply))
    }
}

fn receive(caller: &UnixStream, reply: UnixStream) -> Result<Acquisition, String> {
    if !check(caller, Some(&reply)) {
        return Err("Review cancelled.".into());
    }
    let failed = |_| "No complete transfer receipt.".to_owned();
    reply
        .set_read_timeout(Some(Duration::from_secs(4)))
        .map_err(failed)?;
    let mut input = BufReader::new(reply);
    let mut line = String::new();
    (&mut input)
        .take(8192)
        .read_line(&mut line)
        .map_err(failed)?;
    let (approved, reason): (Option<String>, String) =
        serde_json::from_str(&line).map_err(|_| "Review unavailable.")?;
    let Some(permit) = laws::issue(input, approved.is_some(), check(caller, None)) else {
        return Err(if approved.is_none() {
            reason
        } else {
            "Cancelled.".into()
        });
    };
    let mut input = permit.redeem();
    let url = approved
        .and_then(|s| Url::parse(&s).ok())
        .ok_or("Invalid review.")?;
    input.get_mut().write_all(b"1").map_err(failed)?;
    if !check(caller, Some(input.get_ref())) {
        return Err("Transfer cancelled.".into());
    }
    line.clear();
    (&mut input)
        .take(16384)
        .read_line(&mut line)
        .map_err(failed)?;
    let header = match serde_json::from_str(&line).map_err(|_| "Transfer failed or timed out.")? {
        Receipt::Response(h) => h,
        Receipt::Error { error } => return Err(error),
    };
    if header.length > MAX_BODY {
        return Err("Response too large.".into());
    }
    let mut body = vec![0; header.length];
    input.read_exact(&mut body).map_err(failed)?;
    Ok(Acquisition { url, header, body })
}
