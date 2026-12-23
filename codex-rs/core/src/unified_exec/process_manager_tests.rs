use super::*;
use crate::sandboxing::ExecOptions;
use crate::tools::handlers::unified_exec::preparation::ExecCommandLifetime;
use crate::tools::handlers::unified_exec::preparation::ParsedExecCommand;
use crate::unified_exec::clamp_yield_time;
use crate::unified_exec::output_collection;
use crate::unified_exec::process_tests::Cleanup;
use crate::unified_exec::process_tests::remote_process_with_cleanup;
use codex_exec_server::ExecOutputStream;
use codex_network_proxy::ManagedNetworkSandboxContext;
use codex_protocol::config_types::WindowsSandboxLevel;
use codex_protocol::sandbox::SandboxOverride;
use codex_sandboxing::SandboxExecRequest;
use codex_sandboxing::SandboxType;
use codex_utils_head_tail_buffer::HeadTailBuffer;
use core_test_support::assert_regex_match;
use pretty_assertions::assert_eq;
use tokio::sync::Notify;
use tokio::time::Duration;
use tokio::time::Instant;

#[test]
fn unified_exec_env_injects_defaults() {
    let env = apply_unified_exec_env(HashMap::new());
    let expected = HashMap::from([
        ("NO_COLOR".to_string(), "1".to_string()),
        ("TERM".to_string(), "dumb".to_string()),
        ("LANG".to_string(), "C.UTF-8".to_string()),
        ("LC_CTYPE".to_string(), "C.UTF-8".to_string()),
        ("LC_ALL".to_string(), "C.UTF-8".to_string()),
        ("COLORTERM".to_string(), String::new()),
        ("PAGER".to_string(), "cat".to_string()),
        ("GIT_PAGER".to_string(), "cat".to_string()),
        ("GH_PAGER".to_string(), "cat".to_string()),
        ("CODEX_CI".to_string(), "1".to_string()),
    ]);

    assert_eq!(env, expected);
}

#[test]
fn unified_exec_env_overrides_existing_values() {
    let mut base = HashMap::new();
    base.insert("NO_COLOR".to_string(), "0".to_string());
    base.insert("PATH".to_string(), "/usr/bin".to_string());

    let env = apply_unified_exec_env(base);

    assert_eq!(env.get("NO_COLOR"), Some(&"1".to_string()));
    assert_eq!(env.get("PATH"), Some(&"/usr/bin".to_string()));
}

#[tokio::test]
async fn deterministic_process_ids_are_not_reused_after_release() {
    let manager = UnifiedExecProcessManager::default();
    let first = manager.allocate_process_id().await;
    manager.release_process_id(first).await;
    let second = manager.allocate_process_id().await;

    assert_eq!((first, second), (1000, 1001));
}

#[tokio::test]
async fn deterministic_process_ids_are_not_reused_after_removal() {
    let manager = UnifiedExecProcessManager::default();
    let first = manager.allocate_process_id().await;
    let _removed = manager.process_store.lock().await.processes.remove(&first);
    let second = manager.allocate_process_id().await;

    assert_eq!((first, second), (1000, 1001));
}

#[test]
fn env_overlay_for_exec_server_keeps_runtime_changes_only() {
    let local_policy_env = HashMap::from([
        ("HOME".to_string(), "/client-home".to_string()),
        ("PATH".to_string(), "/client-path".to_string()),
        ("SHELL_SET".to_string(), "policy".to_string()),
        (
            CODEX_VERSION_ENV_VAR.to_string(),
            "client-version".to_string(),
        ),
        (
            CODEX_PERMISSION_PROFILE_ENV_VAR.to_string(),
            "current-profile".to_string(),
        ),
        (
            codex_apply_patch::CODEX_APPLY_PATCH_PRESERVE_LINE_ENDINGS_ENV_VAR.to_string(),
            "1".to_string(),
        ),
    ]);
    let request_env = HashMap::from([
        ("HOME".to_string(), "/client-home".to_string()),
        ("PATH".to_string(), "/sandbox-path".to_string()),
        ("OpenAI_Federation_Rule_Id".to_string(), "rule".to_string()),
        ("SHELL_SET".to_string(), "policy".to_string()),
        ("CODEX_THREAD_ID".to_string(), "thread-1".to_string()),
        (
            CODEX_VERSION_ENV_VAR.to_string(),
            "client-version".to_string(),
        ),
        (
            CODEX_PERMISSION_PROFILE_ENV_VAR.to_string(),
            "current-profile".to_string(),
        ),
        (
            codex_apply_patch::CODEX_APPLY_PATCH_PRESERVE_LINE_ENDINGS_ENV_VAR.to_string(),
            "1".to_string(),
        ),
        (
            "CODEX_SANDBOX_NETWORK_DISABLED".to_string(),
            "1".to_string(),
        ),
    ]);

    assert_eq!(
        env_overlay_for_exec_server(&request_env, &local_policy_env),
        HashMap::from([
            ("PATH".to_string(), "/sandbox-path".to_string()),
            ("CODEX_THREAD_ID".to_string(), "thread-1".to_string()),
            (
                CODEX_VERSION_ENV_VAR.to_string(),
                "client-version".to_string()
            ),
            (
                CODEX_PERMISSION_PROFILE_ENV_VAR.to_string(),
                "current-profile".to_string(),
            ),
            (
                codex_apply_patch::CODEX_APPLY_PATCH_PRESERVE_LINE_ENDINGS_ENV_VAR.to_string(),
                "1".to_string(),
            ),
            (
                "CODEX_SANDBOX_NETWORK_DISABLED".to_string(),
                "1".to_string()
            ),
        ])
    );
}

