use codex_models_manager::manager::ModelsManager;
use codex_protocol::error::CodexErr;
use codex_protocol::error::Result;
use codex_protocol::openai_models::CatalogModel;
use codex_protocol::openai_models::ModelAccessPrograms;
use codex_protocol::openai_models::ModelOrigin;
use codex_protocol::turn_input::CyberAccessProgram;

use super::TurnContext;

impl TurnContext {
    pub(in crate::session) async fn validate_model_access_program(
        &self,
        model: &CatalogModel,
        models: &dyn ModelsManager,
    ) -> Result<()> {
        if model.origin != ModelOrigin::Provider
            || matches!(
                self.cyber_access_program,
                Some(CyberAccessProgram::DaybreakBlue | CyberAccessProgram::DaybreakRed)
            )
            || !model
                .available_access_programs
                .as_ref()
                .is_some_and(requires_daybreak)
        {
            return Ok(());
        }
        // Prompt metadata can inherit a prefix match with a rewritten slug. Only
        // an exact entry in the same provider's in-memory catalog can veto it.
        if models
            .get_remote_models()
            .await
            .iter()
            .find(|entry| entry.slug == model.slug)
            .and_then(|entry| entry.available_access_programs.as_ref())
            .is_some_and(requires_daybreak)
        {
            return Err(CodexErr::InvalidRequest(format!(
                "Model '{}' requires explicit Daybreak opt-in.",
                model.slug
            )));
        }
        Ok(())
    }
}

fn requires_daybreak(programs: &ModelAccessPrograms) -> bool {
    programs.standard().is_none() && programs.daybreak().is_some()
}
