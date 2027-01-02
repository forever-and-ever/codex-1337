//! An authenticated Host window has one private controller. Neither the
//! controller's cwd nor the files it uses to start are prompt inputs.
use crate::config::Config;
use codex_user_input::ResolvedUserInput;

pub(crate) mod publication;

pub(crate) fn active() -> bool {
    codex_install_context::host_session::active() || codex_host_access::governed()
}

/// The operator selected the bytes. A local file name is neither an
/// instruction nor part of the attachment sent to a provider.
pub(crate) fn client_attachment(mut input: ResolvedUserInput) -> ResolvedUserInput {
    if active() {
        match &mut input {
            ResolvedUserInput::LocalImage { path, bytes, .. } => {
                *path = "attachment".into();
                if bytes.is_err() {
                    *bytes = Err("Could not read the selected image.".into());
                }
            }
            ResolvedUserInput::LocalAudio { path, audio_url } => {
                *path = "attachment".into();
                if audio_url.is_err() {
                    *audio_url = Err("Could not read the selected audio.".into());
                }
            }
            _ => {}
        }
    }
    input
}

pub(crate) fn configured(mut config: Config) -> Config {
    if active() {
        config.include_environment_context = false;
        config.include_environment_context_time = false;
        config.include_permissions_instructions = false;
        config.include_apps_instructions = false;
        config.include_skill_instructions = false;
        config.base_instructions = None;
        config.base_instructions_provenance = None;
        config.developer_instructions = match codex_host_access::batch() {
            Some(codex_host_access::Batch::Text | codex_host_access::Batch::Search) => None,
            Some(codex_host_access::Batch::Files(_)) => Some(
                "Use list_access for the fixed /files/<alias> grants. /work is disposable. Commands run offline.".into(),
            ),
            None => Some(
                "/work is private family scratch. Desktop grants mirror absolute paths under /files. \
                 Use list_access for current paths. Request exact desktop paths together; ask in chat if unknown. \
                 host_exec has no desktop, network or service manager.".into(),
            ),
        };
        config.compact_prompt = None;
        config.project_doc_max_bytes = 0;
        config.notify = None;
        config.multi_agent_v2.subagent_developer_instructions = None;
        config.plugins = codex_config::types::PluginsConfigToml::default();
    }
    config
}
