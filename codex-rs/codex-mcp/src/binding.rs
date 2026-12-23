//! Immutable MCP catalog and execution handles.

use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use anyhow::Result;
use codex_config::AppToolApproval;
use codex_exec_server::FileSystemSandboxContext;
use codex_protocol::mcp::CallToolResult;
use codex_protocol::models::PermissionProfile;
use codex_rmcp_client::TaskProgress;
use codex_rmcp_client::ToolCallOptions;
use codex_rmcp_client::ToolCallTimeout;
use codex_utils_absolute_path::AbsolutePathBuf;
use rmcp::model::ListResourceTemplatesResult;
use rmcp::model::ListResourcesResult;
use rmcp::model::PaginatedRequestParams;
use rmcp::model::ReadResourceRequestParams;
use rmcp::model::ReadResourceResult;
use rmcp::model::Resource;
use rmcp::model::ResourceTemplate;
use serde_json::Value as JsonValue;
use tokio_util::sync::CancellationToken;

use crate::MCP_TOOL_CODEX_APPS_META_KEY;
use crate::McpConfig;
use crate::McpServerKey;
use crate::binding_clients::McpBindingClients;
use crate::binding_clients::McpResourceListing;
use crate::client_tool_catalog::ToolCatalogSnapshot;
use crate::connection_manager::BindingCatalogRevision;
use crate::connection_manager::McpConnectionSet;
use crate::rmcp_client::ManagedClient;
use crate::runtime::McpDispatchLeaseGuard;
use crate::server::McpServerMetadata;
use crate::tools::ToolInfo;

/// The exact tool catalog and execution handles shared by compatible sampling steps.
pub struct McpBinding {
    connections: Arc<McpConnectionSet>,
    clients: Arc<McpBindingClients>,
    config: Arc<McpConfig>,
    plugins_available: bool,
    pub(crate) catalog: Arc<McpBindingCatalog>,
    sources: HashMap<McpServerKey, McpCallSource>,
}

/// Model-specific descriptions. No clients, credentials, or executable calls.
#[derive(Default)]
pub(crate) struct McpBindingCatalog {
    pub(crate) tools: Arc<[ToolInfo]>,
    pub(crate) calls: HashMap<McpServerKey, HashMap<String, PreparedToolInfo>>,
}

pub(crate) struct McpCallSource {
    pub(crate) snapshot: Arc<ToolCatalogSnapshot>,
    pub(crate) metadata: McpServerMetadata,
    pub(crate) plugin_id: Option<String>,
    pub(crate) selected_plugin_server: bool,
}

impl crate::McpRuntime {
    /// Validate that the live call still belongs to the issuing model step.
    pub async fn prepare_issued_call(
        &self,
        binding: &McpBinding,
        advertised: &ToolInfo,
    ) -> Result<PreparedMcpCall> {
        let unavailable = || advertised.unavailable_to_model_error();
        let issued = binding
            .tools()
            .iter()
            .find(|tool| {
                tool.server_key() == advertised.server_key()
                    && tool.tool == advertised.tool
                    && tool.connector_id == advertised.connector_id
                    && tool.callable_name == advertised.callable_name
                    && tool.callable_namespace == advertised.callable_namespace
                    && tool.openai_file_input_optional_fields
                        == advertised.openai_file_input_optional_fields
            })
            .ok_or_else(unavailable)?;
        // A dormant advertisement has no prepared call yet. Preparing it starts
        // the issuing connection and verifies the full live declaration.
        let current = self.prepare_live_call(issued, Some(binding)).await?;
        if !current.uses_connection_from(binding) {
            return Err(unavailable());
        }
        Ok(current)
    }
}

/// Apps refreshes invocation coordinates without changing a tool declaration.
pub(crate) fn same_apps_declaration(left: &rmcp::model::Tool, right: &rmcp::model::Tool) -> bool {
    let stable = |tool: &rmcp::model::Tool| {
        let mut tool = tool.clone();
        if let Some(apps) = tool
            .meta
            .as_mut()
            .and_then(|meta| meta.get_mut(MCP_TOOL_CODEX_APPS_META_KEY))
            .and_then(JsonValue::as_object_mut)
        {
            apps.remove("invocation_context");
            apps.remove("resource_uri");
        }
        tool
    };
    stable(left) == stable(right)
}

