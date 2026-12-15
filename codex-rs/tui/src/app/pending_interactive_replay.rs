//! Unanswered prompts survive transcript eviction in arrival order. Only an
//! RPC resolution, a matching answer or the end of their scope retires them.
//! Item labels can repeat; starting a tool is not an answer to a prompt.

use super::app_server_requests::answer_for;
use super::app_server_requests::prompt_for;
use crate::app_command::AppCommand;
use codex_app_server_protocol::ServerNotification;
use codex_app_server_protocol::ServerRequest;

#[derive(Debug, Default)]
pub(super) struct PendingInteractiveReplayState {
    requests: Vec<ServerRequest>,
}

impl PendingInteractiveReplayState {
    pub(super) fn requests(&self) -> &[ServerRequest] {
        &self.requests
    }

    pub(super) fn note_server_request(&mut self, request: ServerRequest) {
        if !self
            .requests
            .iter()
            .any(|pending| pending.id() == request.id())
        {
            self.requests.push(request);
        }
    }

    pub(super) fn op_can_change_state<T>(op: T) -> bool
    where
        T: Into<AppCommand>,
    {
        answer_for(&op.into()).is_some()
    }

    pub(super) fn note_outbound_op<T>(&mut self, op: T)
    where
        T: Into<AppCommand>,
    {
        let op = op.into();
        if let Some((id, answer)) = answer_for(&op) {
            self.requests.retain(|request| {
                request.id() != id || prompt_for(request).is_none_or(|(_, kind)| kind != answer)
            });
        }
    }

    pub(super) fn note_server_notification(&mut self, notification: &ServerNotification) {
        match notification {
            ServerNotification::TurnCompleted(event) => {
                let turn = &event.turn.id;
                self.requests.retain(|request| match request {
                    ServerRequest::CommandExecutionRequestApproval { params, .. } => {
                        &params.turn_id != turn
                    }
                    ServerRequest::FileChangeRequestApproval { params, .. } => {
                        &params.turn_id != turn
                    }
                    ServerRequest::PermissionsRequestApproval { params, .. } => {
                        &params.turn_id != turn
                    }
                    ServerRequest::ToolRequestUserInput { params, .. } => &params.turn_id != turn,
                    // MCP questions can outlive a turn.
                    _ => true,
                });
            }
            ServerNotification::ServerRequestResolved(event) => {
                self.requests
                    .retain(|request| request.id() != &event.request_id);
            }
            ServerNotification::ThreadClosed(_) => self.requests.clear(),
            _ => {}
        }
    }

    pub(super) fn has_pending_thread_approvals(&self) -> bool {
        self.requests.iter().any(|request| {
            matches!(
                request,
                ServerRequest::CommandExecutionRequestApproval { .. }
                    | ServerRequest::FileChangeRequestApproval { .. }
                    | ServerRequest::PermissionsRequestApproval { .. }
                    | ServerRequest::McpServerElicitationRequest { .. }
            )
        })
    }

    pub(super) fn has_pending_thread_user_input(&self) -> bool {
        self.requests
            .iter()
            .any(|request| matches!(request, ServerRequest::ToolRequestUserInput { .. }))
    }
}

#[cfg(test)]
mod tests {
    use super::super::ThreadBufferedEvent;
    use super::super::ThreadEventStore;
    use crate::app_command::AppCommand as Op;
    use codex_app_server_protocol::CommandExecutionApprovalDecision;
    use codex_app_server_protocol::CommandExecutionRequestApprovalParams;
    use codex_app_server_protocol::FileChangeRequestApprovalParams;
    use codex_app_server_protocol::McpElicitationObjectType;
    use codex_app_server_protocol::McpElicitationSchema;
    use codex_app_server_protocol::McpServerElicitationAction;
    use codex_app_server_protocol::McpServerElicitationRequest;
    use codex_app_server_protocol::McpServerElicitationRequestParams;
    use codex_app_server_protocol::RequestId as AppServerRequestId;
    use codex_app_server_protocol::ServerNotification;
    use codex_app_server_protocol::ServerRequest;
    use codex_app_server_protocol::ServerRequestResolvedNotification;
    use codex_app_server_protocol::ThreadClosedNotification;
    use codex_app_server_protocol::ToolRequestUserInputParams;
    use codex_app_server_protocol::ToolRequestUserInputResponse;
    use codex_app_server_protocol::Turn;
    use codex_app_server_protocol::TurnCompletedNotification;
    use codex_app_server_protocol::TurnStatus;
    use codex_utils_absolute_path::test_support::PathBufExt;
    use codex_utils_absolute_path::test_support::test_path_buf;
    use pretty_assertions::assert_eq;
    use std::collections::BTreeMap;
    use std::collections::HashMap;