#[test]
fn exec_env_policy_excludes_non_inheritable_and_runtime_variables() {
    let policy = ShellEnvironmentPolicy {
        r#set: HashMap::from([
            ("codex_version".to_string(), "stale-version".to_string()),
            (
                "codex_permission_profile".to_string(),
                "stale-profile".to_string(),
            ),
            (
                "openai_identity_token_file".to_string(),
                "/run/identity-token".to_string(),
            ),
            (
                "codex_apply_patch_preserve_line_endings".to_string(),
                "1".to_string(),
            ),
            (
                "codex_plugin_metrics_output".to_string(),
                "/stale/sidecar".to_string(),
            ),
            ("KEEP".to_string(), "value".to_string()),
        ]),
        ..Default::default()
    };

    assert_eq!(
        exec_env_policy_from_shell_policy(&policy),
        codex_exec_server::ExecEnvPolicy {
            inherit: policy.inherit,
            ignore_default_excludes: policy.ignore_default_excludes,
            exclude: vec![
                CODEX_PERMISSION_PROFILE_ENV_VAR.to_string(),
                CODEX_VERSION_ENV_VAR.to_string(),
                codex_apply_patch::CODEX_APPLY_PATCH_PRESERVE_LINE_ENDINGS_ENV_VAR.to_string(),
                PLUGIN_METRICS_OUTPUT_ENV_VAR.to_string(),
            ],
            r#set: HashMap::from([("KEEP".to_string(), "value".to_string())]),
            include_only: Vec::new(),
        }
    );
}

