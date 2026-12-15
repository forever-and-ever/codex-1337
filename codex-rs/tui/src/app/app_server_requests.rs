//! Tracks pending approvals and questions on their originating connections.
//! The typed RPC ID names a wait. An item label is never a reply address.

use std::collections::HashMap;

use crate::app_command::AppCommand;
use crate::app_server_approval_conversions::granted_permission_profile_from_request;
use crate::history_cell;
use codex_app_server_client::AppServerReplyHandle;
use codex_app_server_client::AppServerRequestHandle;
use codex_app_server_protocol::CommandExecutionRequestApprovalResponse;
use codex_app_server_protocol::FileChangeRequestApprovalResponse;
use codex_app_server_protocol::McpServerElicitationRequestResponse;
use codex_app_server_protocol::PermissionsRequestApprovalResponse;
use codex_app_server_protocol::RequestId as AppServerRequestId;
use codex_app_server_protocol::ServerRequest;
use codex_app_server_protocol::ToolRequestUserInputAnswer;
use codex_app_server_protocol::ToolRequestUserInputQuestion;
use codex_protocol::request_permissions::PermissionGrantScope;
use codex_protocol::request_permissions::RequestPermissionProfile as CoreRequestPermissionProfile;

#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct AppServerRequestResolution {
    pub(super) request_id: AppServerRequestId,
    pub(super) result: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct UnsupportedAppServerRequest {
    pub(super) request_id: AppServerRequestId,
    pub(super) message: String,
}

#[path = "reply_book.rs"]
mod reply_book;
#[path = "reply_identity.rs"]
mod reply_identity;

pub(crate) use reply_book::Prompt;
use reply_book::Wait;
pub(crate) use reply_identity::ResolvedAppServerRequest;
pub(super) use reply_identity::answer_for;
pub(super) use reply_identity::prompt_for;

type Pending = Wait<PendingUserInputRequest, Option<AppServerReplyHandle>>;

pub(in crate::app) struct BufferedServerRequest {
    pub(in crate::app) request: ServerRequest,
    pub(in crate::app) reply: AppServerReplyHandle,
}

impl BufferedServerRequest {
    pub(in crate::app) fn new(request: ServerRequest, origin: &AppServerRequestHandle) -> Self {
        Self {
            reply: origin.server_request_reply_handle(request.id().clone()),
            request,
        }
    }
}

#[derive(Debug, Default)]
pub(super) struct PendingAppServerRequests {
    requests: HashMap<(String, AppServerRequestId), Pending>,
    pub(super) user_verification: super::user_verification_requests::UserVerificationRequests,
}

impl PendingAppServerRequests {
    pub(super) fn is_empty(&self) -> bool {
        self.requests.is_empty()
    }

    fn canonical_thread_id(thread_id: &str) -> String {
        codex_protocol::ThreadId::from_string(thread_id)
            .map(|thread_id| thread_id.to_string())
            .unwrap_or_else(|_| thread_id.to_string())
    }

    pub(super) fn clear(&mut self) {
        self.retain_threads(|_| false);
    }

    pub(super) fn retain_threads(&mut self, mut keep: impl FnMut(&str) -> bool) {
        self.user_verification.retain_threads(&mut keep);
        self.retain_replayable_requests(keep);
    }

    /// A verification belongs to its original connection. The server excludes it
    /// from thread/resume replay, so it lives until resolved or its owner disconnects.
    pub(super) fn retain_replayable_requests(&mut self, mut keep: impl FnMut(&str) -> bool) {
        self.requests.retain(|(thread, id), pending| {
            keep(thread)
                || matches!(&pending.prompt, Prompt::Mcp(server)
                if self.user_verification.contains(thread, server, id))
        });
    }

    pub(super) fn cancel_thread_verification(&mut self, thread_id: &str) {
        let thread = Self::canonical_thread_id(thread_id);
        for (server_name, request_id) in self.user_verification.cancel_thread(&thread) {
            reply_book::claim(
                &mut self.requests,
                (thread.clone(), request_id),
                Some(Prompt::Mcp(&server_name)),
            );
        }
    }

    #[cfg(test)]
    pub(super) fn note_server_request(
        &mut self,
        request: &ServerRequest,
    ) -> Option<UnsupportedAppServerRequest> {
        self.note_server_request_owned(request, /*reply*/ None)
    }

