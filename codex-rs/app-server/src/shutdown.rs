//! Explicit shutdown drains immediately; installation waits for idle without denying service.

use crate::AppServerExit;
use crate::turn_admission::Admissions;
use crate::turn_admission::TurnAdmission;
use futures::StreamExt;
use futures::stream::BoxStream;
use std::io;
use tokio::sync::oneshot;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tracing::info;

pub(crate) use crate::turn_admission::ShutdownAction;
pub(crate) use crate::turn_admission::ShutdownSignal;
pub(crate) use crate::turn_admission::ShutdownState;

/// Subscribe once. A force signal must survive the handoff from dispatch to final cleanup.
pub(crate) fn shutdown_signals(enabled: bool) -> io::Result<BoxStream<'static, ShutdownSignal>> {
    if !enabled {
        return Ok(futures::stream::pending().boxed());
    }

    #[cfg(unix)]
    {
        use tokio::signal::unix::SignalKind;
        use tokio::signal::unix::signal;

        let interrupt = signal(SignalKind::interrupt())?;
        let terminate = signal(SignalKind::terminate())?;
        let hangup = signal(SignalKind::hangup())?;
        Ok(futures::stream::unfold(
            (interrupt, terminate, hangup),
            |(mut interrupt, mut terminate, mut hangup)| async move {
                let signal = tokio::select! {
                    Some(()) = interrupt.recv() => ShutdownSignal::Forceable,
                    Some(()) = terminate.recv() => ShutdownSignal::Forceable,
                    Some(()) = hangup.recv() => ShutdownSignal::WhenIdle,
                    else => return None,
                };
                Some((signal, (interrupt, terminate, hangup)))
            },
        )
        .fuse()
        .boxed())
    }

    #[cfg(windows)]
    {
        Ok(futures::stream::unfold((), |()| async {
            if tokio::signal::ctrl_c().await.is_err() {
                // A detached daemon has no console; keep its local control path active.
                std::future::pending::<()>().await;
            }
            Some((ShutdownSignal::Forceable, ()))
        })
        .boxed())
    }
}

/// One read-only selector may change underneath a pinned worker. Its only
/// effect is the same idle drain as SIGHUP; it cannot force a busy worker.
#[cfg(target_os = "linux")]
pub(crate) fn land_signals(
    signals: BoxStream<'static, ShutdownSignal>,
) -> BoxStream<'static, ShutdownSignal> {
    let Some(current) = std::env::var_os("CODEX_LAND_RELEASE") else {
        return signals;
    };
    let change = futures::stream::once(release_change(
        std::path::PathBuf::from("/etc/codex-release/current"),
        std::path::Path::new("..").join(current),
    ));
    futures::stream::select(signals, change).boxed()
}

#[cfg(target_os = "linux")]
async fn release_change(
    selector: std::path::PathBuf,
    current: std::path::PathBuf,
) -> ShutdownSignal {
    loop {
        if let Ok(version) = tokio::fs::read_link(&selector).await
            && version != current
            && version.parent() == Some(std::path::Path::new(".."))
            && version.file_name().is_some_and(|name| {
                let name = name.as_encoded_bytes();
                name.len() == 64 && name.iter().all(u8::is_ascii_hexdigit)
            })
        {
            return ShutdownSignal::WhenIdle;
        }
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
    }
}

/// Only a committed drain hands off the listener. Further installs are never a reason to force.
pub(crate) async fn finish(
    handoff: oneshot::Receiver<BoxStream<'static, ShutdownSignal>>,
    mut processor: JoinHandle<AppServerExit>,
    mut outbound: JoinHandle<()>,
    shutdown: CancellationToken,
    transports: Vec<JoinHandle<()>>,
) -> AppServerExit {
    let drain = async {
        if matches!((&mut processor).await, Ok(AppServerExit::Forced)) {
            return AppServerExit::Forced;
        }
        let _ = (&mut outbound).await;
        shutdown.cancel();
        for handle in transports {
            let _ = handle.await;
        }
        AppServerExit::Graceful
    };
    let force = async {
        let Ok(signals) = handoff.await else {
            return false;
        };
        signals
            .any(|signal| std::future::ready(matches!(signal, ShutdownSignal::Forceable)))
            .await
    };
    let exit = tokio::select! {
        result = drain => result,
        true = force => {
            info!("forcing restart during final cleanup");
            AppServerExit::Forced
        }
    };
    if exit == AppServerExit::Forced {
        shutdown.cancel();
        processor.abort();
        outbound.abort();
    }
    exit
}

impl ShutdownState {
    pub(crate) fn requested(&self) -> bool {
        !matches!(self, Self::Running)
    }

    pub(crate) fn forced(&self) -> bool {
        matches!(self, Self::Forced)
    }

    pub(crate) fn on_signal(
        &mut self,
        signal: ShutdownSignal,
        connection_count: usize,
        running_turn_count: usize,
        turn_admission: &TurnAdmission,
    ) {
        let pending = self.requested();
        turn_admission.signal(self, signal);
        match signal {
            #[cfg(unix)]
            ShutdownSignal::WhenIdle if !pending => info!(
                "upgrade pending: waiting for idle without rejecting new work (connections={connection_count}, runningAssistantTurns={running_turn_count})"
            ),
            ShutdownSignal::Forceable if !self.forced() => info!(
                "received shutdown signal; entering graceful restart drain (connections={connection_count}, runningAssistantTurns={running_turn_count}, new client turns rejected)"
            ),
            _ => {}
        }
    }

    pub(crate) fn update(
        &mut self,
        running_turns: &mut watch::Receiver<usize>,
        active_admissions: &mut watch::Receiver<Admissions>,
        connection_count: usize,
        turn_admission: &TurnAdmission,
    ) -> ShutdownAction {
        if !self.requested() {
            return ShutdownAction::Noop;
        }
        // Wakeup only. Sampling the authoritative counts afterwards cannot miss a release.
        active_admissions.borrow_and_update();
        let (action, active_admissions, running_turn_count) =
            turn_admission.poll_shutdown(self, running_turns);
        if action == ShutdownAction::Finish {
            if self.forced() {
                info!(
                    "received second shutdown signal; forcing restart with {running_turn_count} running assistant turn(s) and {connection_count} connection(s)"
                );
            } else {
                info!(
                    "shutdown signal restart: no assistant turns running; stopping acceptor and disconnecting {connection_count} connection(s)"
                );
            }
        } else if let Self::Draining {
            last_logged_running_turn_count,
        } = self
            && *last_logged_running_turn_count != Some(running_turn_count)
        {
            info!(
                "shutdown signal restart: waiting for {running_turn_count} running assistant turn(s), {} admitted turn(s) and {} admitted request(s) to finish",
                active_admissions.turns, active_admissions.requests
            );
            *last_logged_running_turn_count = Some(running_turn_count);
        }
        action
    }
}

#[cfg(test)]
#[path = "shutdown_tests.rs"]
mod tests;
