//! This route admits only an operator publication, not a Codex home.
//! History and disclosure see ordinary user instructions, not a hidden prompt.
use crate::agents_md_manager::SessionInstructions;
use crate::config::Config;
use codex_config::land_access::instructions;
use codex_extension_api::Instructions;
use codex_extension_api::LoadInstructionsFuture;
use codex_extension_api::LoadedUserInstructions;
use codex_extension_api::UserInstructionsProvider;
use codex_history::InitialHistory;
use codex_protocol::models::BaseInstructions;
use codex_protocol::models::BaseInstructionsProvenance;
use codex_skills_extension::HostSkillProvider;
use codex_utils_absolute_path::AbsolutePathBuf;
use std::io;
use std::num::NonZeroUsize;
use std::path::Path;
use std::sync::Arc;

struct Published {
    root: &'static Path,
    skill_budget: Option<NonZeroUsize>,
}

/// A saved base prompt is history, not a grant to inject it on resume.
pub(crate) fn historical_base(history: &InitialHistory) -> Option<BaseInstructions> {
    if instructions::root().is_some() {
        None
    } else {
        history.get_base_instructions()
    }
}

/// Consumed at ordinary chat startup. Internal sessions keep their
/// own base prompt and frozen instruction snapshot.
pub(crate) struct Audience(&'static Path);

impl Audience {
    pub(crate) fn current() -> Option<Self> {
        instructions::root().map(Self)
    }

    pub(crate) fn configure(&self, config: &mut Config, inputs: &mut SessionInstructions) {
        let root = self.0;
        inputs.user = None;
        inputs.user_provider = Some(Arc::new(Published {
            root,
            skill_budget: config.skill_max_context_tokens,
        }));
        let file = root.join("model-instructions.md");
        config.base_instructions = match std::fs::read_to_string(file) {
            Ok(text) => Some(text).filter(|s| !s.trim().is_empty()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(_) => {
                config
                    .startup_warnings
                    .push("Could not read /instructions/model-instructions.md".into());
                None
            }
        };
        config.base_instructions_provenance = config
            .base_instructions
            .as_ref()
            .map(|_| BaseInstructionsProvenance::Custom);
    }
}

#[cfg(unix)]
fn revision(meta: &std::fs::Metadata) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (meta.dev(), meta.ino())
}

#[cfg(not(unix))]
fn revision(meta: &std::fs::Metadata) -> Option<std::time::SystemTime> {
    meta.modified().ok()
}

impl Published {
    async fn load(&self) -> io::Result<LoadedUserInstructions> {
        // The publisher switches complete directories. Never splice files
        // from two revisions when it switches during a read.
        let first = tokio::fs::File::open(self.root).await?;
        let mut parts = Vec::new();
        for name in ["AGENTS.md", "environment.md"] {
            let text = tokio::fs::read_to_string(self.root.join(name)).await?;
            if !text.trim().is_empty() {
                parts.push(text.trim().to_owned());
            }
        }
        if let Some(catalog) = HostSkillProvider::desktop_catalog(self.skill_budget).await {
            parts.push(catalog);
        }
        if revision(&first.metadata().await?) != revision(&tokio::fs::metadata(self.root).await?) {
            return Err(io::Error::other("Instructions changed during read"));
        }
        Ok(LoadedUserInstructions {
            instructions: Some(Instructions {
                text: parts.join("\n\n"),
                source: Some(AbsolutePathBuf::from_absolute_path_checked(
                    "/instructions/AGENTS.md",
                )?),
            }),
            warnings: vec![],
        })
    }
}

impl UserInstructionsProvider for Published {
    fn load_user_instructions(&self) -> LoadInstructionsFuture<'_> {
        Box::pin(async {
            if let Ok(value) = self.load().await {
                return value;
            }
            self.load()
                .await
                .unwrap_or_else(|_| LoadedUserInstructions {
                    instructions: None,
                    warnings: vec![
                        "Could not load /instructions. Check desktop publication.".into(),
                    ],
                })
        })
    }
}