    fn note_server_request_owned(
        &mut self,
        request: &ServerRequest,
        reply: Option<AppServerReplyHandle>,
    ) -> Option<UnsupportedAppServerRequest> {
        let (thread_id, prompt) = match request {
            ServerRequest::CommandExecutionRequestApproval { params, .. } => {
                (&params.thread_id, Prompt::Command)
            }
            ServerRequest::FileChangeRequestApproval { params, .. } => {
                (&params.thread_id, Prompt::Patch)
            }
            ServerRequest::PermissionsRequestApproval { request_id, params } => {
                // Validate while the server can still receive an explicit rejection.
                if let Err(err) = CoreRequestPermissionProfile::try_from(params.permissions.clone())
                {
                    return Some(UnsupportedAppServerRequest {
                        request_id: request_id.clone(),
                        message: format!("failed to localize requested filesystem paths: {err}"),
                    });
                }
                (&params.thread_id, Prompt::Permissions)
            }
            ServerRequest::ToolRequestUserInput { params, .. } => (
                &params.thread_id,
                Prompt::Question(PendingUserInputRequest {
                    item_id: params.item_id.clone(),
                    questions: params.questions.clone(),
                }),
            ),
            ServerRequest::McpServerElicitationRequest { params, .. } => {
                (&params.thread_id, Prompt::Mcp(params.server_name.clone()))
            }
            ServerRequest::DynamicToolCall { .. } => return None,
            ServerRequest::ChatgptAuthTokensRefresh { .. } => return None,
            ServerRequest::AttestationGenerate { request_id, .. } => {
                return Some(UnsupportedAppServerRequest {
                    request_id: request_id.clone(),
                    message: "Attestation generation is not available in TUI.".to_string(),
                });
            }
            ServerRequest::ApplyPatchApproval { request_id, .. } => {
                return Some(UnsupportedAppServerRequest {
                    request_id: request_id.clone(),
                    message: "Legacy patch approval requests are not available in TUI yet."
                        .to_string(),
                });
            }
            ServerRequest::ExecCommandApproval { request_id, .. } => {
                return Some(UnsupportedAppServerRequest {
                    request_id: request_id.clone(),
                    message: "Legacy command approval requests are not available in TUI yet."
                        .to_string(),
                });
            }
        };
        let thread = Self::canonical_thread_id(thread_id);
        let key = (thread.clone(), request.id().clone());
        if reply_book::register(&mut self.requests, key, Wait { prompt, reply })
            && let ServerRequest::McpServerElicitationRequest { request_id, params } = request
        {
            self.user_verification
                .note_request(&thread, request_id, params);
        }
        None
    }

    pub(in crate::app) fn note_buffered_request(
        &mut self,
        request: &BufferedServerRequest,
    ) -> Option<UnsupportedAppServerRequest> {
        self.note_server_request_owned(&request.request, Some(request.reply.clone()))
    }

    #[cfg(test)]
    pub(super) fn take_resolution<T>(
        &mut self,
        thread_id: &str,
        op: T,
    ) -> Result<Option<AppServerRequestResolution>, String>
    where
        T: Into<AppCommand>,
    {
        Ok(self
            .take_resolution_record(thread_id, op)?
            .map(|resolution| AppServerRequestResolution {
                request_id: resolution.request_id,
                result: resolution.result,
            }))
    }

