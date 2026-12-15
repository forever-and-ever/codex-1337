//! A live prompt has one host callback. Replies follow the thread submission
//! queue so Stop and answers are admitted in order. Model call IDs and turn IDs
//! describe the request but cannot identify a particular wait.

pub(super) mod approval;
mod pending;
mod slots;

use super::PendingUserInput;
use super::Session;
use super::Submission;
use super::SubmissionOp;
use super::TurnContext;
use super::TurnEnvironment;
use crate::CodexThread;
use codex_protocol::error::CodexErr;
use codex_protocol::error::Result as CodexResult;
use codex_protocol::protocol::Event;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::ReviewDecision;
use codex_protocol::protocol::WarningEvent;
use codex_protocol::request_permissions::RequestPermissionProfile;
use codex_protocol::request_permissions::RequestPermissionsEvent;
use codex_protocol::request_permissions::RequestPermissionsResponse;
use codex_protocol::request_user_input::RequestUserInputEvent;
use codex_protocol::request_user_input::RequestUserInputResponse;
use pending::Pending;
use std::sync::Arc;
use std::sync::Weak;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;
use tokio_util::sync::DropGuard;
use uuid::Uuid;

pub(super) struct PendingRequestPermissions {
    pub(super) cancellation: CancellationToken,
    pub(super) tx_response: oneshot::Sender<RequestPermissionsResponse>,
    pub(super) requested_permissions: RequestPermissionProfile,
    pub(super) environment: TurnEnvironment,
    /// Background cells can request permissions after a different turn becomes active.
    pub(super) turn_context: Arc<TurnContext>,
}

#[derive(Clone, Default)]
pub(crate) struct Prompts {
    pub(super) commands: Arc<Pending<approval::Command>>,
    pub(super) patches: Arc<Pending<approval::Patch>>,
    pub(super) permissions: Arc<Pending<PendingRequestPermissions>>,
    pub(super) questions: Arc<Pending<PendingUserInput>>,
}

impl Prompts {
    pub(super) fn take_permissions(&self, id: Uuid) -> Option<PendingRequestPermissions> {
        // The tool may not have polled its cancellation branch yet.
        self.permissions
            .take(id)
            .filter(|request| !request.cancellation.is_cancelled())
    }

    pub(crate) fn clear(&self) {
        self.commands.clear();
        self.patches.clear();
        self.questions.clear();
        self.permissions.clear();
    }
}

impl CodexThread {
    /// Bind once, while the original permission request is still pending.
    pub async fn permissions_reply(
        self: &Arc<Self>,
        request: &RequestPermissionsEvent,
    ) -> Option<ReplyTo<RequestPermissionsResponse>> {
        let id = request.reply_id?;
        let active = self.session.active_turn.lock().await;
        let closed = active.as_ref()?.prompts.permissions.bind(id)?;
        Some(ReplyTo::new(self, id, closed, Answer::Permissions))
    }

    /// Bind once, while the original question is still pending.
    pub async fn question_reply(
        self: &Arc<Self>,
        request: &RequestUserInputEvent,
    ) -> Option<ReplyTo<RequestUserInputResponse>> {
        let id = request.reply_id?;
        let active = self.session.active_turn.lock().await;
        let closed = active.as_ref()?.prompts.questions.bind(id)?;
        Some(ReplyTo::new(self, id, closed, Answer::Question))
    }
}

/// One reply to a live prompt. Dropping an unused handle releases the waiting
/// tool. Keeping a handle does not keep the thread alive.
pub struct ReplyTo<T> {
    prompt: BoundPrompt,
    closed: CancellationToken,
    answer: Box<dyn FnOnce(T) -> Answer + Send + Sync>,
}

/// Only the registration addresses the waiter. A call label and turn, if
/// present, travel with the answer for diagnostics, never for dispatch.
struct BoundPrompt {
    thread: Weak<CodexThread>,
    id: Uuid,
    abandon: DropGuard,
}

impl<T> ReplyTo<T> {
    fn new(
        thread: &Arc<CodexThread>,
        id: Uuid,
        closed: CancellationToken,
        answer: impl FnOnce(T) -> Answer + Send + Sync + 'static,
    ) -> Self {
        Self {
            prompt: BoundPrompt {
                thread: Arc::downgrade(thread),
                id,
                abandon: closed.clone().drop_guard(),
            },
            closed,
            answer: Box::new(answer),
        }
    }

    /// Resolves when the request is no longer pending, including withdrawal.
    pub fn closed(&self) -> impl Future<Output = ()> + Send + 'static + use<T> {
        self.closed.clone().cancelled_owned()
    }

    /// Queue an answer. Core checks that the request is still live at dispatch.
    pub async fn send(self, response: T) -> CodexResult<()> {
        self.prompt.enqueue((self.answer)(response)).await
    }
}

