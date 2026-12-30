//! The operator owns the listening path. A land gets only the open socket.
use super::AppServerTransport;
use rustix::net::AddressFamily;
use rustix::net::SocketType;
use rustix::net::sockopt::socket_acceptconn;
use rustix::net::sockopt::socket_domain;
use rustix::net::sockopt::socket_type;
use rustix::stdio::dup2_stdin;
use std::fs::File;
use std::io;
use std::os::fd::AsFd;
use std::os::unix::net::UnixListener;
use std::sync::Arc;

#[derive(Clone, Debug)]
pub struct LandListener(Arc<UnixListener>);

impl PartialEq for LandListener {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for LandListener {}

impl AppServerTransport {
    /// Consume the listener from systemd's StandardInput=socket before loading
    /// configuration or launching helpers. Never inherit it across exec.
    pub fn land() -> io::Result<Self> {
        // There is no constructible land listener without the process ceiling.
        match std::env::var("CODEX_LAND_ROLE").as_deref() {
            Ok("offline") => codex_http_client::disclosure::install_offline(),
            Ok("managed") => {
                let scope = std::fs::read("/etc/codex-land-scope.json")?;
                codex_http_client::disclosure::install_worker(
                    std::path::PathBuf::from("/etc/codex-grants/current"),
                    &scope,
                )
            }
            Ok("connected") => {
                let policy = std::fs::read("/etc/codex-land.json")?;
                codex_http_client::disclosure::install_connected(&policy)
            }
            _ => return Err(io::Error::other("missing land role")),
        }
        .map_err(io::Error::other)?;
        let input = io::stdin().as_fd().try_clone_to_owned()?;
        dup2_stdin(File::open("/dev/null")?)?;
        if socket_domain(&input)? != AddressFamily::UNIX
            || socket_type(&input)? != SocketType::STREAM
            || !socket_acceptconn(&input)?
        {
            return Err(io::Error::other("expected a listening Unix stream socket"));
        }
        let socket = UnixListener::from(input);
        socket.set_nonblocking(true)?;
        Ok(Self::Land(LandListener(Arc::new(socket))))
    }
}

impl LandListener {
    pub(super) fn listener(&self) -> io::Result<codex_uds::UnixListener> {
        codex_uds::UnixListener::from_std(self.0.try_clone()?)
    }
}
