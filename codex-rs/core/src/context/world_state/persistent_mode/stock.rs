//! Stock Persistent mode follows the objective without a catalog-imposed deadline.

use super::PersistentModeState;
use crate::session::step_context::StepContext;
use crate::session::turn_context::TurnContext;
use crate::tools::handlers::request_user_input_spec::SEND_MESSAGE_TO_USER_ASYNC_TOOL_NAME;
use codex_prompts::ResolvedModelMessages;
use codex_protocol::openai_models::CatalogModel;
use codex_protocol::openai_models::ModelOrigin;
use codex_protocol::openai_models::PersistentTurnBudget;
use codex_tools::ToolName;

impl TurnContext {
    fn stock_persistent_mode(&self, model: &CatalogModel) -> bool {
        match model.origin {
            ModelOrigin::Bundled | ModelOrigin::Synthetic => true,
            ModelOrigin::Provider => self.provider.info().uses_stock_openai_catalog(),
            ModelOrigin::ExplicitConfig => false,
        }
    }

    pub(crate) fn custom_persistent_budget<'a>(
        &self,
        model: &'a CatalogModel,
    ) -> Option<&'a PersistentTurnBudget> {
        if self.root_capabilities_restricted
            || self.session_source.is_non_root_agent()
            || self.stock_persistent_mode(model)
        {
            return None;
        }
        ResolvedModelMessages::from_model(model).persistent_turn_budget()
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
        if !step.turn.stock_persistent_mode(&step.settings.model_info)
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
