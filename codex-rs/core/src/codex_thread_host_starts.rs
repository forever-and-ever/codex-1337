//! Hold host admission across the session queue and into the turn itself.

use super::CodexThread;
use crate::session::Submission;
use crate::session::new_submission_id;
use crate::session::submission::SubmissionOp;
use codex_extension_api::SessionIsolation;
use codex_protocol::error::CodexErr;
use codex_protocol::error::Result as CodexResult;
use codex_protocol::protocol::Op;
use codex_protocol::protocol::W3cTraceContext;
use tokio::sync::oneshot;

impl CodexThread {
    pub(super) fn check_op_policy(&self, op: &Op) -> CodexResult<()> {
        if matches!(op, Op::Review { .. })
            && (self.session_isolation() == SessionIsolation::Explicit
                || self.tool_policy().dynamic_tools_only())
        {
            return Err(CodexErr::InvalidRequest(
                "This session policy does not support delegated reviews. Use turn/start.".into(),
            ));
        }
        Ok(())
    }

    /// Host requests can return before the session dispatches the operation. Transfer
    /// a turn permit with each start so an idle upgrade cannot race that interval.
    pub async fn submit_host_op_with_trace(
        &self,
        op: Op,
        trace: Option<W3cTraceContext>,
    ) -> CodexResult<String> {
        if !matches!(
            op,
            Op::Review { .. } | Op::RunUserShellCommand { .. } | Op::StartCompaction { .. }
        ) {
            return self.submit_with_trace(op, trace).await;
        }
        self.check_op_policy(&op)?;
        let admission = self
            .session
            .services
            .extensions
            .admit_turn_start()
            .ok_or_else(|| {
                CodexErr::InvalidRequest("The server is draining; retry after restart.".into())
            })?;
        let id = new_submission_id();
        self.io
            .submit_with_id(Box::new(Submission {
                id: id.clone(),
                op: SubmissionOp::Protocol {
                    op: Box::new(op),
                    admission: Some(admission),
                },
                turn_extension_init: None,
                trace,
                parent_turn_id: None,
                root_turn_id: None,
                residency_guard: None,
                message_delivery: None,
            }))
            .await?;
        Ok(id)
    }

    pub async fn start_compaction_with_trace(
        &self,
        trace: Option<W3cTraceContext>,
    ) -> CodexResult<()> {
        let (reply, response) = oneshot::channel();
        self.submit_host_op_with_trace(Op::StartCompaction { reply }, trace)
            .await?;
        response.await.unwrap_or(Err(CodexErr::InternalAgentDied))
    }
}