    fn request_user_input_request(request_id: i64, item_id: &str) -> ServerRequest {
        ServerRequest::ToolRequestUserInput {
            request_id: AppServerRequestId::Integer(request_id),
            params: ToolRequestUserInputParams {
                thread_id: "thread-1".to_string(),
                turn_id: "turn-1".to_string(),
                item_id: item_id.to_string(),
                questions: Vec::new(),
                is_blocking: true,
                auto_resolution_ms: None,
            },
        }
    }

    fn exec_approval_request(
        call_id: &str,
        approval_id: Option<&str>,
        turn_id: &str,
    ) -> ServerRequest {
        ServerRequest::CommandExecutionRequestApproval {
            request_id: AppServerRequestId::Integer(2),
            params: CommandExecutionRequestApprovalParams {
                kind: Default::default(),
                thread_id: "thread-1".to_string(),
                turn_id: turn_id.to_string(),
                item_id: call_id.to_string(),
                started_at_ms: 0,
                approval_id: approval_id.map(str::to_string),
                environment_id: None,
                reason: None,
                network_approval_context: None,
                command: Some("echo hi".to_string()),
                cwd: Some(test_path_buf("/tmp").abs().into()),
                command_actions: None,
                additional_permissions: None,
                proposed_execpolicy_amendment: None,
                proposed_network_policy_amendments: None,
                available_decisions: None,
            },
        }
    }

    fn patch_approval_request(call_id: &str, turn_id: &str) -> ServerRequest {
        ServerRequest::FileChangeRequestApproval {
            request_id: AppServerRequestId::Integer(3),
            params: FileChangeRequestApprovalParams {
                thread_id: "thread-1".to_string(),
                turn_id: turn_id.to_string(),
                item_id: call_id.to_string(),
                started_at_ms: 0,
                reason: None,
                grant_root: None,
            },
        }
    }

    fn elicitation_request(server_name: &str, request_id: &str, turn_id: &str) -> ServerRequest {
        ServerRequest::McpServerElicitationRequest {
            request_id: AppServerRequestId::String(request_id.to_string()),
            params: McpServerElicitationRequestParams {
                environment_id: None,
                thread_id: "thread-1".to_string(),
                turn_id: Some(turn_id.to_string()),
                server_name: server_name.to_string(),
                request: McpServerElicitationRequest::Form {
                    meta: None,
                    message: "Please confirm".to_string(),
                    requested_schema: McpElicitationSchema {
                        schema_uri: None,
                        type_: McpElicitationObjectType::Object,
                        properties: BTreeMap::new(),
                        required: None,
                    },
                },
            },
        }
    }

    fn turn_completed(turn_id: &str) -> ServerNotification {
        ServerNotification::TurnCompleted(TurnCompletedNotification {
            thread_id: "thread-1".to_string(),
            turn: Turn {
                id: turn_id.to_string(),
                client_turn_id: None,
                root_turn_id: None,
                items_view: codex_app_server_protocol::TurnItemsView::Full,
                items: Vec::new(),
                status: TurnStatus::Completed,
                error: None,
                started_at: None,
                completed_at: Some(0),
                duration_ms: Some(1),
            },
        })
    }

    fn thread_closed() -> ServerNotification {
        ServerNotification::ThreadClosed(ThreadClosedNotification {
            thread_id: "thread-1".to_string(),
        })
    }

    fn request_resolved(request_id: AppServerRequestId) -> ServerNotification {
        ServerNotification::ServerRequestResolved(ServerRequestResolvedNotification {
            thread_id: "thread-1".to_string(),
            request_id,
        })
    }

    #[test]
    fn thread_event_snapshot_keeps_pending_request_user_input() {
        let mut store = ThreadEventStore::new(/*capacity*/ 8);
        let request = request_user_input_request(/*request_id*/ 1, "call-1");

        store.push_request(request);

        let snapshot = store.snapshot();
        assert_eq!(snapshot.events.len(), 1);
        assert!(matches!(
            snapshot.events.first(),
            Some(ThreadBufferedEvent::Request(request))
                if matches!(
                    request.as_ref(),
                    ServerRequest::ToolRequestUserInput { params, .. }
                        if params.item_id == "call-1"
                )
        ));
    }

