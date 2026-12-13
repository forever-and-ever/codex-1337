//! Stock catalogs set the time budget, not the objective or the stopping rule.

use super::PersistentModeState;
use super::PersistentTurnBudgetState;
use crate::session::step_context::StepContext;
use crate::tools::handlers::request_user_input_spec::SEND_MESSAGE_TO_USER_ASYNC_TOOL_NAME;
use codex_prompts::ResolvedModelMessages;
use codex_protocol::openai_models::ModelOrigin;
use codex_protocol::openai_models::PersistentTurnBudget;
use codex_tools::ToolName;

fn stock(step: &StepContext) -> bool {
    match step.settings.model_info.origin {
        ModelOrigin::Bundled | ModelOrigin::Synthetic => true,
        ModelOrigin::Provider => step.turn.provider.info().uses_stock_openai_catalog(),
        ModelOrigin::ExplicitConfig => false,
    }
}

impl PersistentModeState {
    pub(crate) fn for_step(step: &StepContext) -> Self {
        let config = &step.turn.config;
        if !config
            .features
            .persistent_execution_enabled(step.settings.effective_reasoning_effort().as_ref())
        {
            return Self {
                instructions: String::new(),
            };
        }
        if !stock(step)
            && let Some(template) = step
                .settings
                .model_info
                .model_messages
                .as_ref()
                .and_then(|messages| messages.persistent_instructions.as_deref())
        {
            return Self::new(
                true,
                template,
                config.experimental_request_user_input_enabled,
            );
        }

        let mut instructions = ResolvedModelMessages::bundled()
            .persistent_instructions()
            .trim()
            .to_owned();
        if step
            .tool_router
            .exposes_tool(&ToolName::plain(SEND_MESSAGE_TO_USER_ASYNC_TOOL_NAME))
        {
            instructions.push_str(
                " Use `functions.send_message_to_user_async` to communicate with the user while work remains.",
            );
        }
        Self { instructions }
    }
}

impl PersistentTurnBudgetState {
    pub(crate) fn for_step(
        step: &StepContext,
        budget: &PersistentTurnBudget,
        deadline: &str,
    ) -> Self {
        if !stock(step) {
            return Self::new(&step.turn.sub_id, budget, deadline);
        }
        let mut deadline_message = format!("The task deadline is {deadline}.");
        if step
            .tool_router
            .exposes_tool(&ToolName::namespaced("clock", "curr_time"))
        {
            deadline_message.push_str("\nYou can check the current time with `clock.curr_time`.");
        }
        Self::Active {
            turn_id: step.turn.sub_id.clone(),
            instructions: String::new(),
            deadline_message,
        }
    }
}