#[tokio::test]
async fn exec_server_params_use_path_uri_and_env_policy_overlay_contract() {
    let policy_cwd = PathUri::parse("file:///workspace").expect("policy cwd");
    let command_cwd = PathUri::parse("file:///workspace/subdir").expect("command cwd");
    let permission_profile = codex_protocol::models::PermissionProfile::Disabled;
    let managed_network = ManagedNetworkSandboxContext {
        loopback_ports: vec![43123],
        allow_local_binding: false,
        ..Default::default()
    };
    let launch = SandboxExecRequest {
        command: vec!["bash".to_string(), "-lc".to_string(), "true".to_string()],
        native_program: None,
        attached_fds: Vec::new(),
        cwd: command_cwd.clone(),
        sandbox_policy_cwd: policy_cwd.clone(),
        env: HashMap::from([
            ("HOME".to_string(), "/client-home".to_string()),
            ("PATH".to_string(), "/sandbox-path".to_string()),
            ("CODEX_THREAD_ID".to_string(), "thread-1".to_string()),
            (
                "HTTP_PROXY".to_string(),
                "http://127.0.0.1:43123".to_string(),
            ),
            ("CODEX_NETWORK_PROXY_ACTIVE".to_string(), "1".to_string()),
            (
                "SSL_CERT_FILE".to_string(),
                "/client/custom-ca.pem".to_string(),
            ),
        ]),
        network: None,
        network_environment_id: None,
        sandbox: SandboxType::None,
        sandbox_override: SandboxOverride::NoOverride,
        windows_sandbox_level: WindowsSandboxLevel::Disabled,
        permission_profile: permission_profile.clone(),
        arg0: None,
    };
    let mut request = ExecRequest::from_sandbox_exec_request(
        launch,
        ExecOptions {
            expiration: crate::exec::ExecExpiration::DefaultTimeout,
            capture_policy: crate::exec::ExecCapturePolicy::ShellTool,
        },
        &[],
    )
    .await
    .expect("exec request");
    request.exec_server_env_config = Some(ExecServerEnvConfig {
        policy: codex_exec_server::ExecEnvPolicy {
            inherit: codex_protocol::config_types::ShellEnvironmentPolicyInherit::Core,
            ignore_default_excludes: false,
            exclude: Vec::new(),
            r#set: HashMap::new(),
            include_only: Vec::new(),
        },
        local_policy_env: HashMap::from([
            ("HOME".to_string(), "/client-home".to_string()),
            ("PATH".to_string(), "/client-path".to_string()),
            (
                "HTTP_PROXY".to_string(),
                "http://127.0.0.1:43123".to_string(),
            ),
            ("CODEX_NETWORK_PROXY_ACTIVE".to_string(), "1".to_string()),
            (
                "SSL_CERT_FILE".to_string(),
                "/client/custom-ca.pem".to_string(),
            ),
        ]),
    });
    request.exec_server_enforce_managed_network = true;
    request.exec_server_managed_network = Some(managed_network.clone());
    let proxy_settings_mode = codex_sandboxing::WindowsSandboxProxySettingsMode::Preserve;
    let params_for_request = |request: &ExecRequest| {
        exec_server_params_for_request(
            /*process_id*/ 123,
            request,
            /*tool_ctx*/ None,
            proxy_settings_mode,
            /*tty*/ true,
        )
    };
    let params = params_for_request(&request);

    assert_regex_match(
        r"^123-[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$",
        params.process_id.as_str(),
    );
    assert_ne!(params.process_id, params_for_request(&request).process_id);
    assert_eq!(params.metadata, None);
    assert!(params.enforce_managed_network);
    assert_eq!(params.managed_network, Some(managed_network));
    assert!(params.env_policy.is_some());
    assert_eq!(
        params.env,
        HashMap::from([
            ("PATH".to_string(), "/sandbox-path".to_string()),
            ("CODEX_THREAD_ID".to_string(), "thread-1".to_string()),
            (
                "HTTP_PROXY".to_string(),
                "http://127.0.0.1:43123".to_string(),
            ),
            ("CODEX_NETWORK_PROXY_ACTIVE".to_string(), "1".to_string(),),
        ])
    );
    request.exec_server_shell_snapshot = Some(codex_exec_server::ShellSnapshotRequest {
        scope_id: "attachment-1".to_string(),
        shell: codex_exec_server::ShellInfo {
            name: "bash".to_string(),
            path: "/bin/bash".to_string(),
        },
    });
    let mut snapshot_env = params.env;
    snapshot_env.remove("PATH");
    assert_eq!(params_for_request(&request).env, snapshot_env);
    request.exec_server_shell_snapshot = None;
    request.exec_server_sandbox = Some(
        codex_exec_server::FileSystemSandboxContext::from_permission_profile(
            permission_profile,
            request.sandbox_policy_cwd().clone(),
        ),
    );
    let first = params_for_request(&request);
    let second = params_for_request(&request);
    assert_eq!(first.cwd, command_cwd);
    assert_eq!(
        first.sandbox.as_ref().map(|sandbox| &sandbox.cwd),
        Some(&policy_cwd)
    );
    assert_eq!(
        first
            .sandbox
            .as_ref()
            .and_then(|sandbox| sandbox.windows_sandbox_proxy_settings_mode),
        Some(codex_sandboxing::WindowsSandboxProxySettingsMode::Preserve)
    );
    assert!(first.process_id.as_str().starts_with("123-"));
    assert!(second.process_id.as_str().starts_with("123-"));
    assert_ne!(first.process_id, second.process_id);
}

#[cfg(windows)]
#[test]
fn initial_exec_yield_time_uses_windows_floor() {
    let above_max_yield_time_ms = crate::unified_exec::MAX_YIELD_TIME_MS + 1;

    assert_eq!(
        clamp_yield_time(/*yield_time_ms*/ 1_000),
        crate::unified_exec::WINDOWS_INITIAL_EXEC_YIELD_TIME_FLOOR_MS
    );
    assert_eq!(
        clamp_yield_time(/*yield_time_ms*/ 2_000),
        crate::unified_exec::WINDOWS_INITIAL_EXEC_YIELD_TIME_FLOOR_MS
    );
    assert_eq!(
        clamp_yield_time(/*yield_time_ms*/ 5_000),
        crate::unified_exec::WINDOWS_INITIAL_EXEC_YIELD_TIME_FLOOR_MS
    );
    assert_eq!(clamp_yield_time(/*yield_time_ms*/ 10_000), 10_000);
    assert_eq!(
        clamp_yield_time(/*yield_time_ms*/ above_max_yield_time_ms),
        crate::unified_exec::MAX_YIELD_TIME_MS
    );
}