    #[test]
    fn thread_event_snapshot_drops_resolved_request_user_input_after_user_answer() {
        let mut store = ThreadEventStore::new(/*capacity*/ 8);
        store.push_request(request_user_input_request(/*request_id*/ 1, "call-1"));

        store.note_outbound_op(&Op::UserInputAnswer {
            id: AppServerRequestId::Integer(1),
            response: ToolRequestUserInputResponse {
                answers: HashMap::new(),
            },
        });

        let snapshot = store.snapshot();
        assert!(
            snapshot.events.is_empty(),
            "resolved request_user_input prompt should not replay on thread switch"
        );
    }

    #[test]
    fn thread_event_snapshot_drops_resolved_request_user_input_after_server_resolution() {
        let mut store = ThreadEventStore::new(/*capacity*/ 8);
        store.push_request(request_user_input_request(/*request_id*/ 1, "call-1"));

        store.push_notification(request_resolved(AppServerRequestId::Integer(1)));

        let snapshot = store.snapshot();
        assert!(
            snapshot.events.iter().all(|event| {
                !matches!(
                    event,
                    ThreadBufferedEvent::Request(request)
                        if matches!(
                            request.as_ref(),
                            ServerRequest::ToolRequestUserInput { .. }
                        )
                )
            }),
            "server-resolved request_user_input prompt should not replay on thread switch"
        );
    }

    #[test]
    fn thread_event_snapshot_drops_resolved_exec_approval_after_outbound_response() {
        let mut store = ThreadEventStore::new(/*capacity*/ 8);
        store.push_request(exec_approval_request(
            "call-1",
            Some("approval-1"),
            "turn-1",
        ));

        store.note_outbound_op(&Op::ExecApproval {
            id: AppServerRequestId::Integer(2),
            decision: CommandExecutionApprovalDecision::Accept,
        });

        let snapshot = store.snapshot();
        assert!(
            snapshot.events.is_empty(),
            "resolved exec approval prompt should not replay on thread switch"
        );
    }

    #[test]
    fn thread_event_snapshot_drops_resolved_exec_approval_after_server_resolution() {
        let mut store = ThreadEventStore::new(/*capacity*/ 1);
        let first = exec_approval_request("call-1", Some("approval-1"), "turn-1");
        let mut second = first.clone();
        let ServerRequest::CommandExecutionRequestApproval { request_id, .. } = &mut second else {
            unreachable!()
        };
        *request_id = AppServerRequestId::String("2".into());
        store.push_request(first);
        store.push_request(second.clone());
        store.push_request(second.clone());

        // A repeated resolution can evict its predecessor but cannot withdraw its namesake.
        for _ in 0..2 {
            store.push_notification(request_resolved(AppServerRequestId::Integer(2)));
        }
        assert_eq!(store.pending_replay_requests(), [second.clone()]);
        assert_eq!(
            store
                .snapshot()
                .events
                .iter()
                .filter_map(|event| match event {
                    ThreadBufferedEvent::Request(request) => Some(request.as_ref()),
                    _ => None,
                })
                .collect::<Vec<_>>(),
            [&second]
        );
    }

    #[test]
    fn thread_event_snapshot_drops_answered_request_user_input_for_multi_prompt_turn() {
        let mut store = ThreadEventStore::new(/*capacity*/ 8);
        store.push_request(request_user_input_request(/*request_id*/ 1, "call-1"));

        store.note_outbound_op(&Op::UserInputAnswer {
            id: AppServerRequestId::Integer(1),
            response: ToolRequestUserInputResponse {
                answers: HashMap::new(),
            },
        });

        store.push_request(request_user_input_request(/*request_id*/ 2, "call-2"));

        let snapshot = store.snapshot();
        assert_eq!(snapshot.events.len(), 1);
        assert!(matches!(
            snapshot.events.first(),
            Some(ThreadBufferedEvent::Request(request))
                if matches!(
                    request.as_ref(),
                    ServerRequest::ToolRequestUserInput { params, .. }
                        if params.item_id == "call-2"
                )
        ));
    }

    #[test]
    fn answering_the_second_question_preserves_the_first_even_with_the_same_item_id() {
        let mut store = ThreadEventStore::new(/*capacity*/ 8);
        let first = request_user_input_request(/*request_id*/ 1, "same");
        store.push_request(first.clone());
        store.push_request(request_user_input_request(/*request_id*/ 2, "same"));
        store.note_outbound_op(&Op::UserInputAnswer {
            id: AppServerRequestId::Integer(2),
            response: ToolRequestUserInputResponse {
                answers: HashMap::new(),
            },
        });
        let snapshot = store.snapshot();
        assert_eq!(snapshot.events.len(), 1);
        let Some(ThreadBufferedEvent::Request(request)) = snapshot.events.first() else {
            panic!("expected the unanswered request");
        };
        assert_eq!(request.as_ref(), &first);
    }

