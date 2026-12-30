use super::*;
use codex_extension_api::TurnStartAdmission;
use pretty_assertions::assert_eq;

#[test]
fn shutdown_waits_for_admitted_requests_but_force_remains_available() {
    let admission = TurnAdmission::default();
    let mut active = admission.subscribe_active();
    let (_running_tx, mut running) = watch::channel(/*init*/ 0);
    let in_flight = admission.admit().expect("request admitted");
    let mut shutdown = ShutdownState::default();
    #[cfg(unix)]
    shutdown.on_signal(
        ShutdownSignal::WhenIdle,
        /*connection_count*/ 1,
        /*running_turn_count*/ 0,
        &admission,
    );
    shutdown.on_signal(
        ShutdownSignal::Forceable,
        /*connection_count*/ 1,
        /*running_turn_count*/ 0,
        &admission,
    );
    assert_eq!(
        shutdown.update(
            &mut running,
            &mut active,
            /*connection_count*/ 1,
            &admission
        ),
        ShutdownAction::Noop
    );
    assert!(!shutdown.forced());
    assert!(admission.admit().is_err());
    shutdown.on_signal(
        ShutdownSignal::Forceable,
        /*connection_count*/ 1,
        /*running_turn_count*/ 0,
        &admission,
    );
    assert!(shutdown.forced());
    assert_eq!(
        shutdown.update(
            &mut running,
            &mut active,
            /*connection_count*/ 1,
            &admission
        ),
        ShutdownAction::Finish
    );
    drop(in_flight);
}

#[cfg(unix)]
#[tokio::test]
async fn pending_upgrade_keeps_admission_open_until_requests_and_turns_are_idle() {
    let admission = TurnAdmission::default();
    let mut active = admission.subscribe_active();
    let (running_tx, mut running) = watch::channel(/*init*/ 0);
    let request = admission.admit().expect("starting a turn");
    let turn = admission.admit_turn_start().expect("Core admits the start");
    let mut shutdown = ShutdownState::default();
    #[cfg(target_os = "linux")]
    let change = {
        // A switch before the daemon subscribed must still use the idle path.
        let tmp = tempfile::tempdir().expect("temporary switch");
        let link = tmp.path().join("current");
        std::os::unix::fs::symlink(format!("../{}", "b".repeat(64)), &link)
            .expect("new deployment");
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            release_change(link, format!("../{}", "a".repeat(64)).into()),
        )
        .await
        .expect("detect release on startup")
    };
    #[cfg(not(target_os = "linux"))]
    let change = ShutdownSignal::WhenIdle;
    for signal in [change, ShutdownSignal::WhenIdle] {
        shutdown.on_signal(
            signal, /*connection_count*/ 1, /*running_turn_count*/ 0, &admission,
        );
        assert_eq!(
            shutdown.update(
                &mut running,
                &mut active,
                /*connection_count*/ 1,
                &admission
            ),
            ShutdownAction::Noop
        );
    }
    // The request ends before the running count observes its turn; Core's
    // permit for the started turn spans that gap.
    drop(request);
    assert_eq!(
        shutdown.update(
            &mut running,
            &mut active,
            /*connection_count*/ 1,
            &admission
        ),
        ShutdownAction::Noop
    );
    running_tx.send_replace(/*value*/ 1);
    let resumed = admission.admit().expect("resumes still admitted");
    drop(turn);
    running_tx.send_replace(/*value*/ 0);
    assert_eq!(
        shutdown.update(
            &mut running,
            &mut active,
            /*connection_count*/ 1,
            &admission
        ),
        ShutdownAction::Noop
    );
    drop(resumed);
    assert_eq!(
        shutdown.update(
            &mut running,
            &mut active,
            /*connection_count*/ 1,
            &admission
        ),
        ShutdownAction::Finish
    );
    assert!(admission.admit().is_err());

    // The listener has closed. Another install still cannot force a blocked cleanup.
    let (send, signals) = futures::channel::mpsc::unbounded();
    let (handoff, cleanup) = oneshot::channel();
    assert!(handoff.send(signals.boxed()).is_ok());
    let exit = finish(
        cleanup,
        tokio::spawn(std::future::pending()),
        tokio::spawn(async {}),
        CancellationToken::new(),
        Vec::new(),
    );
    tokio::pin!(exit);
    send.unbounded_send(ShutdownSignal::WhenIdle).unwrap();
    assert!(futures::poll!(&mut exit).is_pending());
    send.unbounded_send(ShutdownSignal::Forceable).unwrap();
    assert_eq!(
        futures::poll!(exit),
        std::task::Poll::Ready(AppServerExit::Forced)
    );
}