#[cfg(not(windows))]
#[test]
fn initial_exec_yield_time_has_no_platform_floor() {
    assert_eq!(clamp_yield_time(/*yield_time_ms*/ 1_000), 1_000);
    assert_eq!(
        clamp_yield_time(/*yield_time_ms*/ 1),
        crate::unified_exec::MIN_YIELD_TIME_MS
    );
}

#[tokio::test(start_paused = true)]
async fn output_collection_stays_bounded_across_repeated_drains() {
    enum End {
        Exit,
        Interjection,
        PausedInterjection,
    }
    for end in [End::Exit, End::Interjection, End::PausedInterjection] {
        let chunks: [&[u8]; 4] = [b"01234567", b"89ABCDEF", b"ghijklmnopq", b"rs"];
        let output_buffer = Arc::new(tokio::sync::Mutex::new(OutputBuffers::<10>::default()));
        let output_notify = Arc::new(Notify::new());
        let output_closed = Arc::new(super::super::runtime_hold::OutputTermination::default());
        let output_closed_notify = Arc::new(Notify::new());
        let cancellation_token = CancellationToken::new();
        let interjection = CancellationToken::new();
        let (pause_tx, pause_rx) = watch::channel(false);
        let output = OutputHandles {
            terminal_watches: Arc::default(),
            output_buffer: Arc::clone(&output_buffer),
            output_notify: Arc::clone(&output_notify),
            output_closed: Arc::clone(&output_closed),
            output_closed_notify: Arc::clone(&output_closed_notify),
            cancellation_token: cancellation_token.clone(),
            collection_finished: CancellationToken::new(),
            drain_policy: OutputDrainPolicy::BoundedAfterExit,
        };

        let collect = output_collection::collect(
            &output,
            Some(pause_rx),
            Instant::now() + Duration::from_secs(3_600),
            match end {
                End::Exit => None,
                End::Interjection | End::PausedInterjection => Some(&interjection),
            },
        );
        let produce = async {
            for chunk in chunks {
                output_buffer
                    .lock()
                    .await
                    .push_chunk(ExecOutputStream::Stdout, chunk);
                output_notify.notify_one();
                tokio::time::timeout(Duration::from_secs(1), async {
                    loop {
                        if output_buffer.lock().await.pending.retained_bytes() == 0 {
                            break;
                        }
                        tokio::task::yield_now().await;
                    }
                })
                .await
                .expect("collector should drain each chunk");
            }

            // The final chunk races the stop signal; cancellation must not discard it
            // or the bytes that earlier iterations already removed from pending.
            output_buffer
                .lock()
                .await
                .push_chunk(ExecOutputStream::Stdout, b"late");
            match end {
                End::Exit => {
                    output_closed.store(true, Ordering::Release);
                    cancellation_token.cancel();
                    output_closed_notify.notify_waiters();
                    output_notify.notify_waiters();
                }
                End::Interjection | End::PausedInterjection => {
                    if matches!(end, End::PausedInterjection) {
                        pause_tx.send_replace(true);
                        tokio::task::yield_now().await;
                    }
                    interjection.cancel();
                }
            }
        };

        let (collected, ()) = tokio::time::timeout(Duration::from_secs(2), async {
            tokio::join!(collect, produce)
        })
        .await
        .expect("an hour-long poll must return promptly at its stop signal");
        let mut expected = HeadTailBuffer::<10>::default();
        for chunk in chunks {
            expected.push_chunk(chunk);
        }
        expected.push_chunk(b"late");
        assert_eq!(collected, expected);
        assert_eq!(output_buffer.lock().await.transcript, expected);
    }
}

