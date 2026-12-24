//! Static reader. Stdin is a listening Unix socket. Stdout can submit proposals only.
mod document;
mod laws;
mod select;
mod transfer;
mod view;

use select::Query;
use serde::Deserialize;
use serde_json::Value;
use serde_json::json;
use std::io;
use std::io::Read;
use std::os::fd::AsFd;
use std::os::unix::net::UnixListener;
use std::os::unix::net::UnixStream;
use std::time::Duration;
use transfer::Review;
use view::Opening;
use view::Shelf;

#[derive(Deserialize)]
#[serde(tag = "tool", content = "arguments", deny_unknown_fields)]
enum Call {
    #[serde(rename = "web_open")]
    Open {
        targets: Vec<String>,
        focus: Option<String>,
    },
    #[serde(rename = "web_read")]
    Read {
        page: String,
        focus: Option<String>,
        find: Option<String>,
    },
}

fn handle(caller: &mut UnixStream, shelf: &mut Shelf) -> Result<Value, &'static str> {
    let mut size = [0; 4];
    caller
        .read_exact(&mut size)
        .map_err(|_| "Missing request.")?;
    let length = u32::from_be_bytes(size) as usize;
    if length > 65536 {
        return Err("Request too large.");
    }
    let mut body = vec![0; length];
    caller
        .read_exact(&mut body)
        .map_err(|_| "Incomplete request.")?;
    let call = serde_json::from_slice(&body)
        .map_err(|_| "Use web_open with targets or web_read with page.")?;
    match call {
        Call::Read { page, focus, find } => shelf.read(&page, Query::from_fields(find, focus)?),
        Call::Open { targets, focus } => {
            if !(1..=4).contains(&targets.len()) {
                return Err("Choose 1–4 targets.");
            }
            let query = Query::from_fields(None, focus)?;
            let budget = (4200 / targets.len()).min(2100);
            let mut results = vec![Value::Null; targets.len()];
            let mut proposals = Vec::new();
            let mut slots = Vec::new();
            for (index, raw) in targets.iter().enumerate() {
                match shelf.propose(raw, &query, budget) {
                    Ok(Opening::Local(card)) => results[index] = card,
                    Ok(Opening::Review(target)) => {
                        slots.push(index);
                        proposals.push(target);
                    }
                    Err(error) => results[index] = json!({"error":error}),
                }
            }
            if !proposals.is_empty() {
                let question = if let Query::Focus(q) = &query {
                    q.as_str()
                } else {
                    ""
                };
                let review = Review::start(caller, &proposals, question)
                    .map_err(|_| "Could not request review.")?;
                for (index, receipt) in slots.into_iter().zip(review) {
                    let result = receipt
                        .and_then(|a| shelf.add(a, query.clone(), budget).map_err(String::from));
                    results[index] =
                        result.unwrap_or_else(|error| json!({"target":index+1,"error":error}));
                }
            }
            Ok(json!({"results":results}))
        }
    }
}

fn main() -> io::Result<()> {
    let listener = UnixListener::from(io::stdin().as_fd().try_clone_to_owned()?);
    let mut shelf = Shelf::default();
    for incoming in listener.incoming() {
        let mut caller = incoming?;
        caller.set_read_timeout(Some(Duration::from_secs(3)))?;
        caller.set_write_timeout(Some(Duration::from_secs(3)))?;
        let result = handle(&mut caller, &mut shelf).unwrap_or_else(|error| json!({"error":error}));
        let _ = serde_json::to_writer(caller, &result);
    }
    Ok(())
}
