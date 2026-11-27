use std::io::ErrorKind;
use std::process::Stdio;
use std::time::Duration;

use anyhow::Context;
use codex_uds::UnixListener;
use pretty_assertions::assert_eq;
use tokio::io::AsyncReadExt;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio::time::timeout;

#[tokio::test]
async fn pipes_stdin_and_stdout_through_socket() -> anyhow::Result<()> {
    const REQUEST: &[u8] = b"request";

    for local_eof in [true, false] {
        #[cfg(target_os = "linux")]
        let dir = tempfile::TempDir::new_in(codex_uds::prepare_user_runtime_directory()?)
            .context("failed to create proxy runtime dir")?;
        #[cfg(not(target_os = "linux"))]
        let dir = tempfile::TempDir::new().context("failed to create temp dir")?;
        let socket_path = dir.path().join("socket");
        let mut listener = match UnixListener::bind(&socket_path).await {
            Ok(listener) => listener,
            Err(err) if err.kind() == ErrorKind::PermissionDenied => {
                eprintln!("skipping test: failed to bind unix socket: {err}");
                return Ok(());
            }
            Err(err) => return Err(err).context("failed to bind test unix socket"),
        };

        let exchange = async {
            let mut connection = listener.accept().await.context("accept proxy connection")?;
            let mut received = [0; REQUEST.len()];
            connection.read_exact(&mut received).await?;
            if local_eof {
                // Verify that closing stdin half-closes the socket but leaves its
                // response side alive.
                let mut remainder = Vec::new();
                connection.read_to_end(&mut remainder).await?;
                anyhow::ensure!(remainder.is_empty(), "unexpected trailing request bytes");
            }
            connection.write_all(b"response").await?;
            anyhow::Ok(received)
        };

        let proxy = async {
            let command =
                codex_utils_process::background_command(codex_utils_cargo_bin::cargo_bin("codex")?);
            let mut child = Command::from(command)
                .args(["app-server", "proxy", "--sock"])
                .arg(&socket_path)
                .env("CODEX_HOME", dir.path())
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true)
                .spawn()
                .context("start codex app-server proxy")?;
            let mut stdin = child.stdin.take().context("missing proxy stdin")?;
            stdin.write_all(REQUEST).await?;
            let stdin = if local_eof {
                drop(stdin);
                None
            } else {
                Some(stdin)
            };
            let output = child
                .wait_with_output()
                .await
                .context("wait for proxy exit")?;
            // Remote EOF must terminate the proxy even if the caller keeps stdin open.
            drop(stdin);
            anyhow::ensure!(
                output.status.success(),
                "codex app-server proxy exited with {}: {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim_end()
            );
            anyhow::Ok(output.stdout)
        };

        let (received, stdout) = timeout(Duration::from_secs(10), async {
            tokio::try_join!(exchange, proxy)
        })
        .await??;
        assert_eq!(
            (received.as_slice(), stdout.as_slice()),
            (REQUEST, b"response".as_slice()),
            "local_eof={local_eof}"
        );
    }
    Ok(())
}