    pub(in crate::app) fn take_resolution_record<T>(
        &mut self,
        thread_id: &str,
        op: T,
    ) -> Result<Option<PendingResolution>, String>
    where
        T: Into<AppCommand>,
    {
        let thread_id = Self::canonical_thread_id(thread_id);
        let op: AppCommand = match op.into() {
            AppCommand::ResolveUserVerification {
                server_name,
                request_id,
                response,
            } => {
                let (decision, content, meta) = match response {
                    crate::app_command::UserVerificationResponse::Accept { proof } => (
                        codex_app_server_protocol::McpServerElicitationAction::Accept,
                        Some(
                            serde_json::to_value(proof)
                                .map_err(|_| "Invalid verification proof".to_string())?,
                        ),
                        None,
                    ),
                    crate::app_command::UserVerificationResponse::Cancel => (
                        codex_app_server_protocol::McpServerElicitationAction::Cancel,
                        None,
                        Some(serde_json::json!({"openai/userVerificationReason": "userCancelled"})),
                    ),
                    crate::app_command::UserVerificationResponse::Failed { error } => {
                        // Serialize only the closed protocol reason, never the display message.
                        let error = serde_json::to_value(error)
                            .map_err(|_| "Invalid verification error".to_string())?;
                        (
                            codex_app_server_protocol::McpServerElicitationAction::Cancel,
                            None,
                            Some(
                                serde_json::json!({"openai/userVerificationReason": error["reason"]}),
                            ),
                        )
                    }
                };
                AppCommand::ResolveElicitation {
                    server_name,
                    request_id,
                    decision,
                    content,
                    meta,
                }
            }
            op => op,
        };
        let Some((request_id, kind)) = answer_for(&op) else {
            return Ok(None);
        };
        let key = (thread_id.clone(), request_id.clone());
        let Some(Wait { prompt, reply }) = reply_book::claim(&mut self.requests, key, Some(kind))
        else {
            return Ok(None);
        };
        let mut history = None;
        let result = match &op {
            AppCommand::ExecApproval { decision, .. } => {
                serde_json::to_value(CommandExecutionRequestApprovalResponse {
                    decision: decision.clone(),
                })
            }
            AppCommand::PatchApproval { decision, .. } => {
                serde_json::to_value(FileChangeRequestApprovalResponse {
                    decision: decision.clone(),
                })
            }
            AppCommand::RequestPermissionsResponse { response, .. } => {
                let message = if response.permissions.is_empty() {
                    "You did not grant additional permissions"
                } else if response.strict_auto_review {
                    "You granted additional permissions with strict auto review"
                } else if response.scope == PermissionGrantScope::Session {
                    "You granted additional permissions for this session"
                } else {
                    "You granted additional permissions"
                };
                history = Some(PromptResolutionHistory::Permissions(message));
                serde_json::to_value(PermissionsRequestApprovalResponse {
                    permissions: granted_permission_profile_from_request(
                        response.permissions.clone(),
                    ),
                    scope: response.scope.into(),
                    strict_auto_review: response.strict_auto_review.then_some(true),
                })
            }
            AppCommand::UserInputAnswer { response, .. } => {
                let Prompt::Question(question) = prompt else {
                    unreachable!("a question answer can claim only a question");
                };
                history = Some(PromptResolutionHistory::Question {
                    item_id: question.item_id,
                    questions: question.questions,
                    answers: response.answers.clone(),
                });
                serde_json::to_value(response)
            }
            AppCommand::ResolveElicitation {
                server_name,
                decision,
                content,
                meta,
                ..
            } => {
                self.user_verification
                    .remove(&thread_id, server_name, request_id);
                serde_json::to_value(McpServerElicitationRequestResponse {
                    action: *decision,
                    content: content.clone(),
                    meta: meta.clone(),
                })
            }
            _ => unreachable!("only a reply can claim a request"),
        }
        .map_err(|err| format!("failed to serialize prompt response: {err}"))?;
        Ok(Some(PendingResolution {
            #[cfg(test)]
            request_id: request_id.clone(),
            reply,
            result,
            history,
        }))
    }

    pub(super) fn resolve_notification(
        &mut self,
        thread_id: &str,
        request_id: &AppServerRequestId,
    ) -> Option<ResolvedAppServerRequest> {
        let thread_id = Self::canonical_thread_id(thread_id);
        let key = (thread_id.clone(), request_id.clone());
        let wait = reply_book::claim(&mut self.requests, key, None)?;
        let prompt = match wait.prompt {
            Prompt::Command => Prompt::Command,
            Prompt::Patch => Prompt::Patch,
            Prompt::Permissions => Prompt::Permissions,
            Prompt::Question(_) => Prompt::Question(()),
            Prompt::Mcp(server) => {
                self.user_verification
                    .remove(&thread_id, &server, request_id);
                Prompt::Mcp(server)
            }
        };
        Some(ResolvedAppServerRequest {
            thread_id,
            request_id: request_id.clone(),
            prompt,
        })
    }

