//! Interactive desktop sessions have no executor, plugins or MCP registry.
//! Use the existing skill parser and budget with exactly one installed root.
use super::HostSkillProvider;
use super::catalog_from_outcome;
use crate::loader::HostSkillRoot;
use crate::loader::MAX_CONCURRENT_ROOT_SCANS;
use crate::loader::load_and_merge_host_skill_roots;
use crate::render::SkillCatalogRenderPolicy;
use crate::render::render_available_skills;
use crate::render::skill_metadata_budget;
use codex_config::land_access::instructions;
use codex_exec_server::FileSystemEnvironmentAccessor;
use codex_exec_server::LOCAL_FS;
use codex_extension_api::ContextualUserFragment;
use codex_protocol::models::ContentItem;
use codex_protocol::protocol::Product;
use codex_protocol::protocol::SkillScope;
use codex_utils_absolute_path::AbsolutePathBuf;
use std::num::NonZeroUsize;
use tokio::sync::Semaphore;

impl HostSkillProvider {
    pub async fn desktop_catalog(max_tokens: Option<NonZeroUsize>) -> Option<String> {
        let path =
            AbsolutePathBuf::from_absolute_path_checked(instructions::desktop()?.join("skills"))
                .ok()?;
        let fs = FileSystemEnvironmentAccessor::unrestricted(&LOCAL_FS);
        let snapshot = load_and_merge_host_skill_roots(
            vec![HostSkillRoot::host(path, SkillScope::User, &fs)],
            &Semaphore::new(MAX_CONCURRENT_ROOT_SCANS),
            Some(Product::Codex),
            None,
        )
        .await;
        let catalog = catalog_from_outcome(&snapshot);
        let rendered = render_available_skills(
            &catalog,
            SkillCatalogRenderPolicy::CORE_COMPATIBLE.with_host_path_compression(true),
            skill_metadata_budget(None, max_tokens),
            false,
            None,
        )?;
        match rendered.into_fragment(false)?.body() {
            ContentItem::InputText { text } => Some(text),
            _ => None,
        }
    }
}

/// Metadata keeps canonical paths for reads and tool gates. Only the
/// printed locator belongs to the command's filesystem namespace.
pub(super) fn locator(path: String) -> String {
    let Some(root) = instructions::root() else {
        return path;
    };
    let physical = if instructions::managed() {
        "/etc/codex-grants/instructions"
    } else if let Some(root) = root.to_str() {
        root
    } else {
        return path;
    };
    if let Some(relative) = path
        .strip_prefix(physical)
        .and_then(|p| p.strip_prefix('/'))
    {
        format!("{}/{relative}", instructions::LOGICAL)
    } else {
        path
    }
}