#[tokio::test]
async fn output_collection_preserves_omissions_from_drained_buffer() {
    let mut buffered_output = OutputBuffers::<10>::default();
    buffered_output.push_chunk(ExecOutputStream::Stdout, &[b'a'; 10]);
    buffered_output.push_chunk(ExecOutputStream::Stdout, b"overflow");
    let mut expected = HeadTailBuffer::<10>::default();
    expected.push_chunk(&[b'a'; 10]);
    expected.push_chunk(b"overflow");
    let output_buffer = Arc::new(tokio::sync::Mutex::new(buffered_output));
    let output_notify = Arc::new(Notify::new());
    let output_closed = Arc::new(super::super::runtime_hold::OutputTermination::default());
    output_closed.store(true, Ordering::Release);
    let output_closed_notify = Arc::new(Notify::new());
    let cancellation_token = CancellationToken::new();
    cancellation_token.cancel();
    let output = OutputHandles {
        terminal_watches: Arc::default(),
        output_buffer,
        output_notify,
        output_closed,
        output_closed_notify,
        cancellation_token,
        collection_finished: CancellationToken::new(),
        drain_policy: OutputDrainPolicy::BoundedAfterExit,
    };

    let collected = output_collection::collect(
        &output,
        /*pause_state*/ None,
        Instant::now() + Duration::from_secs(1),
        /*interjection*/ None,
    )
    .await;

    assert_eq!(collected, expected);
}

#[tokio::test]
async fn network_denial_fallback_message_names_sandbox_network_proxy() {
    let message = network_denial_message(/*deferred*/ None);

    assert_eq!(
        message,
        "Network access was denied by the Codex sandbox network proxy."
    );
}

async fn remote_terminal(
    write_status: codex_exec_server::WriteStatus,
    tty: bool,
) -> (
    UnifiedExecContext,
    TerminalSession,
    tokio::sync::mpsc::UnboundedReceiver<Cleanup>,
) {
    let (session, turn, _events) = crate::session::tests::make_session_and_context_with_rx().await;
    let manager = &session.services.unified_exec_manager;
    let context = UnifiedExecContext::new(
        Arc::clone(&session),
        crate::session::step_context::StepContext::for_test(Arc::clone(&turn)),
        CancellationToken::new(),
        "call".to_string(),
        codex_tools::ToolName::plain("exec_command"),
    );
    let environment = turn
        .initial_environments
        .resolve_env(/*target*/ None)
        .expect("default environment");
    let (process, observed) = remote_process_with_cleanup(
        write_status,
        /*terminate_error*/ None,
        /*sandbox_type*/ None,
    )
    .await;
    let process = Arc::new(process);
    let process_id = manager.allocate_process_id().await;
    start_streaming_output(&process, &context);
    UnifiedExecProcessManager::handoff_to_exit_watcher(
        Some(manager.process_store.lock().await),
        /*pending_begin*/ None::<std::future::Ready<()>>,
        Arc::clone(&process),
        &context,
        &["command".to_string()],
        "command".to_string(),
        environment.cwd().clone(),
        environment.selection.environment_id.clone(),
        super::super::TerminalPermissions::for_launch(
            environment,
            &turn,
            super::super::TerminalSandboxSource::Native,
            crate::sandboxing::SandboxPermissions::UseDefault,
            /*additional_permissions*/ None,
            /*internal_permissions*/ None,
        ),
        /*plugin_attribution*/ None,
        Instant::now(),
        process_id,
        tty,
        /*network_approval*/ None,
        /*network_denial_monitor*/ None,
        /*publication*/ None,
        /*metrics_sidecar*/ None,
        Arc::clone(&process.output_handles().output_buffer),
        Arc::new(AtomicBool::new(false)),
    );
    let terminal = manager.resolve_terminal(process_id).await.unwrap();
    (context, terminal, observed)
}

#[tokio::test(start_paused = true)]
async fn accepted_terminal_input_starts_the_output_window_immediately() {
    let (context, terminal, _cleanup) =
        remote_terminal(codex_exec_server::WriteStatus::Accepted, /*tty*/ true).await;
    let manager = &context.session.services.unified_exec_manager;
    let mut write = Box::pin(
        manager.write_stdin(
            &context,
            WriteStdinRequest {
                terminal: &terminal,
                input: "hello\n",
                yield_time_ms: MIN_YIELD_TIME_MS,
                max_output_tokens: None,
                truncation_policy: context
                    .step_context
                    .turn
                    .model_info()
                    .truncation_policy
                    .into(),
                interaction_event: None,
            },
        ),
    );
    // The mock acknowledges immediately. Output can arrive anywhere in the yield window.
    let started = Instant::now();
    assert!(futures::poll!(&mut write).is_pending());
    let output = terminal.process().expect("live terminal").output_handles();
    output
        .output_buffer
        .lock()
        .await
        .push_chunk(ExecOutputStream::Stdout, b"reply");
    output.output_notify.notify_waiters();
    assert!(futures::poll!(&mut write).is_pending());
    let response = write.await.unwrap();
    assert_eq!(started.elapsed(), response.wall_time);
    assert_eq!(response.raw_output, CapturedStream::from("reply"));
    assert_eq!(response.process_id, Some(terminal.process_id));
    manager.release_process_id(terminal.process_id).await;
}

