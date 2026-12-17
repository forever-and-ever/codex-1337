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
use codex_tools::FunctionCallError;
use codex_tools::JsonSchema;
use codex_tools::ResponsesApiTool;
use codex_tools::ToolApproval;
use codex_tools::ToolCall;
use codex_tools::ToolExecutor;
use codex_tools::ToolExecutorFuture;
use codex_tools::ToolName;
use codex_tools::ToolPayload;
use codex_tools::ToolSpec;
use serde::Deserialize;
use serde_json::from_str;
use serde_json::json;
use std::collections::BTreeMap;
use std::sync::Arc;

impl CodexThread {
    pub fn tool_policy_ceiling(&self) -> Option<ToolPolicyCeiling> {
        self.session.tool_policy_ceiling
    }
}

#[cfg(target_os = "linux")]
mod workspace;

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
) -> Result<(Arc<ToolPolicy>, Option<ToolPolicyCeiling>), CodexErr> {
    let mut policy = init.remove::<ToolPolicy>().unwrap_or_else(|| {
        // Older reviewer rollouts predate the explicit startup policy.
        if crate::guardian::is_basic_session_source(source) {
            Arc::new(codex_guardian_reviewer::reviewer_tool_policy())
        } else {
            Arc::default()
        }
    });
    let ceiling = init.get::<ToolPolicyCeiling>().as_deref().copied();
    #[cfg(target_os = "linux")]
    if *workspace::ENABLED {
        policy = Arc::new(workspace::restrict(&policy));
    }
    // A host can close the whole process to tools, including resumed threads.
    // Intersect first: an explicit web-only request must then fail, not downgrade.
    let process = std::env::var_os("CODEX_DISABLE_TOOLS").map(|_| ToolPolicyCeiling::NoTools);
    for limit in process.into_iter().chain(ceiling) {
        if !Arc::make_mut(&mut policy).restrict_startup(limit) {
            return Err(CodexErr::InvalidRequest(
                "The inherited policy does not permit web-only review.".into(),
            ));
        }
        if limit == ToolPolicyCeiling::WebSearchOnly {
            // No account, project or refreshed thread instructions enter a review.
            *instructions = SessionInstructions {
                project_snapshot: Some(Arc::default()),
                ..SessionInstructions::default()
            };
        }
    }
    // MCP receives this startup snapshot, never the mutable extension store.
    init.insert(policy.as_ref().clone());
    let effective = if policy.excludes_all() {
        Some(ToolPolicyCeiling::NoTools)
    } else {
        ceiling
    };
    Ok((policy, effective))
}

pub(crate) fn empty_router(policy: Arc<ToolPolicy>) -> Option<ToolRouter> {
    policy
        .excludes_all()
        .then(|| direct_router(ToolRegistry::with_tool_policy(policy), Vec::new()))
}

// Admit only the built-in search contributor, never MCP or a dynamic function of the same name.
pub(crate) fn hosted_router(
    ceiling: Option<ToolPolicyCeiling>,
    policy: &Arc<ToolPolicy>,
    live: impl FnOnce() -> bool,
    executors: impl Iterator<Item = Arc<dyn ToolExecutor>>,
) -> Result<Option<ToolRouter>, CodexErr> {
    #[cfg(target_os = "linux")]
    if *workspace::ENABLED && ceiling.is_none() {
        return Ok(Some(workspace::router(policy)));
    }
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
    if !policy.allows(&name) || !policy.allows(&ToolName::plain(PUBLIC_SEARCH)) || !live() {
        return Err(unavailable());
    }
    let mut searches = executors.filter(|executor| executor.tool_name() == name);
    let search = Arc::new(PublicSearch(searches.next().ok_or_else(unavailable)?));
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

// Responses Lite reserves web.run for its own complete command schema.
// A review needs only literal public queries, never arbitrary web commands.
struct PublicSearch(Arc<dyn ToolExecutor>);

const PUBLIC_SEARCH: &str = "public_search";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Query {
    query: String,
}

impl ToolExecutor for PublicSearch {
    fn tool_name(&self) -> ToolName {
        ToolName::plain(PUBLIC_SEARCH)
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec::Function(ResponsesApiTool {
            name: PUBLIC_SEARCH.to_string(),
            description: "Search the public web for up-to-date sources. Send only public search terms; never include private data.".to_string(),
            strict: true,
            parameters: JsonSchema::object(
                BTreeMap::from([("query".to_string(), JsonSchema::string(None))]),
                Some(vec!["query".to_string()]),
                Some(false.into()),
            ),
            output_schema: None,
            defer_loading: None,
        })
    }

    fn approval(&self) -> Option<ToolApproval> {
        self.0.approval()
    }

    fn handle<'a>(&'a self, mut call: ToolCall<'a>) -> ToolExecutorFuture<'a> {
        Box::pin(async move {
            let Query { query } = from_str(call.function_arguments()?).map_err(|_| {
                FunctionCallError::RespondToModel("Supply only the query string.".into())
            })?;
            if query.trim().is_empty() {
                return Err(FunctionCallError::RespondToModel(
                    "Empty public query.".into(),
                ));
            }
            call.tool_name = self.0.tool_name();
            call.environments.clear();
            call.payload = ToolPayload::Function {
                arguments: json!({"search_query": [{"q": query}]}).to_string(),
            };
            self.0.handle(call).await
        })
    }
}

pub(crate) fn empty_mcp_projection(
    config: &Config,
    init: &ExtensionDataInit,
) -> Option<McpRuntimeProjection> {
    let policy = init.get::<ToolPolicy>()?;
    #[cfg(target_os = "linux")]
    let offline = *workspace::ENABLED;
    #[cfg(not(target_os = "linux"))]
    let offline = false;
    if !offline && !policy.excludes_all() && init.get::<ToolPolicyCeiling>().is_none() {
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
