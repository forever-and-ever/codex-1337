use std::io;
use std::io::Read;
use std::thread;

use tokio::io::AsyncWrite;
use tokio::io::AsyncWriteExt;
use tokio::sync::mpsc;

pub(super) async fn copy_to(writer: &mut (impl AsyncWrite + Unpin)) -> io::Result<()> {
    let (tx, mut rx) = mpsc::channel(1);
    // The proxy is a CLI process. A blocking stdin read can outlive socket
    // EOF; a process-scoped thread cannot hold Tokio's runtime shutdown open.
    let reader = thread::Builder::new()
        .name("app-server-proxy-stdin".into())
        .spawn(move || {
            let mut stdin = io::stdin().lock();
            loop {
                let mut bytes = vec![0; 8192];
                let read = match stdin.read(&mut bytes) {
                    Ok(0) => break,
                    Ok(count) => {
                        bytes.truncate(count);
                        Ok(bytes)
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) => {
                        let _ = tx.blocking_send(Err(error));
                        break;
                    }
                };
                if tx.blocking_send(read).is_err() {
                    break;
                }
            }
        })?;
    drop(reader);
    while let Some(read) = rx.recv().await {
        writer.write_all(&read?).await?;
    }
    Ok(())
}