#[tokio::test(start_paused = true)]
async fn cancelled_write_after_remote_exit_preserves_output_and_normal_cleanup() {
    let (context, terminal, mut observed) = remote_terminal(
        codex_exec_server::WriteStatus::StdinClosed,
        /*tty*/ false,
    )
    .await;
    let manager = &context.session.services.unified_exec_manager;
    let process_id = terminal.process_id;
    let process = terminal.process().expect("live terminal");

    // A rejected write ends collection without an exit report from the executor.
    assert!(matches!(
        process.write(b"input").await,
        Err(UnifiedExecError::WriteToStdin)
    ));
    process
        .output_handles()
        .output_buffer
        .lock()
        .await
        .push_chunk(ExecOutputStream::Stdout, b"final output");

    // A surviving Code Mode call still has a live call token after its turn is cancelled.
    let request = |input| WriteStdinRequest {
        terminal: &terminal,
        input,
        yield_time_ms: MIN_YIELD_TIME_MS,
        max_output_tokens: None,
        truncation_policy: context
            .step_context
            .turn
            .model_info()
            .truncation_policy
            .into(),
        interaction_event: None,
    };
    context.step_context.turn_cancellation.cancel();
    let write = manager.write_stdin(&context, request("stale")).await;
    assert!(
        matches!(write, Err(UnifiedExecError::Cancelled)),
        "{write:?}"
    );
    let poll = manager.write_stdin(&context, request("")).await.unwrap();
    assert_eq!(poll.raw_output, CapturedStream::from("final output"));

    drop(terminal);
    manager.release_process_id(process_id).await;
    assert_eq!(observed.recv().await, Some(Cleanup::Terminate));
    assert_eq!(observed.recv().await, None);
}

#[tokio::test]
async fn failed_initial_end_for_unstored_process_uses_fallback_output() {
    let (session, turn, rx_event) = crate::session::tests::make_session_and_context_with_rx().await;
    let context = UnifiedExecContext::new(
        Arc::clone(&session),
        crate::session::step_context::StepContext::for_test(Arc::clone(&turn)),
        tokio_util::sync::CancellationToken::new(),
        "call-unified-denied".to_string(),
        codex_tools::ToolName::plain("exec_command"),
    );
    let environment = turn
        .initial_environments
        .resolve_env(/*target*/ None)
        .expect("default environment");
    let prepared = ParsedExecCommand::parse(
        r#"{"cmd":"echo before"}"#,
        &session,
        &context.step_context,
        environment,
    )
    .expect("parse command")
    .prepare(
        ExecCommandLifetime::Interactive,
        crate::tools::handlers::script_exec::PreparedExec::Shell,
        crate::unified_exec::InitialWait::Yield(10_000),
    )
    .expect("prepare command");
    let request = ExecCommandRequest {
        prepared,
        process_id: 123,
        network: None,
    };

    let output_buffer = Arc::new(tokio::sync::Mutex::new(OutputBuffers::default()));
    output_buffer
        .lock()
        .await
        .push_chunk(ExecOutputStream::Stdout, b"PARTIAL_TRANSCRIPT");

    emit_failed_initial_exec_end_if_unstored(
        /*process_stored*/ false,
        Some(codex_protocol::sandbox::SandboxType::WindowsMxc),
        &context,
        &request,
        request.prepared.cwd.clone(),
        /*plugin_attribution*/ None,
        output_buffer,
        "PRE_DENIAL_MARKER".to_string(),
        "Network access denied".to_string(),
        Duration::from_millis(7),
    )
    .await;

    let event = tokio::time::timeout(Duration::from_secs(1), rx_event.recv())
        .await
        .expect("timed out waiting for failed command execution item")
        .expect("event channel closed");
    let codex_protocol::protocol::EventMsg::ItemCompleted(completed_event) = event.msg else {
        panic!("expected ItemCompleted event");
    };
    let codex_protocol::items::TurnItem::CommandExecution(item) = completed_event.item else {
        panic!("expected CommandExecution item");
    };
    assert_eq!(item.id, "call-unified-denied");
    assert_eq!(
        item.sandbox_type,
        Some(codex_protocol::sandbox::SandboxType::WindowsMxc)
    );
    assert_eq!(
        item.status,
        codex_protocol::items::CommandExecutionStatus::Failed
    );
    assert_eq!(item.exit_code, Some(-1));
    assert_eq!(item.process_id.as_deref(), Some("123"));
    assert_eq!(
        item.aggregated_output.as_deref(),
        Some("PRE_DENIAL_MARKER\nNetwork access denied")
    );
}

