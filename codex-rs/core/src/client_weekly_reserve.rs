use super::ModelClient;
use codex_login::CodexAuth;
use codex_login::auth::weekly_reserve::Admission;
use codex_login::auth::weekly_reserve::WeeklyReserve;
use codex_protocol::error::CodexErr;
use codex_protocol::error::Result;
use codex_protocol::protocol::RateLimitSnapshot;
use std::sync::Arc;

impl ModelClient {
    fn weekly_payer(&self, auth: Option<&CodexAuth>) -> Option<(Arc<dyn WeeklyReserve>, String)> {
        if !self.state.provider.info().requires_openai_auth {
            return None;
        }
        let manager = self.auth_manager()?;
        let reserve = manager.weekly_reserve()?;
        let auth = auth?;
        if !auth.uses_codex_backend() || auth.is_workspace_account() {
            return None;
        }
        let payer = auth
            .personal_account_id()
            .or_else(|| manager.selected_account_id())?;
        Some((reserve, payer))
    }

    pub(crate) fn weekly_subscription(&self) -> Option<(Arc<dyn WeeklyReserve>, String)> {
        self.weekly_payer(self.auth_manager()?.auth_cached().as_ref())
    }

    pub(crate) fn observe_weekly_usage(&self, snapshot: &RateLimitSnapshot) {
        if let Some((reserve, payer)) = self.weekly_subscription() {
            reserve.observe(&payer, snapshot);
        }
    }

    pub(super) async fn check_weekly_reserve(&self, auth: Option<&CodexAuth>) -> Result<()> {
        let Some((reserve, payer)) = self.weekly_payer(auth) else {
            return Ok(());
        };
        match reserve.admission(&payer).await {
            Admission::Open | Admission::Finish { .. } => Ok(()),
            Admission::Blocked { percent } => Err(CodexErr::InvalidRequest(format!(
                "Weekly ChatGPT reserve reached ({percent}%). Wait for a reset, switch accounts, or change /reserve."
            ))),
            Admission::Unavailable => Err(CodexErr::InvalidRequest(
                "Cannot verify the weekly ChatGPT reserve. Refresh /usage and retry, or use /reserve off.".into(),
            )),
        }
    }
}