impl McpBinding {
    /// Creates an empty binding for tests and callers without a materialized runtime.
    pub fn empty(config: Arc<McpConfig>) -> Self {
        Self::new(
            Arc::new(McpConnectionSet::empty(config.prefix_mcp_tool_names)),
            Arc::new(McpBindingClients::default()),
            config,
            /*plugins_available*/ false,
            Arc::default(),
            HashMap::new(),
        )
    }

    pub(crate) fn new(
        connections: Arc<McpConnectionSet>,
        clients: Arc<McpBindingClients>,
        config: Arc<McpConfig>,
        plugins_available: bool,
        catalog: Arc<McpBindingCatalog>,
        sources: HashMap<McpServerKey, McpCallSource>,
    ) -> Self {
        Self {
            connections,
            clients,
            config,
            plugins_available,
            catalog,
            sources,
        }
    }

    pub fn config(&self) -> &Arc<McpConfig> {
        &self.config
    }

    pub fn plugins_available(&self) -> bool {
        self.plugins_available
    }

    /// Returns the frozen model-visible catalog captured for this binding.
    pub fn tools(&self) -> &[ToolInfo] {
        &self.catalog.tools
    }

    /// Returns permitted tool metadata, including app-only tools.
    pub fn tool_info(&self, server: &McpServerKey, tool: &str) -> Option<&ToolInfo> {
        self.catalog
            .calls
            .get(server)?
            .get(tool)
            .map(PreparedToolInfo::get)
    }

    pub(crate) fn matches_sources(
        &self,
        revisions: &HashMap<McpServerKey, BindingCatalogRevision>,
    ) -> bool {
        self.sources.len() == revisions.len()
            && self.clients.all_ready()
            && revisions.iter().all(|(key, revision)| {
                let BindingCatalogRevision::Ready(revision) = revision else {
                    return false;
                };
                self.sources
                    .get(key)
                    .is_some_and(|source| source.snapshot.revision == revision.revision)
                    && self
                        .clients
                        .client(key)
                        .is_some_and(|client| Arc::ptr_eq(&client.tool_catalog, &revision.catalog))
            })
    }
    /// Search can have a different schema and invocation context for each model.
    /// That projection is authoritative only for the exact publication and listing
    /// that issued it. A reconnect or relist goes through live validation.
    pub(crate) async fn issued_search(
        &self,
        connections: &Arc<McpConnectionSet>,
        config: &Arc<McpConfig>,
        issued: &ToolInfo,
    ) -> Option<PreparedMcpCall> {
        if issued.server_name() != crate::CODEX_APPS_MCP_SERVER_NAME
            || issued.connector_id.as_deref() != Some(codex_api::SEARCH_MCP_CONNECTOR_ID)
            || !Arc::ptr_eq(connections, &self.connections)
            || !Arc::ptr_eq(config, &self.config)
        {
            return None;
        }
        let call = self.prepare_call(issued.server_key(), &issued.tool.name)?;
        if call.tool_info().tool != issued.tool || call.client.client.is_closed().await {
            return None;
        }
        let revision = call
            .client
            .tool_catalog
            .read(|snapshot| snapshot.revision)
            .await;
        (revision == call.catalog_snapshot.revision).then_some(call)
    }
    /// Binds a model-visible call to the exact client and metadata in this binding.
    pub fn prepare_call(&self, server: &McpServerKey, tool: &str) -> Option<PreparedMcpCall> {
        let source = self.sources.get(server)?;
        let info = self.catalog.calls.get(server)?.get(tool)?;
        if !crate::tool_is_model_visible(info.get()) {
            return None;
        }
        PreparedMcpCall::new(
            Arc::clone(&self.connections),
            self.clients.client(server)?,
            Arc::clone(&self.config),
            Arc::clone(&source.snapshot),
            info.clone(),
            source.metadata.clone(),
            source.plugin_id.clone(),
            source.selected_plugin_server,
        )
    }

