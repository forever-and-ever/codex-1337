use std::fmt;
use std::io;
use std::io::ErrorKind;
use std::process::ExitStatus;
use std::process::Stdio;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use codex_app_server_protocol::InitializeParams;
#[cfg(target_os = "linux")]
use codex_utils_pty::death_anchor::anchored;
#[cfg(target_os = "linux")]
use codex_utils_pty::process_group::set_parent_death_signal;
use serde::Deserialize;
use serde::Serialize;
use tokio::io::AsyncReadExt;
use tokio::process::Child;
use tokio::process::ChildStderr;
use tokio::process::Command;
use tokio::sync::oneshot;
use tokio::task::AbortHandle;
use tokio::task::JoinHandle;
use tokio::time::timeout;
use tokio_tungstenite::client_async_with_config;
use tokio_tungstenite::tungstenite::Error as WebSocketError;
use tokio_tungstenite::tungstenite::error::ProtocolError;
use tracing::warn;

use super::RemoteAppServerClient;
use super::UDS_WEBSOCKET_HANDSHAKE_URL;
use super::remote_websocket_config;
use super::websocket_request;

const STARTUP_TIMEOUT: Duration = Duration::from_secs(20);
const DIAGNOSTIC_GRACE: Duration = Duration::from_millis(250);
const MAX_DIAGNOSTIC_BYTES: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct SshAlias(String);

#[derive(Debug, thiserror::Error)]
#[error(
    "SSH aliases must start with an ASCII letter or digit and contain only ASCII letters, digits, dots, hyphens, or underscores"
)]
pub struct InvalidSshAlias;

impl FromStr for SshAlias {
    type Err = InvalidSshAlias;

    fn from_str(alias: &str) -> Result<Self, Self::Err> {
        Self::validate(alias)?;
        Ok(Self(alias.to_owned()))
    }
}

impl TryFrom<String> for SshAlias {
    type Error = InvalidSshAlias;

    fn try_from(alias: String) -> Result<Self, Self::Error> {
        Self::validate(&alias)?;
        Ok(Self(alias))
    }
}

impl SshAlias {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn validate(alias: &str) -> Result<(), InvalidSshAlias> {
        let mut bytes = alias.bytes();
        if bytes
            .next()
            .is_some_and(|byte| byte.is_ascii_alphanumeric())
            && bytes.all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
        {
            Ok(())
        } else {
            Err(InvalidSshAlias)
        }
    }
}