    pub(super) fn contains_server_request(&self, request: &ServerRequest) -> bool {
        matches!(request, ServerRequest::ChatgptAuthTokensRefresh { .. })
            || self.pending_request(request).is_some()
    }

    fn pending_request(&self, request: &ServerRequest) -> Option<&Pending> {
        let (thread, prompt) = prompt_for(request)?;
        self.requests
            .get(&(Self::canonical_thread_id(thread), request.id().clone()))
            .filter(|wait| wait.prompt.matches(&prompt))
    }

    pub(in crate::app) fn buffered_request(
        &self,
        request: ServerRequest,
    ) -> Option<BufferedServerRequest> {
        let reply = self.pending_request(&request)?.reply.clone()?;
        Some(BufferedServerRequest { request, reply })
    }
}

#[derive(Debug)]
struct PendingUserInputRequest {
    item_id: String,
    questions: Vec<ToolRequestUserInputQuestion>,
}

pub(in crate::app) struct PendingResolution {
    #[cfg(test)]
    pub(in crate::app) request_id: AppServerRequestId,
    pub(in crate::app) reply: Option<AppServerReplyHandle>,
    pub(in crate::app) result: serde_json::Value,
    /// Only publish the decision after the original connection accepts the reply.
    pub(in crate::app) history: Option<PromptResolutionHistory>,
}

