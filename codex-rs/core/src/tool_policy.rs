use crate::CodexThread;
use crate::agents_md_manager::SessionInstructions;
use crate::config::Config;
use crate::mcp::McpRuntimeProjection;
use crate::tools::ToolRouter;
use crate::tools::handlers::extension_tools::ExtensionToolAdapter;
use crate::tools::registry::ToolRegistry;
use codex_extension_api::ExtensionDataInit;
use codex_extension_api::SelectedPluginSnapshot;
use codex_extension_api::ToolPolicy;
use codex_mcp::ResolvedMcpCatalog;
use codex_plugin::PluginLoadOutcome;
use codex_protocol::error::CodexErr;
use codex_protocol::openai_models::ToolMode;
use codex_protocol::protocol::SessionSource;
use codex_protocol::tool_policy::ToolPolicyCeiling;
use codex_tools::ToolExecutor;
use codex_tools::ToolName;
use codex_tools::ToolSpec;
use std::collections::BTreeMap;
use std::sync::Arc;

impl CodexThread {
    pub fn tool_policy_ceiling(&self) -> Option<ToolPolicyCeiling> {
        self.session.tool_policy_ceiling
    }
}

fn excludes_all(policy: &ToolPolicy) -> bool {
    policy.allowed_tools.as_ref().is_some_and(Vec::is_empty)
}

// Embedded text can contain valid skill names. It never requests a local capability.
pub(crate) fn untrusted_input(source: &SessionSource, ceiling: Option<ToolPolicyCeiling>) -> bool {
    crate::guardian::is_basic_session_source(source)
        || ceiling == Some(ToolPolicyCeiling::WebSearchOnly)
}

// TELOS(startup-tool-ceiling): Capture a ceiling once; later configuration or discovery cannot broaden it.

pub(crate) fn capture(
    init: &mut ExtensionDataInit,
    source: &SessionSource,
    instructions: &mut SessionInstructions,
) -> (Arc<ToolPolicy>, Option<ToolPolicyCeiling>) {
    let inherited = init.get::<ToolPolicy>().unwrap_or_else(|| {
        // Older reviewer rollouts predate the explicit startup policy.
        if crate::guardian::is_basic_session_source(source) {
            Arc::new(codex_guardian_reviewer::reviewer_tool_policy())
        } else {
            Arc::default()
        }
    });
    let ceiling = init.get::<ToolPolicyCeiling>().as_deref().copied();
    let policy = match ceiling {
        Some(ToolPolicyCeiling::WebSearchOnly) => {
            // No account, project or refreshed thread instructions enter a review.
            *instructions = SessionInstructions {
                project_snapshot: Some(Arc::default()),
                ..SessionInstructions::default()
            };
            Arc::new(inherited.intersect(&ToolPolicy {
                allowed_tools: Some(vec![ToolName::namespaced("web", "run")]),
                ..ToolPolicy::default()
            }))
        }
        Some(ToolPolicyCeiling::NoTools) => Arc::new(ToolPolicy {
            allowed_tools: Some(Vec::new()),
            ..inherited.as_ref().clone()
        }),
        None => inherited,
    };
    // MCP receives this startup snapshot, never the mutable extension store.
    init.insert(policy.as_ref().clone());
    let effective = if excludes_all(&policy) {
        Some(ToolPolicyCeiling::NoTools)
    } else {
        ceiling
    };
    (policy, effective)
}

pub(crate) fn empty_router(policy: Arc<ToolPolicy>) -> Option<ToolRouter> {
    excludes_all(&policy).then(|| direct_router(ToolRegistry::with_tool_policy(policy), Vec::new()))
}

// Admit only the built-in search contributor, never MCP or a dynamic function of the same name.
pub(crate) fn hosted_router(
    ceiling: Option<ToolPolicyCeiling>,
    policy: &Arc<ToolPolicy>,
    live: impl FnOnce() -> bool,
    executors: impl Iterator<Item = Arc<dyn ToolExecutor>>,
) -> Result<Option<ToolRouter>, CodexErr> {
    if ceiling != Some(ToolPolicyCeiling::WebSearchOnly) {
        return Ok(None);
    }
    let name = ToolName::namespaced("web", "run");
    let unavailable = || {
        CodexErr::InvalidRequest(
            "Web-only review requires live native web search. Check the provider and tool policy."
                .into(),
        )
    };
    if !policy.allows(&name) || !live() {
        return Err(unavailable());
    }
    let mut searches = executors.filter(|executor| executor.tool_name() == name);
    let search = searches.next().ok_or_else(unavailable)?;
    let spec = search.spec();
    let mut registry = ToolRegistry::with_tool_policy(Arc::clone(policy));
    if searches.next().is_some()
        || !registry.register_external(Arc::new(ExtensionToolAdapter::new(search)))
    {
        return Err(unavailable());
    }
    Ok(Some(direct_router(registry, vec![spec])))
}

fn direct_router(registry: ToolRegistry, specs: Vec<ToolSpec>) -> ToolRouter {
    ToolRouter::from_parts(
        registry,
        specs,
        ToolMode::Direct,
        BTreeMap::new(),
        None,
        None,
        &[],
    )
}

pub(crate) fn empty_mcp_projection(
    config: &Config,
    init: &ExtensionDataInit,
) -> Option<McpRuntimeProjection> {
    let policy = init.get::<ToolPolicy>()?;
    if !excludes_all(&policy) && init.get::<ToolPolicyCeiling>().is_none() {
        return None;
    }
    // No capability can use MCP: do not start even required servers or contributors.
    let mut config = config.to_mcp_config_with_loaded_plugins(&PluginLoadOutcome::default(), []);
    config.mcp_server_catalog = ResolvedMcpCatalog::default();
    config.apps_enabled = false;
    Some(McpRuntimeProjection {
        config,
        ready_selected_capability_roots: Vec::new(),
        plugins_available: false,
        selected_plugins: SelectedPluginSnapshot::default(),
    })
}