impl fmt::Display for SshAlias {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SshConnectionFailure {
    Retryable,
    ActionRequired,
}

#[derive(Debug, thiserror::Error)]
#[error("SSH app server @{alias}: {source}{diagnostic}")]
struct SshError {
    alias: SshAlias,
    failure: SshConnectionFailure,
    source: io::Error,
    diagnostic: String,
}

pub fn ssh_connection_failure(error: &io::Error) -> Option<SshConnectionFailure> {
    error
        .get_ref()?
        .downcast_ref::<SshError>()
        .map(|error| error.failure)
}

pub(super) struct SshWorker {
    abort: AbortHandle,
    monitor: JoinHandle<()>,
}

impl Drop for SshWorker {
    fn drop(&mut self) {
        self.abort.abort();
    }
}

impl SshWorker {
    pub(super) async fn wait_reaped(&mut self) -> io::Result<()> {
        (&mut self.monitor).await.map_err(io::Error::other)
    }
}

pub(super) struct SshProcess {
    _cancel_on_drop: oneshot::Sender<()>,
}

struct SshExit {
    status: io::Result<ExitStatus>,
    stderr: Vec<u8>,
}

impl SshExit {
    fn error(self, alias: SshAlias, source: io::Error) -> io::Error {
        let stderr = String::from_utf8_lossy(&self.stderr);
        // OpenSSH reports transport failures with exit 255, not distinct exit codes.
        let requires_action = source.kind() == ErrorKind::InvalidData
            || matches!(
                self.status.as_ref().ok().and_then(ExitStatus::code),
                Some(126 | 127)
            )
            || [
                "Permission denied",
                "Host key verification failed",
                "REMOTE HOST IDENTIFICATION HAS CHANGED",
                "Bad configuration option",
                "Bad owner or permissions",
                "no matching ",
                "Too many authentication failures",
            ]
            .iter()
            .any(|marker| stderr.contains(marker))
            || (stderr.contains("Could not resolve hostname")
                && !stderr.contains("Temporary failure in name resolution"));
        let failure = if requires_action {
            SshConnectionFailure::ActionRequired
        } else {
            SshConnectionFailure::Retryable
        };
        let diagnostic: String = stderr
            .trim()
            .chars()
            .map(|ch| if ch.is_ascii_graphic() { ch } else { ' ' })
            .collect();
        let diagnostic = match (self.status, diagnostic.is_empty()) {
            (Ok(status), true) => format!(" ({status})"),
            (Ok(status), false) => format!(" ({status}: {diagnostic})"),
            (Err(error), _) => format!(" (failed to wait for ssh: {error})"),
        };
        ssh_error(alias, failure, source, diagnostic)
    }
}

fn ssh_error(
    alias: SshAlias,
    failure: SshConnectionFailure,
    source: io::Error,
    diagnostic: String,
) -> io::Error {
    io::Error::new(
        source.kind(),
        SshError {
            alias,
            failure,
            source,
            diagnostic,
        },
    )
}

fn ssh_command(alias: &SshAlias) -> io::Result<Command> {
    let mut command = crate::land::ssh(alias)?;
    command
        .env("LC_ALL", "C")
        .env("SSH_ASKPASS_REQUIRE", "never")
        .args([
            "-T",
            "-a",
            "-x",
            "-oBatchMode=yes",
            "-oNumberOfPasswordPrompts=0",
            "-oStrictHostKeyChecking=yes",
            "-oVerifyHostKeyDNS=no",
            "-oUpdateHostKeys=no",
            "-oClearAllForwardings=yes",
            "-oTunnel=no",
            "-oControlMaster=no",
            "-oControlPath=none",
            "-oPermitLocalCommand=no",
            "-oRemoteCommand=none",
            "-oSessionType=default",
            "-oStdinNull=no",
            "-oForkAfterAuthentication=no",
            "-oLogLevel=ERROR",
            "-oConnectTimeout=8",
            "-oConnectionAttempts=1",
            "-oServerAliveInterval=15",
            "-oServerAliveCountMax=2",
            "--",
            alias.as_str(),
        ]);
    if crate::land::active() {
        // Only a server-forced command can reach a land. An ordinary login
        // must not connect to its default daemon if provisioning is incomplete.
        command.arg("/usr/bin/false");
    } else {
        command.args(["codex", "app-server", "proxy"]);
    }
    Ok(command)
}

impl RemoteAppServerClient {
    pub(super) async fn connect_ssh(
        channel_capacity: usize,
        alias: SshAlias,
        initialize_params: InitializeParams,
    ) -> io::Result<Self> {
        let command = ssh_command(&alias)?;
        Self::connect_ssh_with_command(channel_capacity, alias, initialize_params, command).await
    }

    async fn connect_ssh_with_command(
        channel_capacity: usize,
        alias: SshAlias,
        initialize_params: InitializeParams,
        command: Command,
    ) -> io::Result<Self> {
        let mut child = spawn_ssh(command).map_err(|err| {
            ssh_error(
                alias.clone(),
                SshConnectionFailure::ActionRequired,
                io::Error::new(err.kind(), format!("failed to start OpenSSH: {err}")),
                String::new(),
            )
        })?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("missing SSH stdin"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("missing SSH stdout"))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| io::Error::other("missing SSH stderr"))?;
        let (exit_tx, exit_rx) = oneshot::channel();
        let (cancel_tx, cancel_rx) = oneshot::channel();
        // The monitor owns both the child and its wait, including cancellation.
        let mut monitor = tokio::spawn(async move {
            tokio::select! {
                _ = cancel_rx => {
                    if let Err(err) = cancel_child(&mut child).await {
                        warn!(%err, "failed to kill and reap SSH app-server process");
                    }
                }
                exit = async {
                    let (status, stderr) = tokio::join!(child.wait(), drain_stderr(stderr));
                    SshExit { status, stderr }
                } => {
                    let _ = exit_tx.send(exit);
                }
            }
        });
        let process = Arc::new(SshProcess {
            _cancel_on_drop: cancel_tx,
        });