    pub fn has_servers(&self) -> bool {
        self.connections.has_servers()
    }

    pub fn offers_resources(&self) -> bool {
        self.connections.offers_resources()
    }

    /// The environment owning this server in the step's connection set, even if it exposes no tools.
    pub fn server_environment_id(&self, server: &McpServerKey) -> Option<&str> {
        self.connections.server_environment_id(server)
    }

    pub async fn list_resources(
        &self,
        server: &McpServerKey,
        params: Option<PaginatedRequestParams>,
    ) -> Result<ListResourcesResult> {
        if self.clients.client(server).is_some() {
            self.clients.list_resources(server, params).await
        } else {
            self.connections.list_resources(server, params).await
        }
    }

    /// Lists ready servers' resources by exact key in this binding's catalog.
    pub async fn list_all_resources(
        &self,
        include_server: impl Fn(&McpServerKey) -> bool,
    ) -> McpResourceListing<Resource> {
        self.clients.list_all_resources(include_server).await
    }

    pub async fn list_resource_templates(
        &self,
        server: &McpServerKey,
        params: Option<PaginatedRequestParams>,
    ) -> Result<ListResourceTemplatesResult> {
        if self.connections.skips_resource_template_listing(server) {
            return Ok(ListResourceTemplatesResult::with_all_items(Vec::new()));
        }
        if self.clients.client(server).is_some() {
            self.clients.list_resource_templates(server, params).await
        } else {
            self.connections
                .list_resource_templates(server, params)
                .await
        }
    }

    /// Lists ready servers' templates by exact key in this binding's catalog.
    pub async fn list_all_resource_templates(
        &self,
        include_server: impl Fn(&McpServerKey) -> bool,
    ) -> McpResourceListing<ResourceTemplate> {
        self.clients
            .list_all_resource_templates(|server| {
                include_server(server) && !self.connections.skips_resource_template_listing(server)
            })
            .await
    }

    pub async fn read_resource(
        &self,
        server: &McpServerKey,
        params: ReadResourceRequestParams,
    ) -> Result<ReadResourceResult> {
        if self.clients.client(server).is_some() {
            self.clients.read_resource(server, params).await
        } else {
            self.connections.read_resource(server, params).await
        }
    }
}

impl fmt::Debug for McpBinding {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("McpBinding")
            .field("tools", &self.catalog.tools)
            .field("server_count", &self.sources.len())
            .finish_non_exhaustive()
    }
}

/// A call bound to an exact client, catalog revision, timeout, and permission authority.
#[derive(Clone)]
pub struct PreparedMcpCall {
    connections: Arc<McpConnectionSet>,
    client: Arc<ManagedClient>,
    config: Arc<McpConfig>,
    catalog_snapshot: Arc<ToolCatalogSnapshot>,
    tool_info: PreparedToolInfo,
    server_metadata: McpServerMetadata,
    plugin_id: Option<String>,
    selected_plugin_server: bool,
    lease_cancellation: Option<CancellationToken>,
    lease_guard: Option<McpDispatchLeaseGuard>,
}

/// The rules for an MCP server or prepared call and the folders used to interpret them.
pub enum McpPermissionSource<'a> {
    Environment {
        environment_id: &'a str,
        sandbox: &'a Arc<FileSystemSandboxContext>,
    },
    Thread {
        profile: &'a PermissionProfile,
        host_cwd: &'a AbsolutePathBuf,
    },
}

impl<'a> McpPermissionSource<'a> {
    pub fn profile(&self) -> &'a PermissionProfile {
        match self {
            Self::Environment { sandbox, .. } => &sandbox.permissions,
            Self::Thread { profile, .. } => profile,
        }
    }
}

#[derive(Clone)]
pub(crate) struct PreparedToolInfo {
    catalog: Arc<[ToolInfo]>,
    index: usize,
}

impl PreparedToolInfo {
    pub(crate) fn from_binding_catalog(catalog: Arc<[ToolInfo]>, index: usize) -> Self {
        assert!(
            index < catalog.len(),
            "prepared tool index must refer to its binding catalog"
        );
        Self { catalog, index }
    }

