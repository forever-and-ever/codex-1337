//! Read or change a root goal's quotabox.

use std::sync::Arc;

use codex_protocol::ThreadId;
use codex_protocol::goal_boxes::Quotabox;

use super::GoalService;
use super::GoalServiceError;
use crate::boxes::GoalBoxHost;
use crate::boxes::GoalBoxHostSlot;
use crate::boxes::GoalBoxesReport;
use crate::boxes::QuotaError;
use crate::boxes::gauge;
use crate::runtime::GoalRuntimeHandle;

impl GoalService {
    /// Installs the server's goal box host; only the first installation takes.
    pub fn install_goal_box_host(&self, host: Arc<dyn GoalBoxHost>) {
        self.box_host.install(host);
    }

    pub(crate) fn box_host_slot(&self) -> GoalBoxHostSlot {
        self.box_host.clone()
    }

    /// The quota limit and current reading for a root thread's unfinished goal.
    pub async fn read_goal_boxes(
        &self,
        state_db: &codex_state::StateRuntime,
        thread_id: ThreadId,
    ) -> Result<GoalBoxesReport, GoalServiceError> {
        let runtime = self.boxable_runtime(thread_id)?;
        let boxes = state_db
            .thread_goals()
            .goal_boxes(thread_id)
            .await
            .map_err(internal)?
            .ok_or_else(no_goal)?;
        Ok(GoalBoxesReport {
            boxes,
            gauge: runtime.read_quota().await.map(gauge),
        })
    }

    /// Sets the quotabox on a root thread's unfinished goal, or clears it. A quotabox must
    /// measure the quota its agent reads, and the quota must not already have reached it.
    pub async fn set_goal_quotabox(
        &self,
        state_db: &codex_state::StateRuntime,
        thread_id: ThreadId,
        quotabox: Option<Quotabox>,
    ) -> Result<GoalBoxesReport, GoalServiceError> {
        let runtime = self.boxable_runtime(thread_id)?;
        let reading = match quotabox {
            Some(quotabox) => {
                let reading = runtime.read_quota().await.ok_or_else(|| {
                    GoalServiceError::InvalidRequest(
                        "This server cannot read quota for a quotabox.".to_string(),
                    )
                })?;
                match reading {
                    Ok(reading) => match quotabox.reached_by(reading) {
                        Some(false) => {}
                        Some(true) => {
                            return Err(GoalServiceError::InvalidRequest(format!(
                                "Quota is already at {reading}, within a quotabox of {quotabox}."
                            )));
                        }
                        None => {
                            return Err(GoalServiceError::InvalidRequest(format!(
                                "This goal's agent has {reading}; give the quotabox the same unit."
                            )));
                        }
                    },
                    Err(QuotaError::Unsupported(message)) => {
                        return Err(GoalServiceError::InvalidRequest(message));
                    }
                    // The watch keeps reading; an unreadable quota does not block a quotabox.
                    Err(QuotaError::Unreadable(_)) => {}
                }
                Some(reading)
            }
            None => None,
        };
        let boxes = {
            let _goal_state_permit = runtime
                .goal_state_permit()
                .await
                .map_err(GoalServiceError::Internal)?;
            state_db
                .thread_goals()
                .set_goal_quotabox(thread_id, quotabox)
                .await
                .map_err(internal)?
                .ok_or_else(no_goal)?
        };
        runtime.arm_boxes();
        Ok(GoalBoxesReport {
            boxes,
            gauge: reading.map(gauge),
        })
    }

    fn boxable_runtime(
        &self,
        thread_id: ThreadId,
    ) -> Result<Arc<GoalRuntimeHandle>, GoalServiceError> {
        let runtime = self.runtime_for_thread(thread_id).ok_or_else(|| {
            GoalServiceError::InvalidRequest("Load the thread to check its quotabox.".to_string())
        })?;
        if !runtime.boxes_allowed() {
            return Err(GoalServiceError::InvalidRequest(
                "Only a root agent's goal can have a quotabox.".to_string(),
            ));
        }
        Ok(runtime)
    }
}

fn internal(err: impl std::fmt::Display) -> GoalServiceError {
    GoalServiceError::Internal(format!("failed to access goal quota limit: {err}"))
}

fn no_goal() -> GoalServiceError {
    GoalServiceError::InvalidRequest("There is no unfinished goal.".to_string())
}
