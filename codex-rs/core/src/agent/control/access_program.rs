//! Project the sender's access program onto the provider that will run the task.

use super::LocalAgentControl;
use crate::TurnStartOptions;
use crate::agent::types::SpawnProgramSource;
use crate::config::Config;
use crate::cyber_access_program::for_provider;
use codex_protocol::ThreadId;
use codex_protocol::error::CodexErr;
use codex_protocol::error::Result;
use codex_protocol::turn_input::CyberAccessProgram;

impl SpawnProgramSource {
    pub(crate) fn for_recipient(
        self,
        config: &Config,
        program: Option<CyberAccessProgram>,
    ) -> Result<Option<CyberAccessProgram>> {
        // The sender's ordinary OpenAI turn can carry Standard even without an
        // opt-in. Daybreak and explicit choices for this recipient cannot fall back.
        let supported = for_provider(config, program);
        if supported == program
            || (self == Self::ParentTurn && program == Some(CyberAccessProgram::Standard))
        {
            return Ok(supported);
        }
        Err(CodexErr::InvalidRequest(format!(
            "Provider `{}` does not support explicit access programs. Choose an agent model on a provider that supports the requested program.",
            config.model_provider_id
        )))
    }
}

impl LocalAgentControl {
    pub(super) async fn resolve_followup_program(
        &self,
        recipient: ThreadId,
        source: SpawnProgramSource,
        options: &mut TurnStartOptions,
    ) -> Result<()> {
        if source == SpawnProgramSource::ParentTurn && options.cyber_access_program.is_some() {
            // The resume configuration belongs to the sender, even on a cold reload.
            let thread = self.runtime.upgrade()?.get_thread(recipient).await?;
            options.cyber_access_program = source
                .for_recipient(thread.config().await.as_ref(), options.cyber_access_program)?;
        }
        Ok(())
    }
}
