use std::io;
use std::io::ErrorKind;
use std::time::Duration;

use futures::SinkExt;
use futures::StreamExt;
use tokio::io::AsyncRead;
use tokio::io::AsyncWrite;
use tokio::time::Instant;
use tokio::time::timeout_at;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Error;
use tokio_tungstenite::tungstenite::Message;

const PING_INTERVAL: Duration = Duration::from_secs(15);
const PONG_TIMEOUT: Duration = Duration::from_secs(8);

enum Probe {
    Idle { ping_at: Instant },
    AwaitingPong { deadline: Instant },
}

pub(crate) struct SshLiveness {
    probe: Probe,
    nonce: u64,
}

impl SshLiveness {
    pub(crate) fn new() -> Self {
        Self {
            probe: Probe::Idle {
                ping_at: Instant::now() + PING_INTERVAL,
            },
            nonce: 0,
        }
    }

    pub(crate) fn write_deadline(&self) -> Instant {
        match self.probe {
            Probe::Idle { .. } => Instant::now() + PONG_TIMEOUT,
            Probe::AwaitingPong { deadline } => deadline,
        }
    }

    pub(crate) async fn next<S: AsyncRead + AsyncWrite + Unpin>(
        &mut self,
        stream: &mut WebSocketStream<S>,
    ) -> Option<Result<Message, Error>> {
        loop {
            match self.probe {
                Probe::Idle { ping_at } => {
                    if Instant::now() < ping_at
                        && let Ok(message) = timeout_at(ping_at, stream.next()).await
                    {
                        return message;
                    }
                    let deadline = Instant::now() + PONG_TIMEOUT;
                    let nonce = self.nonce.wrapping_add(1);
                    // feed queues the frame without flushing. Record the outstanding
                    // probe before a cancellable flush; the next poll can resume it.
                    match timeout_at(
                        deadline,
                        stream.feed(Message::Ping(nonce.to_be_bytes().to_vec().into())),
                    )
                    .await
                    {
                        Ok(Ok(())) => {
                            self.nonce = nonce;
                            self.probe = Probe::AwaitingPong { deadline };
                        }
                        Ok(Err(error)) => return Some(Err(error)),
                        Err(_) => return Some(Err(write_timeout())),
                    }
                }
                Probe::AwaitingPong { deadline } => {
                    // timeout_at polls the inner future first; traffic must not extend
                    // the deadline unless it acknowledges this specific ping.
                    if Instant::now() >= deadline {
                        return Some(Err(pong_timeout()));
                    }
                    match timeout_at(deadline, stream.flush()).await {
                        Ok(Ok(())) => {}
                        Ok(Err(error)) => return Some(Err(error)),
                        Err(_) => return Some(Err(write_timeout())),
                    }
                    match timeout_at(deadline, stream.next()).await {
                        Ok(Some(Ok(Message::Pong(bytes))))
                            if bytes.as_ref() == self.nonce.to_be_bytes() =>
                        {
                            self.probe = Probe::Idle {
                                ping_at: Instant::now() + PING_INTERVAL,
                            };
                        }
                        Ok(message) => return message,
                        Err(_) => return Some(Err(pong_timeout())),
                    }
                }
            }
        }
    }
}

pub(crate) fn write_timeout() -> Error {
    Error::Io(io::Error::new(
        ErrorKind::TimedOut,
        "timed out writing to the SSH app server",
    ))
}

fn pong_timeout() -> Error {
    Error::Io(io::Error::new(
        ErrorKind::TimedOut,
        "SSH app server did not answer a WebSocket ping",
    ))
}

#[cfg(test)]
#[path = "ssh_liveness_tests.rs"]
mod tests;
