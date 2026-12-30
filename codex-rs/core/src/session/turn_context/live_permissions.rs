//! A regular turn can span several immutable permission views.

use super::TurnContext;
use crate::config::ConstraintResult;
use crate::session::Session;
use crate::session::SessionConfiguration;
use crate::session::step_settings::ResolvedStepSettings;
use crate::state::RunningTask;
use crate::state::TaskKind;
use std::sync::Arc;

impl TurnContext {
    /// Task lifetime follows the settings slot, not the address of one view.
    /// A speculative model context owns a separate slot even with the same turn ID.
    pub(crate) fn same_admission(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.next_step_settings, &other.next_step_settings)
    }
}

impl Session {
    /// Called under `active_turn` then `state`, after thread validation and before
    /// the first durable or runtime effect. Nothing below validation can reject.
    pub(in crate::session) fn publish_live_permissions(
        &self,
        task: &mut RunningTask,
        updated: &SessionConfiguration,
    ) -> ConstraintResult<()> {
        if task.kind != TaskKind::Regular || task.cancellation_token.is_cancelled() {
            return Ok(());
        }

        let turn = &task.turn_context;
        let environments = &self.services.turn_environments;
        let current = turn.next_step_settings.load_full();
        let mut selected = current.selected().clone();
        selected.approval_policy = updated.step_settings.approval_policy.clone();
        selected.approvals_reviewer = updated.step_settings.approvals_reviewer;
        let settings = Arc::new(ResolvedStepSettings::new(
            Arc::new(selected),
            Arc::clone(&current.model_info),
            &self.features,
        ));
        settings.revalidate(&updated.step_settings_constraints(&environments.selections()))?;

        // Legacy tool and approval paths read the turn, not just the step.
        // Rebind those reads without mutating the view held by issued calls.
        let mut config = turn.config.as_ref().clone();
        let source = &updated.original_config_do_not_use;
        config.permissions.approval_policy = settings.constrained_approval_policy().clone();
        config
            .permissions
            .network
            .clone_from(&source.permissions.network);
        config.approvals_reviewer = settings.approvals_reviewer();
        config.requested_approvals_reviewer = source.requested_approvals_reviewer;
        updated.apply_permission_profile_to_permissions(&mut config.permissions);
        config.web_search_mode.clone_from(&source.web_search_mode);
        Self::apply_effective_web_search_mode(updated, &mut config);

        let mut next =
            turn.derived_view(config, Arc::clone(&settings), turn.available_models.clone());
        next.next_step_settings = Arc::clone(&turn.next_step_settings);
        environments.set_active_thread_defaults(updated.inferred_environment_config());
        next.initial_environments = environments.snapshot_now();
        next.next_step_settings.store(settings);
        task.turn_context = Arc::new(next);
        Ok(())
    }
}