#[derive(Clone, Debug)]
pub(in crate::app) enum PromptResolutionHistory {
    Permissions(&'static str),
    Question {
        item_id: String,
        questions: Vec<ToolRequestUserInputQuestion>,
        answers: HashMap<String, ToolRequestUserInputAnswer>,
    },
}

impl PromptResolutionHistory {
    pub(in crate::app) fn into_cell(self) -> Box<dyn history_cell::HistoryCell> {
        match self {
            Self::Permissions(message) => {
                Box::new(history_cell::PlainHistoryCell::new(vec![message.into()]))
            }
            Self::Question {
                item_id,
                questions,
                answers,
            } => Box::new(history_cell::RequestUserInputResultCell {
                call_id: Some(item_id),
                questions,
                answers,
                interrupted: false,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::PendingAppServerRequests;
    use super::Prompt;
    use super::ResolvedAppServerRequest;
    use super::UnsupportedAppServerRequest;
    use crate::app_command::AppCommand as Op;
    use codex_app_server_protocol::AdditionalFileSystemPermissions;
    use codex_app_server_protocol::AdditionalNetworkPermissions;
    use codex_app_server_protocol::CommandExecutionApprovalDecision;
    use codex_app_server_protocol::CommandExecutionRequestApprovalParams;
    use codex_app_server_protocol::FileChangeApprovalDecision;
    use codex_app_server_protocol::FileChangeRequestApprovalParams;
    use codex_app_server_protocol::McpElicitationObjectType;
    use codex_app_server_protocol::McpElicitationSchema;
    use codex_app_server_protocol::McpServerElicitationAction;
    use codex_app_server_protocol::McpServerElicitationRequest;
    use codex_app_server_protocol::McpServerElicitationRequestParams;
    use codex_app_server_protocol::PermissionGrantScope;
    use codex_app_server_protocol::PermissionsRequestApprovalParams;
    use codex_app_server_protocol::PermissionsRequestApprovalResponse;
    use codex_app_server_protocol::RequestId as AppServerRequestId;
    use codex_app_server_protocol::ServerRequest;
    use codex_app_server_protocol::ToolRequestUserInputAnswer;
    use codex_app_server_protocol::ToolRequestUserInputParams;
    use codex_app_server_protocol::ToolRequestUserInputResponse;
    use codex_protocol::models::FileSystemPermissions;
    use codex_protocol::models::NetworkPermissions;
    use codex_protocol::request_permissions::RequestPermissionProfile;
    use codex_utils_absolute_path::AbsolutePathBuf;
    use pretty_assertions::assert_eq;
    use serde_json::json;
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    #[test]
    fn resolves_exec_approval_through_app_server_request_id() {
        let mut pending = PendingAppServerRequests::default();
        let request = ServerRequest::CommandExecutionRequestApproval {
            request_id: AppServerRequestId::Integer(41),
            params: CommandExecutionRequestApprovalParams {
                kind: Default::default(),
                thread_id: "thread-1".to_string(),
                turn_id: "turn-1".to_string(),
                item_id: "call-1".to_string(),
                started_at_ms: 0,
                approval_id: Some("approval-1".to_string()),
                environment_id: None,
                reason: None,
                network_approval_context: None,
                command: Some("ls".to_string()),
                cwd: None,
                command_actions: None,
                additional_permissions: None,
                proposed_execpolicy_amendment: None,
                proposed_network_policy_amendments: None,
                available_decisions: None,
            },
        };

        assert_eq!(pending.note_server_request(&request), None);

        let resolution = pending
            .take_resolution(
                "thread-1",
                &Op::ExecApproval {
                    id: AppServerRequestId::Integer(41),
                    decision: CommandExecutionApprovalDecision::Accept,
                },
            )
            .expect("resolution should serialize")
            .expect("request should be pending");

        assert_eq!(resolution.request_id, AppServerRequestId::Integer(41));
        assert_eq!(resolution.result, json!({ "decision": "accept" }));
    }

    #[test]
    fn colliding_approvals_resolve_only_on_their_own_thread() {
        let approvals = [
            (
                "item/commandExecution/requestApproval",
                Op::ExecApproval {
                    id: AppServerRequestId::Integer(1),
                    decision: CommandExecutionApprovalDecision::Accept,
                },
            ),
            (
                "item/fileChange/requestApproval",
                Op::PatchApproval {
                    id: AppServerRequestId::Integer(1),
                    decision: FileChangeApprovalDecision::Accept,
                },
            ),
            (
                "item/permissions/requestApproval",
                Op::RequestPermissionsResponse {
                    id: AppServerRequestId::Integer(1),
                    response: codex_protocol::request_permissions::RequestPermissionsResponse {
                        permissions: RequestPermissionProfile::default(),
                        scope: codex_protocol::request_permissions::PermissionGrantScope::Turn,
                        strict_auto_review: false,
                    },
                },
            ),
        ];

        for (method, op) in approvals {
            let mut pending = PendingAppServerRequests::default();
            let thread_ids = [
                codex_protocol::ThreadId::new().to_string(),
                codex_protocol::ThreadId::new().to_string(),
            ];
            for (index, thread_id) in thread_ids.iter().enumerate() {
                let wire_thread_id = if index == 0 {
                    thread_id.to_ascii_uppercase()
                } else {
                    thread_id.replace('-', "")
                };
                let request: ServerRequest = serde_json::from_value(json!({
                    "method": method,
                    "id": 1,
                    "params": {
                        "threadId": wire_thread_id,
                        "turnId": "turn-1",
                        "itemId": "shared-id",
                        "startedAtMs": 0,
                        "cwd": if cfg!(windows) { r"C:\tmp" } else { "/tmp" },
                        "permissions": {},
                    },
                }))
                .expect("approval request should deserialize");
                assert_eq!(pending.note_server_request(&request), None);
                assert!(pending.contains_server_request(&request));
            }
            assert!(
                pending
                    .take_resolution("unrelated-thread", &op)
                    .unwrap()
                    .is_none()
            );
            let [remote, local] = thread_ids;
            let id = AppServerRequestId::Integer(1);
            let resolved = pending.resolve_notification(&remote, &id).unwrap();
            assert_eq!(resolved.thread_id, remote);
            assert_eq!(pending.take_resolution(&remote, &op).unwrap(), None);
            let resolution = pending
                .take_resolution(&local, &op)
                .unwrap()
                .expect("the other thread's approval should still be pending");
            assert_eq!(resolution.request_id, id);
        }
    }

    #[test]
    fn rejects_permissions_with_paths_that_cannot_be_localized() {
        let mut pending = PendingAppServerRequests::default();
        let request_id = AppServerRequestId::Integer(7);
        let permissions = codex_app_server_protocol::RequestPermissionProfile {
            network: None,
            file_system: Some(AdditionalFileSystemPermissions {
                read: Some(vec![
                    serde_json::from_value(json!("relative/path"))
                        .expect("relative API path should deserialize"),
                ]),
                write: None,
                glob_scan_max_depth: None,
                entries: None,
            }),
        };
        let localization_error =
            RequestPermissionProfile::try_from(permissions.clone()).expect_err("relative path");
        let cwd = AbsolutePathBuf::try_from(PathBuf::from(if cfg!(windows) {
            r"C:\tmp"
        } else {
            "/tmp"
        }))
        .expect("path must be absolute");

        assert_eq!(
            pending.note_server_request(&ServerRequest::PermissionsRequestApproval {
                request_id: request_id.clone(),
                params: PermissionsRequestApprovalParams {
                    thread_id: "thread-1".to_string(),
                    turn_id: "turn-1".to_string(),
                    item_id: "perm-1".to_string(),
                    environment_id: None,
                    started_at_ms: 0,
                    cwd: cwd.into(),
                    reason: None,
                    permissions,
                },
            }),
            Some(UnsupportedAppServerRequest {
                request_id,
                message: format!(
                    "failed to localize requested filesystem paths: {localization_error}"
                ),
            })
        );
    }

    #[test]
    fn resolves_permissions_and_user_input_through_app_server_request_id() {
        let mut pending = PendingAppServerRequests::default();
        let read_path = if cfg!(windows) {
            r"C:\tmp\read-only"
        } else {
            "/tmp/read-only"
        };
        let write_path = if cfg!(windows) {
            r"C:\tmp\write"
        } else {
            "/tmp/write"
        };
        let absolute_path = |path: &str| {
            AbsolutePathBuf::try_from(PathBuf::from(path)).expect("path must be absolute")
        };

        let permission = |id| ServerRequest::PermissionsRequestApproval {
            request_id: AppServerRequestId::Integer(id),
            params: PermissionsRequestApprovalParams {
                thread_id: "thread-1".to_string(),
                turn_id: "turn-1".to_string(),
                item_id: "perm-1".to_string(),
                environment_id: None,
                started_at_ms: 0,
                cwd: absolute_path(if cfg!(windows) { r"C:\tmp" } else { "/tmp" }).into(),
                reason: None,
                permissions: serde_json::from_value(json!({
                    "network": { "enabled": null }
                }))
                .expect("valid permissions"),
            },
        };
        // A later request can reuse the same item ID while the first is still visible.
        assert_eq!(pending.note_server_request(&permission(/*id*/ 7)), None);
        assert_eq!(pending.note_server_request(&permission(/*id*/ 9)), None);
        assert!(
            pending
                .resolve_notification("thread-1", &AppServerRequestId::Integer(9))
                .is_some()
        );
        assert_eq!(
            pending.note_server_request(&ServerRequest::ToolRequestUserInput {
                request_id: AppServerRequestId::Integer(8),
                params: ToolRequestUserInputParams {
                    thread_id: "thread-1".to_string(),
                    turn_id: "turn-2".to_string(),
                    item_id: "tool-1".to_string(),
                    questions: Vec::new(),
                    is_blocking: true,
                    auto_resolution_ms: None,
                },
            }),
            None
        );

        let permissions = pending
            .take_resolution(
                "thread-1",
                &Op::RequestPermissionsResponse {
                    id: AppServerRequestId::Integer(7),
                    response: codex_protocol::request_permissions::RequestPermissionsResponse {
                        permissions: RequestPermissionProfile {
                            network: Some(NetworkPermissions {
                                enabled: Some(true),
                            }),
                            file_system: Some(FileSystemPermissions::from_read_write_roots(
                                Some(vec![absolute_path(read_path)]),
                                Some(vec![absolute_path(write_path)]),
                            )),
                        },
                        scope: codex_protocol::request_permissions::PermissionGrantScope::Session,
                        strict_auto_review: false,
                    },
                },
            )
            .expect("permissions response should serialize")
            .expect("permissions request should be pending");
        assert_eq!(permissions.request_id, AppServerRequestId::Integer(7));
        assert_eq!(
            serde_json::from_value::<PermissionsRequestApprovalResponse>(permissions.result)
                .expect("permissions response should decode"),
            PermissionsRequestApprovalResponse {
                permissions: codex_app_server_protocol::GrantedPermissionProfile {
                    network: Some(AdditionalNetworkPermissions {
                        enabled: Some(true),
                    }),
                    file_system: Some(AdditionalFileSystemPermissions {
                        read: Some(vec![absolute_path(read_path).into()]),
                        write: Some(vec![absolute_path(write_path).into()]),
                        glob_scan_max_depth: None,
                        entries: Some(vec![
                            codex_app_server_protocol::FileSystemSandboxEntry {
                                path: codex_app_server_protocol::FileSystemPath::Path {
                                    path: absolute_path(read_path).into(),
                                },
                                access: codex_app_server_protocol::FileSystemAccessMode::Read,
                            },
                            codex_app_server_protocol::FileSystemSandboxEntry {
                                path: codex_app_server_protocol::FileSystemPath::Path {
                                    path: absolute_path(write_path).into(),
                                },
                                access: codex_app_server_protocol::FileSystemAccessMode::Write,
                            },
                        ]),
                    }),
                },
                scope: PermissionGrantScope::Session,
                strict_auto_review: None,
            }
        );

        let user_input = pending
            .take_resolution(
                "thread-1",
                &Op::UserInputAnswer {
                    id: AppServerRequestId::Integer(8),
                    response: ToolRequestUserInputResponse {
                        answers: std::iter::once((
                            "question".to_string(),
                            ToolRequestUserInputAnswer {
                                answers: vec!["yes".to_string()],
                            },
                        ))
                        .collect(),
                    },
                },
            )
            .expect("user input response should serialize")
            .expect("user input request should be pending");
        assert_eq!(user_input.request_id, AppServerRequestId::Integer(8));
        assert_eq!(
            serde_json::from_value::<ToolRequestUserInputResponse>(user_input.result)
                .expect("user input response should decode"),
            ToolRequestUserInputResponse {
                answers: std::iter::once((
                    "question".to_string(),
                    ToolRequestUserInputAnswer {
                        answers: vec!["yes".to_string()],
                    },
                ))
                .collect(),
            }
        );
    }

    #[test]
    fn correlates_mcp_elicitation_server_request_with_resolution() {
        let mut pending = PendingAppServerRequests::default();

        assert_eq!(
            pending.note_server_request(&ServerRequest::McpServerElicitationRequest {
                request_id: AppServerRequestId::Integer(12),
                params: McpServerElicitationRequestParams {
                    environment_id: None,
                    thread_id: "thread-1".to_string(),
                    turn_id: Some("turn-1".to_string()),
                    server_name: "example".to_string(),
                    request: McpServerElicitationRequest::Form {
                        meta: None,
                        message: "Need input".to_string(),
                        requested_schema: McpElicitationSchema {
                            schema_uri: None,
                            type_: McpElicitationObjectType::Object,
                            properties: BTreeMap::new(),
                            required: None,
                        },
                    },
                },
            }),
            None
        );

        let resolution = pending
            .take_resolution(
                "thread-1",
                &Op::ResolveElicitation {
                    server_name: "example".to_string(),
                    request_id: AppServerRequestId::Integer(12),
                    decision: McpServerElicitationAction::Accept,
                    content: Some(json!({ "answer": "yes" })),
                    meta: Some(json!({ "source": "tui" })),
                },
            )
            .expect("elicitation response should serialize")
            .expect("elicitation request should be pending");

        assert_eq!(resolution.request_id, AppServerRequestId::Integer(12));
        assert_eq!(
            resolution.result,
            json!({
                "action": "accept",
                "content": { "answer": "yes" },
                "_meta": { "source": "tui" }
            })
        );
    }

    #[test]
    fn does_not_mark_chatgpt_auth_refresh_as_unsupported() {
        let mut pending = PendingAppServerRequests::default();

        assert_eq!(
            pending.note_server_request(&ServerRequest::ChatgptAuthTokensRefresh {
                request_id: AppServerRequestId::Integer(100),
                params: codex_app_server_protocol::ChatgptAuthTokensRefreshParams {
                    reason: codex_app_server_protocol::ChatgptAuthTokensRefreshReason::Unauthorized,
                    previous_account_id: Some("workspace-1".to_string()),
                },
            }),
            None
        );
    }

    #[test]
    fn resolves_patch_approval_through_app_server_request_id() {
        let mut pending = PendingAppServerRequests::default();
        assert_eq!(
            pending.note_server_request(&ServerRequest::FileChangeRequestApproval {
                request_id: AppServerRequestId::Integer(13),
                params: FileChangeRequestApprovalParams {
                    thread_id: "thread-1".to_string(),
                    turn_id: "turn-1".to_string(),
                    item_id: "patch-1".to_string(),
                    started_at_ms: 0,
                    reason: None,
                    grant_root: None,
                },
            }),
            None
        );

        let resolution = pending
            .take_resolution(
                "thread-1",
                &Op::PatchApproval {
                    id: AppServerRequestId::Integer(13),
                    decision: FileChangeApprovalDecision::Cancel,
                },
            )
            .expect("resolution should serialize")
            .expect("request should be pending");

        assert_eq!(resolution.request_id, AppServerRequestId::Integer(13));
        assert_eq!(resolution.result, json!({ "decision": "cancel" }));
    }

    #[test]
    fn resolve_notification_returns_resolved_exec_request() {
        let mut pending = PendingAppServerRequests::default();
        let thread_id = codex_protocol::ThreadId::new().to_string();
        assert_eq!(
            pending.note_server_request(&ServerRequest::CommandExecutionRequestApproval {
                request_id: AppServerRequestId::Integer(41),
                params: CommandExecutionRequestApprovalParams {
                    kind: Default::default(),
                    thread_id: thread_id.to_ascii_uppercase(),
                    turn_id: "turn-1".to_string(),
                    item_id: "call-1".to_string(),
                    started_at_ms: 0,
                    approval_id: Some("approval-1".to_string()),
                    environment_id: None,
                    reason: None,
                    network_approval_context: None,
                    command: Some("ls".to_string()),
                    cwd: None,
                    command_actions: None,
                    additional_permissions: None,
                    proposed_execpolicy_amendment: None,
                    proposed_network_policy_amendments: None,
                    available_decisions: None,
                },
            }),
            None
        );

        assert_eq!(
            pending.resolve_notification(
                &thread_id.replace('-', ""),
                &AppServerRequestId::Integer(41)
            ),
            Some(ResolvedAppServerRequest {
                thread_id: thread_id.clone(),
                request_id: AppServerRequestId::Integer(41),
                prompt: Prompt::Command
            })
        );
        assert_eq!(
            pending.resolve_notification(&thread_id, &AppServerRequestId::Integer(41)),
            None
        );
    }

    #[test]
    fn resolve_notification_returns_resolved_mcp_request() {
        let mut pending = PendingAppServerRequests::default();
        assert_eq!(
            pending.note_server_request(&ServerRequest::McpServerElicitationRequest {
                request_id: AppServerRequestId::Integer(12),
                params: McpServerElicitationRequestParams {
                    environment_id: None,
                    thread_id: "thread-1".to_string(),
                    turn_id: Some("turn-1".to_string()),
                    server_name: "example".to_string(),
                    request: McpServerElicitationRequest::Form {
                        meta: None,
                        message: "Need input".to_string(),
                        requested_schema: McpElicitationSchema {
                            schema_uri: None,
                            type_: McpElicitationObjectType::Object,
                            properties: BTreeMap::new(),
                            required: None,
                        },
                    },
                },
            }),
            None
        );

        assert_eq!(
            pending.resolve_notification("thread-1", &AppServerRequestId::Integer(12)),
            Some(ResolvedAppServerRequest {
                thread_id: "thread-1".into(),
                request_id: AppServerRequestId::Integer(12),
                prompt: Prompt::Mcp("example".into()),
            })
        );
    }

    #[test]
    fn resolve_notification_returns_resolved_user_input_request_id() {
        let mut pending = PendingAppServerRequests::default();
        pending.note_server_request(&ServerRequest::ToolRequestUserInput {
            request_id: AppServerRequestId::Integer(8),
            params: ToolRequestUserInputParams {
                thread_id: "thread-1".to_string(),
                turn_id: "turn-1".to_string(),
                item_id: "tool-1".to_string(),
                questions: Vec::new(),
                is_blocking: true,
                auto_resolution_ms: None,
            },
        });

        assert_eq!(
            pending.resolve_notification("thread-1", &AppServerRequestId::Integer(8)),
            Some(ResolvedAppServerRequest {
                thread_id: "thread-1".into(),
                request_id: AppServerRequestId::Integer(8),
                prompt: Prompt::Question(())
            })
        );
    }
}

#[cfg(test)]
#[path = "retained_reply_tests.rs"]
mod retained_reply_tests;
