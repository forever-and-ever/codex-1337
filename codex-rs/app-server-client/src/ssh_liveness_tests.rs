use std::io;

use tokio::io::duplex;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::protocol::Role;

use super::Duration;
use super::Error;
use super::ErrorKind;
use super::Instant;
use super::Message;
use super::Probe;
use super::SshLiveness;
use super::StreamExt;
use super::WebSocketStream;

#[tokio::test]
async fn ssh_ping_deadline_survives_a_cancelled_read_while_the_peer_stays_open() -> io::Result<()> {
    let (client, server) = duplex(1024);
    let mut client = WebSocketStream::from_raw_socket(client, Role::Client, None).await;
    let mut server = WebSocketStream::from_raw_socket(server, Role::Server, None).await;
    let mut liveness = SshLiveness {
        probe: Probe::Idle {
            ping_at: Instant::now(),
        },
        nonce: 0,
    };
    timeout(Duration::from_secs(10), async {
        tokio::select! {
            message = server.next() => {
                if !matches!(message, Some(Ok(Message::Ping(_)))) {
                    return Err(io::Error::other("peer did not receive a websocket ping"));
                }
            }
            message = liveness.next(&mut client) => {
                return Err(io::Error::other(format!("unexpected client message: {message:?}")));
            }
        }
        Ok(())
    })
    .await??;

    // Seeing the probe must not count as a reply. The outer worker's select
    // can cancel next() between a sent ping and its missing pong.
    assert!(matches!(liveness.probe, Probe::AwaitingPong { .. }));
    liveness.probe = Probe::AwaitingPong {
        deadline: Instant::now(),
    };
    assert!(matches!(
        liveness.next(&mut client).await,
        Some(Err(Error::Io(error))) if error.kind() == ErrorKind::TimedOut
    ));
    drop(server);
    Ok(())
}
