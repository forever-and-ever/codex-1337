//! Bind the bundled imagegen skill's automatic listing to the step's actual tool exposure.

use crate::catalog::SkillCatalog;
use crate::catalog::SkillSourceKind;
use codex_protocol::protocol::SkillScope;

/// Step marker: the finalized router has no native image-generation tool.
pub struct NoNativeImagegen;

impl NoNativeImagegen {
    pub(crate) fn filter_roster(
        store: &codex_extension_api::ExtensionData,
        catalog: &mut SkillCatalog,
    ) {
        if store.get::<Self>().is_some() {
            for entry in &mut catalog.entries {
                if entry.authority.kind == SkillSourceKind::Host
                    && entry.prompt_scope() == Some(SkillScope::System)
                    && entry.name == "imagegen"
                {
                    entry.prompt_visible = false;
                }
            }
        }
    }
}