#[test]
fn pruning_prefers_exited_processes_outside_recently_used() {
    let now = Instant::now();
    let meta = vec![
        (1, now - Duration::from_secs(40), false),
        (2, now - Duration::from_secs(30), true),
        (3, now - Duration::from_secs(20), false),
        (4, now - Duration::from_secs(19), false),
        (5, now - Duration::from_secs(18), false),
        (6, now - Duration::from_secs(17), false),
        (7, now - Duration::from_secs(16), false),
        (8, now - Duration::from_secs(15), false),
        (9, now - Duration::from_secs(14), false),
        (10, now - Duration::from_secs(13), false),
    ];

    let candidate = UnifiedExecProcessManager::process_id_to_prune_from_meta(&meta);

    assert_eq!(candidate, Some(2));
}

#[test]
fn pruning_falls_back_to_lru_when_no_exited() {
    let now = Instant::now();
    let meta = vec![
        (1, now - Duration::from_secs(40), false),
        (2, now - Duration::from_secs(30), false),
        (3, now - Duration::from_secs(20), false),
        (4, now - Duration::from_secs(19), false),
        (5, now - Duration::from_secs(18), false),
        (6, now - Duration::from_secs(17), false),
        (7, now - Duration::from_secs(16), false),
        (8, now - Duration::from_secs(15), false),
        (9, now - Duration::from_secs(14), false),
        (10, now - Duration::from_secs(13), false),
    ];

    let candidate = UnifiedExecProcessManager::process_id_to_prune_from_meta(&meta);

    assert_eq!(candidate, Some(1));
}

#[test]
fn pruning_protects_recent_processes_even_if_exited() {
    let now = Instant::now();
    let meta = vec![
        (1, now - Duration::from_secs(40), false),
        (2, now - Duration::from_secs(30), false),
        (3, now - Duration::from_secs(20), true),
        (4, now - Duration::from_secs(19), false),
        (5, now - Duration::from_secs(18), false),
        (6, now - Duration::from_secs(17), false),
        (7, now - Duration::from_secs(16), false),
        (8, now - Duration::from_secs(15), false),
        (9, now - Duration::from_secs(14), false),
        (10, now - Duration::from_secs(13), true),
    ];

    let candidate = UnifiedExecProcessManager::process_id_to_prune_from_meta(&meta);

    // (10) is exited but among the last 8; we should drop the LRU outside that set.
    assert_eq!(candidate, Some(1));
}

#[cfg(unix)]
#[tokio::test]
async fn pruning_does_not_evict_live_process_while_exited_process_is_finalizing() {
    let (_, turn) = crate::session::tests::make_session_and_context().await;
    let exited_process = crate::unified_exec::process_tests::remote_process(
        codex_exec_server::WriteStatus::Accepted,
        /*terminate_error*/ None,
        codex_sandboxing::SandboxType::None,
    )
    .await;
    exited_process
        .terminate_confirmed()
        .await
        .expect("exited process should terminate");
    let live_process = crate::unified_exec::process_tests::remote_process(
        codex_exec_server::WriteStatus::Accepted,
        /*terminate_error*/ None,
        codex_sandboxing::SandboxType::None,
    )
    .await;
    let _interaction_guard = exited_process.interaction_lock().lock_owned().await;
    let now = Instant::now();
    let cwd = PathUri::parse("file:///tmp").expect("test cwd should be valid");
    let mut store = ProcessStore::default();
    let max_process_id =
        i32::try_from(MAX_UNIFIED_EXEC_PROCESSES).expect("process cap should fit in i32");

    for process_id in 1..=max_process_id {
        let is_exited = process_id == 1;
        store.processes.insert(
            process_id,
            ProcessEntry {
                process: if is_exited {
                    Arc::clone(&exited_process)
                } else {
                    Arc::clone(&live_process)
                },
                plugin_metrics_sidecar: None,
                call_id: format!("call-{process_id}"),
                process_id,
                cwd: cwd.clone(),
                initial_exec_command_active: Arc::new(AtomicBool::new(false)),
                hook_context: crate::tools::context::ExecHookContext {
                    tool_name: codex_tools::ToolName::namespaced("functions", "exec_command"),
                    command: format!("command-{process_id}"),
                },
                tty: false,
                environment_id: codex_exec_server::LOCAL_ENVIRONMENT_ID.to_string(),
                permissions: super::super::TerminalPermissions::for_launch(
                    turn.initial_environments
                        .resolve_env(/*target*/ None)
                        .expect("turn environment"),
                    &turn,
                    super::super::TerminalSandboxSource::Native,
                    crate::sandboxing::SandboxPermissions::UseDefault,
                    /*additional_permissions*/ None,
                    /*internal_permissions*/ None,
                ),
                network_approval: None,
                session: std::sync::Weak::new(),
                last_used: if is_exited {
                    now - Duration::from_secs(1)
                } else {
                    now
                },
            },
        );
    }

    let pruned = UnifiedExecProcessManager::prune_processes_if_needed(&mut store);

    assert_eq!(
        (pruned.map(|entry| entry.process_id), store.processes.len()),
        (None, MAX_UNIFIED_EXEC_PROCESSES)
    );
}