impl BoundPrompt {
    async fn enqueue(self, answer: Answer) -> CodexResult<()> {
        let thread = self.thread.upgrade().ok_or(CodexErr::InternalAgentDied)?;
        thread
            .io
            .submit_with_id(Box::new(Submission {
                id: super::new_submission_id(),
                op: SubmissionOp::Answer(Box::new(QueuedAnswer {
                    id: self.id,
                    answer,
                    _abandon: self.abandon,
                })),
                turn_extension_init: None,
                trace: None,
                parent_turn_id: None,
                root_turn_id: None,
                residency_guard: None,
                message_delivery: None,
            }))
            .await
    }
}

impl ReplyTo<RequestPermissionsResponse> {
    /// Reject paths that could not be localized. Only a live request may
    /// report the error for its original turn and interrupt the turn serving it.
    pub async fn invalid_paths(self, message: String) -> CodexResult<()> {
        self.prompt.enqueue(Answer::InvalidPaths(message)).await
    }
}

enum Answer {
    Command {
        label: String,
        turn_id: String,
        decision: Option<ReviewDecision>,
    },
    Patch {
        label: String,
        decision: ReviewDecision,
    },
    Permissions(RequestPermissionsResponse),
    InvalidPaths(String),
    Question(RequestUserInputResponse),
}

pub(crate) struct QueuedAnswer {
    id: Uuid,
    answer: Answer,
    // A discarded submission must release the tool just like a lost callback.
    _abandon: DropGuard,
}

impl std::fmt::Debug for QueuedAnswer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.answer {
            Answer::Command {
                label,
                turn_id,
                decision: Some(decision),
            } => write!(
                f,
                "ExecApproval {{ id: {label:?}, turn_id: {:?}, decision: {} }}",
                Some(turn_id),
                decision.to_opaque_string()
            ),
            Answer::Patch { label, decision } => write!(
                f,
                "PatchApproval {{ id: {label:?}, decision: {} }}",
                decision.to_opaque_string()
            ),
            Answer::Question(_)
            | Answer::Permissions(_)
            | Answer::InvalidPaths(_)
            | Answer::Command { decision: None, .. } => f.write_str("Answer"),
        }
    }
}

impl QueuedAnswer {
    pub(super) fn kind(&self) -> &'static str {
        match self.answer {
            Answer::Command { .. } => "exec_approval",
            Answer::Patch { .. } => "patch_approval",
            Answer::Permissions(..) | Answer::InvalidPaths(..) => "request_permissions_response",
            Answer::Question(..) => "user_input_answer",
        }
    }

    pub(super) fn command_decline(&self) -> Option<(approval::Target<'_>, &ReviewDecision)> {
        match &self.answer {
            Answer::Command {
                decision: Some(decision @ ReviewDecision::Denied { .. }),
                ..
            } => Some((approval::Target::Bound(self.id), decision)),
            _ => None,
        }
    }

    pub(super) async fn dispatch(
        self,
        session: &Arc<Session>,
        submissions: Option<super::handlers::SubmissionQueue<'_>>,
    ) {
        let id = self.id;
        match self.answer {
            Answer::Command {
                decision: Some(decision),
                ..
            } => {
                session
                    .resolve_command_reply(approval::Target::Bound(id), decision, submissions)
                    .await;
            }
            Answer::Command { decision: None, .. } => session.fail_exec_approval(id).await,
            Answer::Patch { decision, .. } => {
                session
                    .resolve_patch_approval(approval::Target::Bound(id), decision)
                    .await
            }
            Answer::Permissions(response) => session.answer_permissions(id, response).await,
            Answer::InvalidPaths(message) => session.reject_permission_paths(id, message).await,
            Answer::Question(response) => session.answer_question(id, response).await,
        }
    }
}

impl Session {
    pub(super) async fn reject_permission_paths(self: &Arc<Self>, id: Uuid, message: String) {
        let (interrupt, request) = {
            let active = self.active_turn.lock().await;
            let Some(serving) = active.as_ref() else {
                return;
            };
            let Some(request) = serving.prompts.take_permissions(id) else {
                return;
            };
            // Clients treat errors as terminal. A finishing turn can still succeed.
            let interrupt = serving.task.is_some();
            let msg = if interrupt {
                EventMsg::PermissionReplyError { message }
            } else {
                EventMsg::Warning(WarningEvent { message })
            };
            // Order the requesting turn's diagnostic before any interrupt.
            let _ = self.tx_event.try_send(Event {
                id: request.turn_context.sub_id.clone(),
                msg,
            });
            if !interrupt {
                return;
            }
            (self.interrupt_task(active), request)
        };
        interrupt.await;
        // Let the task observe cancellation before dropping its reply sender.
        drop(request);
    }
}