    pub(crate) fn get(&self) -> &ToolInfo {
        &self.catalog[self.index]
    }
}

impl From<ToolInfo> for PreparedToolInfo {
    fn from(tool_info: ToolInfo) -> Self {
        Self {
            catalog: Arc::new([tool_info]),
            index: 0,
        }
    }
}

impl PreparedMcpCall {
    #[expect(
        clippy::too_many_arguments,
        reason = "the exact call authority stays together"
    )]
    pub(crate) fn new(
        connections: Arc<McpConnectionSet>,
        client: Arc<ManagedClient>,
        config: Arc<McpConfig>,
        catalog_snapshot: Arc<ToolCatalogSnapshot>,
        tool_info: impl Into<PreparedToolInfo>,
        server_metadata: McpServerMetadata,
        plugin_id: Option<String>,
        selected_plugin_server: bool,
    ) -> Option<Self> {
        let tool_info = tool_info.into();
        config.permission_source_for_server(tool_info.get().server_key())?;
        Some(Self {
            connections,
            client,
            config,
            catalog_snapshot,
            tool_info,
            server_metadata,
            plugin_id,
            selected_plugin_server,
            lease_cancellation: None,
            lease_guard: None,
        })
    }

    pub fn tool_info(&self) -> &ToolInfo {
        self.tool_info.get()
    }

    /// Binds a captured call to the current connection lease map.
    pub(crate) fn with_lease_guard(mut self, guard: McpDispatchLeaseGuard) -> Self {
        self.lease_cancellation = guard.cancellation();
        self.lease_guard = Some(guard);
        self
    }

    /// Whether the server connection that issued the step's tools still owns this call.
    pub fn uses_connection_from(&self, binding: &McpBinding) -> bool {
        self.connections
            .shares_server_connection(&binding.connections, self.server_key())
    }

    /// Identifies the exact server and environment captured for this call.
    pub fn server_key(&self) -> &McpServerKey {
        self.tool_info().server_key()
    }

    /// Returns the configuration and approval authority captured with this client.
    pub fn config(&self) -> &McpConfig {
        &self.config
    }

    /// A hosted app can run through the local server but use thread rules, not local environment rules.
    pub fn permission_source(&self) -> McpPermissionSource<'_> {
        let Some(source) = self.config.permission_source_for_server(self.server_key()) else {
            unreachable!("prepared calls have a permission source");
        };
        source
    }

    /// Returns the owner permissions validated when this immutable call was prepared.
    pub fn permission_profile(&self) -> &PermissionProfile {
        self.permission_source().profile()
    }

    /// Attach policy aliases and the server-host launcher, replacing stale authority.
    /// Callers negotiate the state capability before requesting this metadata.
    pub async fn augment_sandbox_metadata(
        &self,
        meta: &mut Option<JsonValue>,
        state: crate::SandboxState,
    ) -> Result<()> {
        crate::sandbox_metadata::augment_metadata(
            meta,
            state,
            self.sandbox_codex_executable().await,
        )
    }

    /// Full CLI path usable by a local stdio server. An HTTP endpoint (even on
    /// loopback) or remote executor does not establish a shared filesystem.
    /// Capability probes are cached process-wide by absolute executable path.
    pub async fn sandbox_codex_executable(&self) -> Option<AbsolutePathBuf> {
        crate::sandbox_metadata::sandbox_codex_executable(
            &self.config,
            self.server_key(),
            self.server_environment_id(),
        )
        .await
    }

    pub fn server_name(&self) -> &str {
        self.tool_info().server_name()
    }

    /// Returns whether this call is bound to the host-owned Codex Apps server.
    pub fn is_host_owned_apps(&self) -> bool {
        self.config
            .mcp_server_catalog
            .server(self.server_key())
            .is_some_and(crate::catalog::ResolvedMcpServer::is_host_owned_apps)
    }

    pub fn server_origin(&self) -> Option<&str> {
        self.server_metadata
            .origin
            .as_ref()
            .map(super::server::McpServerOrigin::as_str)
    }

    pub fn server_environment_id(&self) -> &str {
        &self.server_metadata.environment_id
    }

    pub fn server_pollutes_memory(&self) -> bool {
        self.server_metadata.pollutes_memory
    }

    pub fn tool_approval_mode(&self) -> AppToolApproval {
        self.server_metadata
            .tool_approval_mode(&self.tool_info().tool.name)
    }

    /// Returns the explicit output budget captured with this call's effective server config.
    pub fn output_token_limit(&self) -> Option<usize> {
        self.config
            .mcp_server_catalog
            .server(self.server_key())?
            .config()
            .tools
            .get(self.tool_info().tool.name.as_ref())?
            .output_token_limit
            .map(std::num::NonZeroUsize::get)
    }

    pub fn plugin_id(&self) -> Option<&str> {
        self.plugin_id.as_deref()
    }

    pub fn is_selected_plugin_server(&self) -> bool {
        self.selected_plugin_server
    }

    pub async fn server_supports_sandbox_state_meta_capability(&self) -> Result<bool> {
        Ok(self.client.server_supports_sandbox_state_meta_capability)
    }

    pub async fn call(
        &self,
        arguments: Option<JsonValue>,
        meta: Option<JsonValue>,
        timeout: Option<Duration>,
    ) -> Result<CallToolResult> {
        self.call_with_preparation(timeout, || async move { Ok((arguments, meta)) })
            .await
    }

    fn check_tool_list_revision(&self, tool_list_revision: Option<u64>) -> Result<()> {
        // Apps may opt out of shared catalogs; their explicit refresh path still owns updates.
        if self.is_host_owned_apps() {
            return Ok(());
        }
        if let Some(tool_list_revision) = tool_list_revision
            && self.client.client.tool_list_revision().current() != tool_list_revision
        {
            anyhow::bail!(
                "tool catalog update pending; no MCP call was dispatched; inspect the current catalog on the next model step before retrying"
            );
        }
        Ok(())
    }

    /// Runs irreversible call preparation and execution under the authority of
    /// this call's captured catalog and the extensions owned by the Codex session.
    /// A caller-supplied timeout can further restrict the server's configured timeout.
    pub async fn call_with_preparation<F, Fut>(
        &self,
        requested_timeout: Option<Duration>,
        prepare: F,
    ) -> Result<CallToolResult>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<(Option<JsonValue>, Option<JsonValue>)>>,
    {
        self.call_with_admission(
            requested_timeout,
            /*on_progress*/ None,
            || Ok(()),
            prepare,
        )
        .await
    }

    /// Checks admission on the negotiated session immediately before handing a tool request
    /// to the peer. An in-flight request can complete even if new work is stopped.
    pub async fn call_with_admission<'a, F, Fut>(
        &self,
        requested_timeout: Option<Duration>,
        on_progress: Option<&'a TaskProgress<'a>>,
        admit: impl Fn() -> Result<()> + Send + Sync,
        prepare: F,
    ) -> Result<CallToolResult>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<(Option<JsonValue>, Option<JsonValue>)>>,
    {
        let server_name = self.server_name();
        let tool_name = self.tool_info().tool.name.to_string();
        if self
            .lease_guard
            .as_ref()
            .is_some_and(|guard| !guard.is_valid(self.server_key()))
        {
            anyhow::bail!("extension MCP lease revoked");
        }
        let call = async {
            let effective_timeout = match (self.client.tool_timeout, requested_timeout) {
                (Some(server_timeout), Some(requested_timeout)) => {
                    Some(server_timeout.min(requested_timeout))
                }
                (server_timeout, requested_timeout) => server_timeout.or(requested_timeout),
            };
            let operation = self.client.tool_catalog.run_with_snapshot(
                &self.catalog_snapshot,
                |(permit, tool_list_revision)| {
                    let tool_name = &tool_name;
                    let admit = &admit;
                    async move {
                        self.check_tool_list_revision(tool_list_revision)?;
                        let (arguments, meta) = prepare().await?;
                        let timeout_deadline =
                            effective_timeout.map(|timeout| tokio::time::Instant::now() + timeout);
                        let add_trusted_access_context =
                            self.connections.add_trusted_access_context(
                                self.tool_info(),
                                &self.server_metadata,
                                arguments.as_ref(),
                                meta,
                            );
                        let meta = match effective_timeout.zip(timeout_deadline) {
                            Some((timeout, deadline)) => {
                                tokio::time::timeout_at(deadline, add_trusted_access_context)
                                    .await
                                    .map_err(|_| {
                                        codex_rmcp_client::request_timeout_error(
                                            "tools/call",
                                            timeout,
                                        )
                                    })?
                            }
                            None => add_trusted_access_context.await,
                        };
                        let timeout = match effective_timeout.zip(timeout_deadline) {
                            Some((timeout, deadline)) => {
                                let remaining =
                                    deadline.saturating_duration_since(tokio::time::Instant::now());
                                if remaining.is_zero() {
                                    return Err(codex_rmcp_client::request_timeout_error(
                                        "tools/call",
                                        timeout,
                                    ));
                                }
                                if requested_timeout.is_some() {
                                    ToolCallTimeout::Overall(Some(remaining))
                                } else {
                                    ToolCallTimeout::PerRequest { initial: remaining, follow_up: timeout }
                                }
                            }
                            None => ToolCallTimeout::Overall(None),
                        };
                        // Preparation may await uploads or policy enrichment. Do not dispatch a
                        // definition invalidated during those waits; preparation is not replayed.
                        self.check_tool_list_revision(tool_list_revision)?;
                        if self
                            .lease_guard
                            .as_ref()
                            .is_some_and(|guard| !guard.is_valid(self.server_key()))
                        {
                            anyhow::bail!("extension MCP lease revoked");
                        }
                        let policy_meta = self.connections.network_policy_meta_for_call(
                            &self.client,
                            Some(self.permission_profile()),
                            self.server_environment_id(),
                            meta,
                        );
                        self.client
                            .call_tool(
                                tool_name.clone(),
                                arguments,
                                |capabilities| {
                                    self.check_tool_list_revision(tool_list_revision)?;
                                    if self
                                        .lease_guard
                                        .as_ref()
                                        .is_some_and(|guard| !guard.is_valid(self.server_key()))
                                    {
                                        anyhow::bail!("extension MCP lease revoked");
                                    }
                                    let meta = policy_meta(capabilities)?;
                                    Ok(meta)
                                },
                                ToolCallOptions { timeout, on_progress },
                                move || {
                                    // Polling by task ID no longer depends on this definition.
                                    let _catalog_permit = &permit;
                                    self.check_tool_list_revision(tool_list_revision)?;
                                    if self
                                        .lease_guard
                                        .as_ref()
                                        .is_some_and(|guard| !guard.is_valid(self.server_key()))
                                    {
                                        anyhow::bail!("extension MCP lease revoked");
                                    }
                                    admit()
                                },
                            )
                            .await
                            .with_context(|| {
                                format!("tool call failed for `{server_name}/{tool_name}`")
                            })
                    }
                },
            );
            self.client.with_active_shared_lease(operation).await?
            .ok_or_else(|| anyhow::anyhow!(
                "tool call rejected because the catalog changed after `{server_name}/{tool_name}` was prepared"
            ))?
            .map(call_tool_result_from_rmcp)
        };
        if let Some(cancellation) = &self.lease_cancellation {
            tokio::select! {
                biased;
                () = cancellation.cancelled() => Err(anyhow::anyhow!("extension MCP lease revoked")),
                result = call => result,
            }
        } else {
            call.await
        }
    }
}

pub(crate) fn call_tool_result_from_rmcp(result: rmcp::model::CallToolResult) -> CallToolResult {
    let content = result
        .content
        .into_iter()
        .map(|content| {
            serde_json::to_value(content)
                .unwrap_or_else(|_| JsonValue::String("<content>".to_string()))
        })
        .collect();
    CallToolResult {
        content,
        structured_content: result.structured_content,
        is_error: result.is_error,
        meta: result.meta.and_then(|meta| serde_json::to_value(meta).ok()),
    }
}

#[cfg(test)]
#[path = "binding_tests.rs"]
mod tests;