#[cfg(unix)]
#[tokio::test]
async fn armed_terminal_watch_exempts_its_session_from_pruning() {
    let (_, turn) = crate::session::tests::make_session_and_context().await;
    let cwd = PathUri::parse("file:///tmp").expect("test cwd should be valid");
    let process = || async {
        crate::unified_exec::process_tests::remote_process(
            codex_exec_server::WriteStatus::Accepted,
            /*terminate_error*/ None,
            codex_sandboxing::SandboxType::None,
        )
        .await
    };
    let entry = |process_id: i32,
                 process: &Arc<crate::unified_exec::process::UnifiedExecProcess>,
                 last_used: Instant| ProcessEntry {
        process: Arc::clone(process),
        plugin_metrics_sidecar: None,
        call_id: format!("call-{process_id}"),
        process_id,
        cwd: cwd.clone(),
        initial_exec_command_active: Arc::new(AtomicBool::new(false)),
        hook_context: crate::tools::context::ExecHookContext {
            tool_name: codex_tools::ToolName::namespaced("functions", "exec_command"),
            command: format!("command-{process_id}"),
        },
        tty: false,
        environment_id: codex_exec_server::LOCAL_ENVIRONMENT_ID.to_string(),
        permissions: super::super::TerminalPermissions::for_launch(
            turn.initial_environments
                .resolve_env(/*target*/ None)
                .expect("turn environment"),
            &turn,
            super::super::TerminalSandboxSource::Native,
            crate::sandboxing::SandboxPermissions::UseDefault,
            /*additional_permissions*/ None,
            /*internal_permissions*/ None,
        ),
        network_approval: None,
        session: std::sync::Weak::new(),
        last_used,
    };
    let watched = process().await;
    let idle = process().await;
    let start = Instant::now();
    let used_at =
        |process_id: i32| start + Duration::from_secs(u64::from(process_id.unsigned_abs()));
    let cap = i32::try_from(MAX_UNIFIED_EXEC_PROCESSES).expect("process cap should fit in i32");
    let mut store = ProcessStore::default();
    store.processes.insert(1, entry(1, &watched, start));
    for process_id in 2..=cap {
        store
            .processes
            .insert(process_id, entry(process_id, &idle, used_at(process_id)));
    }
    let watch = super::super::terminal_watch::TerminalWatch::arm(
        Arc::clone(&watched),
        std::sync::Weak::new(),
        /*session_id*/ 1,
        "aeon_runner.py wait".to_string(),
        /*pattern*/ None,
    )
    .await
    .expect("a live session accepts a watch");

    // The watched session stays the least recently used through twice the cap in spawns.
    for process_id in cap + 1..=3 * cap {
        let pruned = UnifiedExecProcessManager::prune_processes_if_needed(&mut store)
            .map(|entry| entry.process_id);
        assert!(
            pruned.is_some_and(|pruned| pruned != 1),
            "pruned {pruned:?}"
        );
        store
            .processes
            .insert(process_id, entry(process_id, &idle, used_at(process_id)));
    }

    drop(watch);
    assert_eq!(
        UnifiedExecProcessManager::prune_processes_if_needed(&mut store)
            .map(|entry| entry.process_id),
        Some(1)
    );
}