    #[test]
    fn thread_event_snapshot_drops_resolved_patch_approval_after_outbound_approval() {
        let mut store = ThreadEventStore::new(/*capacity*/ 8);
        store.push_request(patch_approval_request("call-1", "turn-1"));

        store.note_outbound_op(&Op::PatchApproval {
            id: AppServerRequestId::Integer(3),
            decision: codex_app_server_protocol::FileChangeApprovalDecision::Accept,
        });

        let snapshot = store.snapshot();
        assert!(
            snapshot.events.is_empty(),
            "resolved patch approval prompt should not replay on thread switch"
        );
    }

    #[test]
    fn thread_event_snapshot_drops_pending_approvals_when_turn_completes() {
        let mut store = ThreadEventStore::new(/*capacity*/ 8);
        store.push_request(exec_approval_request(
            "exec-call-1",
            Some("approval-1"),
            "turn-1",
        ));
        store.push_request(patch_approval_request("patch-call-1", "turn-1"));
        store.push_notification(turn_completed("turn-1"));

        let snapshot = store.snapshot();
        assert!(snapshot.events.iter().all(|event| {
            !matches!(
                event,
                ThreadBufferedEvent::Request(request)
                    if matches!(
                        request.as_ref(),
                        ServerRequest::CommandExecutionRequestApproval { .. }
                            | ServerRequest::FileChangeRequestApproval { .. }
                    )
            )
        }));
    }

    #[test]
    fn thread_event_snapshot_drops_resolved_elicitation_after_outbound_resolution() {
        let request_id = AppServerRequestId::String("request-1".to_string());
        for response in [
            Op::ResolveElicitation {
                server_name: "server-1".to_string(),
                request_id: request_id.clone(),
                decision: McpServerElicitationAction::Accept,
                content: None,
                meta: None,
            },
            Op::ResolveUserVerification {
                server_name: "server-1".to_string(),
                request_id,
                response: crate::app_command::UserVerificationResponse::Cancel,
            },
        ] {
            let mut store = ThreadEventStore::new(/*capacity*/ 8);
            let mut request = elicitation_request("server-1", "request-1", "turn-1");
            if matches!(&response, Op::ResolveUserVerification { .. })
                && let ServerRequest::McpServerElicitationRequest { params, .. } = &mut request
            {
                params.request = McpServerElicitationRequest::UserVerification {
                    meta: None,
                    title: "Verify".to_string(),
                    description: "Approve deployment".to_string(),
                    challenge: "AQID".to_string(),
                };
            }
            store.push_request(request);
            assert_eq!(store.snapshot().events.len(), 1);
            store.note_outbound_op(&response);
            assert!(
                store.snapshot().events.is_empty(),
                "resolved elicitation prompt should not replay on thread switch"
            );
        }
    }

    #[test]
    fn thread_event_store_reports_pending_thread_approvals() {
        let mut store = ThreadEventStore::new(/*capacity*/ 8);
        assert_eq!(store.has_pending_thread_approvals(), false);

        store.push_request(exec_approval_request(
            "call-1", /*approval_id*/ None, "turn-1",
        ));

        assert_eq!(store.has_pending_thread_approvals(), true);

        store.note_outbound_op(&Op::ExecApproval {
            id: AppServerRequestId::Integer(2),
            decision: CommandExecutionApprovalDecision::Accept,
        });

        assert_eq!(store.has_pending_thread_approvals(), false);
    }

    #[test]
    fn request_user_input_does_not_count_as_pending_thread_approval() {
        let mut store = ThreadEventStore::new(/*capacity*/ 8);
        store.push_request(request_user_input_request(/*request_id*/ 1, "call-1"));

        assert_eq!(store.has_pending_thread_approvals(), false);
    }

    #[test]
    fn thread_event_snapshot_drops_pending_requests_when_thread_closes() {
        let mut store = ThreadEventStore::new(/*capacity*/ 8);
        store.push_request(exec_approval_request(
            "call-1", /*approval_id*/ None, "turn-1",
        ));
        store.push_notification(thread_closed());

        assert!(store.snapshot().events.iter().all(|event| {
            !matches!(
                event,
                ThreadBufferedEvent::Request(request)
                    if matches!(
                        request.as_ref(),
                        ServerRequest::CommandExecutionRequestApproval { .. }
                    )
            )
        }));
    }
}