        let endpoint = format!("ssh://{alias}");
        let connection = timeout(STARTUP_TIMEOUT, async {
            // The proxy carries the daemon's Unix-socket WebSocket protocol byte for byte.
            let request =
                websocket_request(UDS_WEBSOCKET_HANDSHAKE_URL).map_err(io::Error::other)?;
            let stream = client_async_with_config(
                request,
                tokio::io::join(stdout, stdin),
                Some(remote_websocket_config()),
            )
            .await
            .map_err(|err| match err {
                WebSocketError::Io(err) => err,
                WebSocketError::ConnectionClosed
                | WebSocketError::Protocol(
                    ProtocolError::HandshakeIncomplete
                    | ProtocolError::ResetWithoutClosingHandshake,
                ) => io::Error::new(ErrorKind::UnexpectedEof, err),
                _ => io::Error::new(ErrorKind::InvalidData, err),
            })?;
            Self::connect_with_stream(
                channel_capacity,
                endpoint,
                stream,
                initialize_params,
                Some(Arc::clone(&process)),
            )
            .await
        })
        .await
        .unwrap_or_else(|_| {
            Err(io::Error::new(
                ErrorKind::TimedOut,
                "timed out starting the app-server proxy",
            ))
        });
        match connection {
            Ok(mut client) => {
                client.ssh_worker = Some(SshWorker {
                    abort: client.worker_handle.abort_handle(),
                    monitor,
                });
                Ok(client)
            }
            Err(err) => {
                // stdout EOF may be observed before wait() and stderr finish.
                let exit = timeout(DIAGNOSTIC_GRACE, exit_rx).await;
                drop(process);
                let _ = timeout(DIAGNOSTIC_GRACE, &mut monitor).await;
                if let Ok(Ok(exit)) = exit {
                    return Err(exit.error(alias, err));
                }
                let failure = match err.kind() {
                    ErrorKind::InvalidData | ErrorKind::InvalidInput | ErrorKind::Other => {
                        SshConnectionFailure::ActionRequired
                    }
                    _ => SshConnectionFailure::Retryable,
                };
                Err(ssh_error(alias, failure, err, String::new()))
            }
        }
    }
}

fn spawn_ssh(mut command: Command) -> io::Result<Child> {
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(target_os = "linux")]
    let parent_pid = libc::pid_t::try_from(std::process::id()).map_err(io::Error::other)?;
    #[cfg(unix)]
    // SAFETY: the hook uses only async-signal-safe process syscalls.
    unsafe {
        command.pre_exec(move || {
            if libc::setsid() == -1 {
                return Err(io::Error::last_os_error());
            }
            #[cfg(target_os = "linux")]
            set_parent_death_signal(parent_pid)?;
            Ok(())
        });
    }
    #[cfg(target_os = "linux")]
    {
        anchored(move || command.spawn())
    }
    #[cfg(not(target_os = "linux"))]
    {
        command.spawn()
    }
}

async fn cancel_child(child: &mut Child) -> io::Result<()> {
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        let pid = libc::pid_t::try_from(pid).map_err(io::Error::other)?;
        // SAFETY: the unreaped session leader owns this group ID. Terminate
        // helpers such as ProxyJump along with the SSH process.
        if unsafe { libc::kill(-pid, libc::SIGKILL) } == -1 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::ESRCH) {
                warn!(%error, "failed to kill SSH process group");
            }
        }
    }
    child.kill().await
}

async fn drain_stderr(mut stderr: ChildStderr) -> Vec<u8> {
    let mut captured = Vec::new();
    let mut bytes = [0; 1024];
    while let Ok(count) = stderr.read(&mut bytes).await {
        if count == 0 {
            break;
        }
        captured.extend_from_slice(&bytes[..count.min(MAX_DIAGNOSTIC_BYTES - captured.len())]);
    }
    captured
}

#[cfg(all(test, unix))]
#[path = "ssh_tests.rs"]
mod tests;
