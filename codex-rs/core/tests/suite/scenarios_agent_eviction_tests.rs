//! Snapshots a worker's retained history and unread mail across idle eviction and follow-up.

use super::*;
use crate::suite::turn_input_submission::RecoveryLifecycleBarrier;
use crate::suite::turn_input_submission::TestAdmission;
use anyhow::Context;
use codex_core::ThreadEvictionOutcome;
use codex_exec_server::CreateDirectoryOptions;
use codex_history::InitialHistory;
use codex_history::ResumedHistory;
use codex_protocol::protocol::InterAgentCommunication;
use codex_protocol::protocol::ThreadHistoryMode;
use codex_protocol::protocol::ThreadSettingsOverrides;
use codex_protocol::protocol::TurnSettingsUpdate;
use codex_protocol::protocol::TurnSettingsUpdateOutcome;
use codex_thread_store::LoadThreadHistoryParams;
use core_test_support::ThreadIdle;
use core_test_support::responses;
use core_test_support::submit_thread_settings;
use pretty_assertions::assert_eq;
use std::sync::atomic::Ordering;

#[test_case::test_case(MultiAgentVersion::V2, false; "evicted_worker")]
#[test_case::test_case(MultiAgentVersion::V2, true; "hot_root_and_loaded_worker")]
#[test_case::test_case(MultiAgentVersion::V3, false; "v3_encrypted_send_message")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn idle_eviction_preserves_worker_context_for_followup(
    version: MultiAgentVersion,
    rewind_root: bool,
) -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = start_mock_server().await;
    mock_server::run(&[&server], async {
    let wake = Arc::new(RecoveryLifecycleBarrier::default());
    let admission = Arc::new(TestAdmission::default());
    let mut extensions = ExtensionRegistryBuilder::<Config>::new();
    extensions.turn_start_admission(admission.clone());
    extensions.thread_lifecycle_contributor(Arc::new(ThreadIdle));
    extensions.turn_lifecycle_contributor(wake.clone());
    let mut test = test_codex()
        .with_model("gpt-5.6-sol")
        .with_extensions(Arc::new(extensions.build()))
        .with_config(move |config| {
            configure_scenario_catalog(config);
            config
                .features
                .set_enabled(
                    Feature::WakeOnAgentMessages,
                    version == MultiAgentVersion::V3,
                )
                .expect("configure message wake");
            // This scenario uses client_echo; omit platform-specific shell schemas.
            config
                .features
                .disable(Feature::ShellTool)
                .expect("disable shell tools");
            config
                .features
                .enable(Feature::SubagentThreadEnvironments)
                .expect("enable configured environment inheritance");
            config
                .features
                .enable(Feature::Collab)
                .expect("enable collaboration");
            config
                .features
                .enable(Feature::MultiAgentV2)
                .expect("enable the worker runtime");
            config
                .features
                .enable(Feature::MultiAgentV2DynamicTools)
                .expect("enable worker access to client_echo");
            config.multi_agent_v2.max_concurrent_threads_per_session = 2;
        })
        .with_model_info_override("gpt-5.6-sol", move |model| {
            model.multi_agent_version = Some(version);
        })
        .build_with_auto_env(&server)
        .await?;
    // Reuse the client-tool flow to hold each worker result until the parent is idle.
    // Otherwise completion mail can race the parent's next model request in the snapshot.
    test.codex.shutdown_and_wait().await?;
    let root = test
        .thread_manager
        .start_thread(StartThreadOptions {
            dynamic_tools: vec![DynamicToolSpec::Function(DynamicToolFunctionSpec {
                name: "client_echo".to_string(),
                description: "Echo the supplied message through the client.".to_string(),
                input_schema: json!({
                    "type": "object", "properties": {"message": {"type": "string"}},
                    "required": ["message"], "additionalProperties": false,
                }),
                output_schema: None,
                defer_loading: false,
            })],
            environments: Some(Vec::new()),
            history_mode: rewind_root.then_some(ThreadHistoryMode::Paginated),
            ..StartThreadOptions::new(test.config.clone())
        })
        .await?;
    test.codex = root.thread;
    test.session_configured = root.session_configured;
    let configured = test.codex.environment_selections().await;
    let mut temporary = test.executor_environment().selection().clone();
    temporary.cwd = test.workspace_path_uri("turn-only-workspace")?;
    temporary.workspace_roots = vec![temporary.cwd.clone()];
    test.fs()
        .create_directory(
            &temporary.cwd,
            CreateDirectoryOptions {
                recursive: false,
                follow_symlinks: true,
            },
            /*sandbox*/ None,
        )
        .await?;
    let parent_id = test.session_configured.session_id.to_string();
    let mut created = test.thread_manager.subscribe_thread_created();
    let mut child_id = None;
    let mut retained_worker = None;

    let v3 = version == MultiAgentVersion::V3;
    let wake_tool = if v3 { "send_message" } else { "followup_task" };
    let mut steps = vec![(
        "spawn_agent",
        json!({
            "task_name": "worker", "fork_turns": "none",
            "message": "Check who owns the API migration."
        }),
        "Mira owns the API migration.",
    )];
    if v3 {
        steps.push(("list_agents", json!({"path_prefix": "/root/worker"}), ""));
    }
    steps.push((
        wake_tool,
        json!({"target": "worker", "message": "Continue the API migration."}),
        "I will continue with Mira using the new API.",
    ));
    for (tool, arguments, answer) in steps {
        let call_id = format!("eviction-{tool}");
        responses::mount_sse_once_match(
            &server,
            wiremock::matchers::header("thread-id", parent_id.clone()),
            sse(vec![
                ev_function_call_with_namespace(
                    &call_id,
                    "wrangler_agents",
                    tool,
                    &arguments.to_string(),
                ),
                ev_completed("parent-call"),
            ]),
        )
        .await;
        let expected_parent = parent_id.clone();
        responses::mount_sse_once_match(
            &server,
            move |request: &wiremock::Request| {
                request
                    .headers
                    .get("thread-id")
                    .is_some_and(|id| id == expected_parent.as_str())
                    && String::from_utf8_lossy(&request.body).contains(&call_id)
            },
            sse(vec![ev_completed("parent-done")]),
        )
        .await;
        if tool != "list_agents" {
            let parent_id = parent_id.clone();
            responses::mount_sse_once_match(
                &server,
                move |request: &wiremock::Request| {
                    request
                        .headers
                        .get("thread-id")
                        .is_some_and(|id| id != parent_id.as_str())
                },
                sse(vec![
                    responses::ev_function_call(
                        &format!("worker-echo-{tool}"),
                        "client_echo",
                        &json!({"message": answer}).to_string(),
                    ),
                    ev_completed("worker-echo"),
                ]),
            )
            .await;
        }
        test.submit_text_turn(&format!("Run {tool} for the API migration."))
            .await?;
        ThreadIdle::wait(&test.codex).await;

        if tool == "list_agents" {
            let id = child_id.expect("spawned child");
            let child = test.thread_manager.get_thread(id).await?;
            assert_eq!(child.environment_selections().await, configured);
            submit_thread_settings(&child, ThreadSettingsOverrides::default()).await?;
            assert_eq!(
                test.thread_manager.try_evict_v2_thread(child).await?,
                ThreadEvictionOutcome::Evicted,
            );
            assert!(test.thread_manager.get_thread(id).await.is_err());
            assert_eq!(
                responses::received_responses_requests(&server)
                    .await
                    .iter()
                    .filter(|request| request.header("thread-id").as_deref() != Some(parent_id.as_str()))
                    .count(),
                2,
                "the idle inspection and eviction must not start another worker turn",
            );
            continue;
        }

        {
            let id = if let (true, Some(child_id)) = (rewind_root, child_id) {
                child_id
            } else {
                created.recv().await?
            };
            if let Some(child_id) = child_id {
                assert_eq!(id, child_id, "the follow-up must reload the same child");
            } else {
                child_id = Some(id);
            }
            let child = test.thread_manager.get_thread(id).await?;
            if let Some(retained_worker) = retained_worker.as_ref() {
                assert!(
                    Arc::ptr_eq(&child, retained_worker),
                    "the hot root must address the same loaded child"
                );
            }
            assert_eq!(child.environment_selections().await, configured);
            let call = wait_for_event_match(&child, |event| match event {
                EventMsg::DynamicToolCallRequest(call) => Some(call.clone()),
                _ => None,
            })
            .await;
            assert_eq!(call.call_id, format!("worker-echo-{tool}"));
            tokio::time::timeout(
                Duration::from_secs(10),
                test.codex.runtime_holds().subscribe().wait_for(|activity| {
                    matches!(
                        activity,
                        codex_core::runtime_holds::RuntimeActivity::Quiet { .. }
                    )
                }),
            )
            .await??;
            assert!(
                test.thread_manager
                    .reserve_idle_family_for_rewind(&test.codex)
                    .await?
                    .is_none(),
                "a running descendant must veto a branch cutover of the idle root"
            );
            assert_eq!(
                child
                    .current_turn_environment_selections(&call.turn_id)
                    .await,
                Some(Vec::new()),
            );
            // A child-owned temporary attachment must disappear across idle eviction.
            let (reply, outcome) = tokio::sync::oneshot::channel();
            child
                .submit(Op::TurnSettings {
                    turn_id: call.turn_id,
                    update: TurnSettingsUpdate {
                        environments: Some(vec![temporary.clone().into_request()]),
                        ..Default::default()
                    },
                    reply,
                })
                .await?;
            assert_eq!(outcome.await?, TurnSettingsUpdateOutcome::Applied);
            let events = if v3 && tool == wake_tool {
                // Drain while the worker is still running and the root is idle.
                admission.0.store(true, Ordering::SeqCst);
                wake.block_next.store(true, Ordering::SeqCst);
                vec![
                    ev_function_call_with_namespace(
                        "report",
                        "wrangler_agents",
                        "send_message",
                        &json!({"target": "/root", "message": answer}).to_string(),
                    ),
                    ev_function_call_with_namespace(
                        "stop",
                        "wrangler_agents",
                        "stop_agent",
                        r#"{"target":"/root/worker"}"#,
                    ),
                    ev_completed("worker-stopped"),
                ]
            } else {
                vec![
                    ev_assistant_message("worker-result", answer),
                    ev_completed("worker-done"),
                ]
            };
            responses::mount_sse_once_match(
                &server,
                wiremock::matchers::header("thread-id", id.to_string()),
                sse(events),
            )
            .await;
            if !v3 {
            // The worker's completion mail wakes the idle parent for a turn of its own.
            let expected_parent = parent_id.clone();
            responses::mount_sse_once_match(
                &server,
                move |request: &wiremock::Request| {
                    request
                        .headers
                        .get("thread-id")
                        .is_some_and(|id| id == expected_parent.as_str())
                        && String::from_utf8_lossy(&request.body).contains(answer)
                },
                sse(vec![
                    ev_assistant_message("parent-ack", "Noted."),
                    ev_completed("parent-ack"),
                ]),
            )
            .await;
            }
            child
                .submit(Op::DynamicToolResponse {
                    id: call.call_id,
                    response: DynamicToolResponse {
                        content_items: vec![DynamicToolCallOutputContentItem::InputText {
                            text: answer.to_string(),
                        }],
                        success: true,
                    },
                })
                .await?;
            wait_for_event(&child, |event| matches!(event, EventMsg::TurnComplete(_))).await;
            if !v3 {
            // Settle the mail-woken turn, so the next user message starts its own turn.
            wait_for_event(&test.codex, |event| {
                matches!(event, EventMsg::TurnComplete(_))
            })
            .await;
            ThreadIdle::wait(&test.codex).await;
            }
            ThreadIdle::wait(&child).await;
            // Idle lifecycle delivery still precedes actual task settlement.
            for thread in [&test.codex, &child] {
                tokio::time::timeout(
                    Duration::from_secs(10),
                    thread.runtime_holds().subscribe().wait_for(|activity| {
                        matches!(
                            activity,
                            codex_core::runtime_holds::RuntimeActivity::Quiet { .. }
                        )
                    }),
                )
                .await??;
            }
            if !v3 {
            let runtime = test.codex.runtime_holds();
            let viewer = runtime.acquire_viewer().expect("attach passive viewer");
            let work = runtime.acquire().expect("hold background work");
            assert!(
                test.thread_manager
                    .reserve_idle_family_for_rewind(&test.codex)
                    .await?
                    .is_none(),
                "an idle turn with a background work hold is not quiescent"
            );
            drop(work);
            let reservations = test
                .thread_manager
                .reserve_idle_family_for_rewind(&test.codex)
                .await?
                .expect("a viewer and stopped retained worker must not veto a branch cutover");
            assert!(
                runtime.acquire().is_none(),
                "reservation must close new work admission"
            );
            drop(reservations);
            assert!(
                runtime.acquire().is_some(),
                "refusal reopens the same runtime"
            );
            drop(viewer);
            assert!(Arc::ptr_eq(
                &child,
                &test.thread_manager.get_thread(id).await?
            ));
            if tool == "spawn_agent" && rewind_root {
                let settings = test.codex.restorable_thread_settings().await;
                let former = Arc::clone(&test.codex);
                let root_id = test.session_configured.thread_id;
                let reservations = test
                    .thread_manager
                    .reserve_idle_family_for_rewind(&former)
                    .await?
                    .expect("retain loaded worker during root rewind");
                former.shutdown_and_wait().await?;
                test.thread_manager
                    .remove_thread_if_matches(&root_id, &former)
                    .await
                    .expect("remove the settled former root");
                let context = test
                    .thread_store
                    .load_latest_model_context(LoadThreadHistoryParams {
                        thread_id: root_id,
                        include_archived: false,
                    })
                    .await?;
                let resumed = test
                    .thread_manager
                    .resume_rewound_thread(
                        &former,
                        test.config.clone(),
                        InitialHistory::Resumed(ResumedHistory {
                            history_revision: context.revision,
                            conversation_id: root_id,
                            history: Arc::new(context.items),
                            rollout_path: former.rollout_path(),
                        }),
                        codex_core::test_support::auth_manager_from_auth_with_home(
                            CodexAuth::from_api_key("rewind-key"),
                            test.codex_home_path().to_path_buf(),
                        ),
                        /*parent_trace*/ None,
                        former.client_mcp_extensions(),
                    )
                    .await?;
                resumed.thread.restore_thread_settings(settings).await?;
                test.codex = resumed.thread;
                test.session_configured = resumed.session_configured;
                drop(reservations);
                assert!(Arc::ptr_eq(
                    &child,
                    &test.thread_manager.get_thread(id).await?
                ));
                retained_worker = Some(child);
            } else if tool == "spawn_agent" {
                assert_eq!(
                    test.thread_manager.try_evict_v2_thread(child).await?,
                    ThreadEvictionOutcome::Evicted,
                );
                assert!(test.thread_manager.get_thread(id).await.is_err());
                let reservations = test
                    .thread_manager
                    .reserve_idle_family_for_rewind(&test.codex)
                    .await?
                    .expect("an unloaded retained worker must not veto a branch cutover");
                drop(reservations);
            }
            }
            submit_thread_settings(&test.codex, ThreadSettingsOverrides::default()).await?;
        }
    }

    if v3 {
        // The settings update fences delivery. Only reopening admission may wake the root.
        assert!(!test.codex.has_active_turn().await);
        admission.0.store(false, Ordering::SeqCst);
        admission.1.send_replace(());
        wake.entered.notified().await;
        // Interrupt the admitted wake before the root samples another request.
        test.codex.submit(Op::Interrupt).await?;
        wait_for_event(&test.codex, |event| {
            matches!(event, EventMsg::TurnAborted(_))
        })
        .await;
        // Explicit interrupt bypasses the normal turn-completion idle hook.
        tokio::time::timeout(
            Duration::from_secs(10),
            test.codex.runtime_holds().subscribe().wait_for(|activity| {
                matches!(activity, codex_core::runtime_holds::RuntimeActivity::Quiet { .. })
            }),
        )
        .await??;
        assert!(!test.codex.has_active_turn().await);
        test.codex.flush_rollout().await?;
        // Interrupting the wake before admission leaves its accepted report in the inbox,
        // not in model history.
        let (history, _, _) = codex_rollout::RolloutRecorder::load_rollout_items(
            &test.codex.rollout_path().expect("root rollout"),
        )
        .await?;
        assert!(!history.iter().any(|item| matches!(
            item,
            RolloutItem::ResponseItem(item) if matches!(&item.item, ResponseItem::AgentMessage { .. })
        )));
        let db = test.codex.state_db().context("durable agent inbox")?;
        let pending = db
            .thread_queue()
            .pending_agent_mail(test.session_configured.thread_id)
            .await?;
        let [report] = pending.as_slice() else {
            anyhow::bail!("expected exactly one pending worker report, got {}", pending.len());
        };
        assert_eq!(Some(report.sender), child_id);
        let codex_state::AgentMailState::Pending(payload) = &report.state else {
            anyhow::bail!("worker report was already admitted");
        };
        let report: InterAgentCommunication = serde_json::from_str(payload)?;
        assert_eq!(
            report.encrypted_content.as_deref(),
            Some("I will continue with Mira using the new API.")
        );
        assert!(report.content.is_empty());
    }
    let mut requests = responses::received_responses_requests(&server).await;
    // Preserve each stream's complete history while removing parent/child scheduling order.
    requests
        .sort_by_key(|request| request.header("thread-id").as_deref() != Some(parent_id.as_str()));
    assert_eq!(requests.len(), 10);
    let temporary_workspaces: Vec<_> = requests
        .iter()
        .map(|request| {
            request
                .message_input_texts("user")
                .into_iter()
                .rev()
                .find(|text| text.starts_with("<environment_context>"))
                .expect("environment context for each request")
                .contains("turn-only-workspace")
        })
        .collect();
    assert_eq!(
        temporary_workspaces,
        [
            false, false, false, false, false, false, false, true, false, true
        ]
    );
    if rewind_root {
        let child_id = child_id.expect("loaded worker").to_string();
        assert!(
            requests.iter().any(|request| {
                request.header("thread-id").as_deref() == Some(child_id.as_str())
                    && request.body_json()["input"]
                        .to_string()
                        .contains("Continue the API migration.")
            }),
            "the loaded worker receives the reloaded root's follow-up by path"
        );
        return Ok(());
    }
    if v3 {
        let worker = child_id.expect("reloaded worker").to_string();
        let last_worker_request = requests
            .iter()
            .rev()
            .find(|request| request.header("thread-id").as_deref() == Some(worker.as_str()))
            .context("reloaded worker's final request")?;
        let messages = last_worker_request.inputs_of_type("agent_message");
        let [initial, wake] = messages.as_slice() else {
            anyhow::bail!("expected exactly two ordered inbound messages, got {}", messages.len());
        };
        for (message, kind, ciphertext) in [
            (initial, "NEW_TASK", "Check who owns the API migration."),
            (wake, "MESSAGE", "Continue the API migration."),
        ] {
            assert_eq!(message["author"], "/root");
            assert_eq!(message["recipient"], "/root/worker");
            assert_eq!(
                message["content"],
                json!([
                    {
                        "type": "input_text",
                        "text": format!("Message Type: {kind}\nTask name: /root/worker\nSender: /root\nPayload:\n"),
                    },
                    {
                        "type": "encrypted_content",
                        "encrypted_content": ciphertext,
                    }
                ])
            );
        }
        insta::assert_snapshot!(
            "idle_eviction_v3_send_message",
            context_snapshot::format_request_history_snapshot(
                "An encrypted message wakes an evicted V3 worker, which reports to the idle root and stops.",
                &requests,
                &ContextSnapshotOptions::default().rewrite_known_segments(),
            )
        );
        test.thread_manager
            .shutdown_all_threads_bounded(Duration::from_secs(5))
            .await;
        return Ok(());
    }
    let history = context_snapshot::format_request_history_snapshot(
        "A parent with no configured environment delegates an API migration and follows up after idle eviction. Each worker result wakes the parent for a turn of its own. The worker temporarily attaches a workspace, then resumes with no environment and its earlier answer. Complete model streams are grouped as parent, then worker.",
        &requests,
        &ContextSnapshotOptions::default().rewrite_known_segments(),
    );
    // The shared formatter currently labels agent_message items without rendering their content.
    // Include the resumed worker's complete mailbox so the retained text and order are reviewable.
    let mut mailbox = responses::strip_metadata_from_json(
        responses::strip_response_item_ids_from_json(serde_json::Value::Array(
            requests
                .last()
                .expect("worker continuation")
                .inputs_of_type("agent_message"),
        )),
    );
    mailbox.sort_all_objects();
    let mailbox = serde_json::to_string_pretty(&mailbox)?;
    insta::assert_snapshot!(
        "idle_eviction_followup",
        format!("{history}\n\nResumed worker mailbox:\n{mailbox}")
    );
    test.thread_manager
        .shutdown_all_threads_bounded(Duration::from_secs(5))
        .await;
    Ok(())
    })
    .await
}
