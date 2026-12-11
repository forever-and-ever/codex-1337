use super::IdleCloseEligibility;
use super::NewThread;
use super::StartThreadOptions;
use super::ThreadManager;
use super::ThreadSpawnRequest;
use crate::CodexThread;
use crate::agent::control::AgentControlInit;
use crate::config::Config;
use crate::runtime_holds::IdleSeal;
use crate::session::IdleMailboxPolicy;
use codex_history::InitialHistory;
use codex_login::AuthManager;
use codex_protocol::error::CodexErr;
use codex_protocol::error::Result as CodexResult;
use codex_protocol::mcp::ClientMcpExtensions;
use codex_protocol::protocol::W3cTraceContext;
use futures::FutureExt;
use std::collections::HashSet;
use std::sync::Arc;
use tokio::sync::OwnedRwLockWriteGuard;

#[must_use = "dropping the reservation reopens admission unless shutdown has begun"]
pub struct RewindReservation {
    thread: Arc<CodexThread>,
    revision: u64,
    _residency: OwnedRwLockWriteGuard<()>,
}

impl Drop for RewindReservation {
    fn drop(&mut self) {
        if self.thread.runtime_holds().release_rewind(self.revision) {
            self.thread.session.wake_after_rewind_refusal();
        }
    }
}

impl ThreadManager {
    /// Pin only idle live generations, without changing durable family membership.
    pub async fn reserve_idle_family_for_rewind(
        &self,
        thread: &Arc<CodexThread>,
    ) -> CodexResult<Option<Vec<RewindReservation>>> {
        let Some(eligibility) = thread.rewind_eligibility() else {
            return Ok(None);
        };
        let id = thread.session.thread_id();
        let Some((_inspection, descendants)) = thread
            .session
            .services
            .local_agent_runtime
            .try_inspect_rewind_family(id)
            .await?
        else {
            return Ok(None);
        };
        if let Some(db) = thread.state_db() {
            let descendants = descendants.iter().copied().collect::<HashSet<_>>();
            if db
                .thread_queue()
                .pending_agent_mail_recipients()
                .await
                .map_err(|error| {
                    CodexErr::Fatal(format!("failed to inspect pending mail for {id}: {error}"))
                })?
                .into_iter()
                .any(|(root, recipient)| {
                    root == id || recipient == id || descendants.contains(&recipient)
                })
            {
                return Ok(None);
            }
        }
        let mut reservations = Vec::new();
        for descendant in descendants {
            let Ok(child) = self.get_thread(descendant).await else {
                continue;
            };
            if child.wait_until_terminated().now_or_never().is_some() {
                continue;
            }
            let Some(reservation) = child
                .rewind_eligibility()
                .and_then(|eligibility| self.reserve_idle_for_rewind(&child, &eligibility))
            else {
                return Ok(None);
            };
            reservations.push(reservation);
        }
        let Some(root) = self.reserve_idle_for_rewind(thread, &eligibility) else {
            return Ok(None);
        };
        reservations.push(root);
        Ok(Some(reservations))
    }

    /// Reserve this exact idle runtime. Queued mail cannot publish while its
    /// residency read is excluded, and runtime acquisitions see the reservation.
    fn reserve_idle_for_rewind(
        &self,
        thread: &Arc<CodexThread>,
        eligibility: &IdleCloseEligibility,
    ) -> Option<RewindReservation> {
        let residency = Arc::clone(&thread.residency_gate).try_write_owned().ok()?;
        matches!(
            self.state
                .seal_idle_thread(thread, eligibility, &IdleMailboxPolicy::Rewind),
            IdleSeal::Sealed
        )
        .then(|| RewindReservation {
            thread: Arc::clone(thread),
            revision: eligibility.revision,
            _residency: residency,
        })
    }
}

impl ThreadManager {
    /// Replace a settled root's history runtime without splitting its retained agent family.
    pub async fn resume_rewound_thread(
        &self,
        former: &CodexThread,
        config: Config,
        initial_history: InitialHistory,
        auth_manager: Arc<AuthManager>,
        parent_trace: Option<W3cTraceContext>,
        client_mcp_extensions: ClientMcpExtensions,
    ) -> CodexResult<NewThread> {
        let session = &former.session;
        if !matches!(&initial_history, InitialHistory::Resumed(history) if history.conversation_id == session.thread_id())
            || former.session_source().is_non_root_agent()
            || former.wait_until_terminated().now_or_never().is_none()
            || !session.services.local_agent_runtime.belongs_to(&self.state)
        {
            return Err(CodexErr::InvalidRequest(
                "rewind resume requires this manager's settled root and its own stored history"
                    .into(),
            ));
        }
        Box::pin(self.resume_thread_with_history_using(
            config,
            initial_history,
            auth_manager,
            parent_trace,
            client_mcp_extensions,
            AgentControlInit::Provided {
                control: Arc::clone(&session.services.agent_control),
                runtime: session.services.local_agent_runtime.clone(),
            },
        ))
        .await
    }

    pub(super) async fn resume_thread_with_history_using(
        &self,
        config: Config,
        initial_history: InitialHistory,
        auth_manager: Arc<AuthManager>,
        parent_trace: Option<W3cTraceContext>,
        client_mcp_extensions: ClientMcpExtensions,
        agent_control: AgentControlInit,
    ) -> CodexResult<NewThread> {
        let (session_source, thread_source) = initial_history
            .get_resumed_session_sources()
            .unwrap_or_else(|| (self.state.session_source.clone(), None));
        let options = StartThreadOptions {
            initial_history,
            session_source: Some(session_source),
            thread_source,
            parent_trace,
            client_mcp_extensions,
            ..StartThreadOptions::new(config)
        };
        self.state
            .spawn_thread(ThreadSpawnRequest::new(
                options,
                auth_manager,
                agent_control,
            ))
            .await
    }
}
