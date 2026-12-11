//! Applies captured Multi-Agent V2 catalog overrides and namespaces to tool specifications.
//! Parameter schemas retain harness-owned encryption annotations; execution is unchanged.

use crate::session::session::Session;
use crate::tools::context::ToolInvocation;
use crate::tools::registry::CoreToolRuntime;
use codex_tools::JsonSchema;
use codex_tools::ResponsesApiNamespace;
use codex_tools::ResponsesApiNamespaceTool;
use codex_tools::ToolExecutor;
use codex_tools::ToolExposure;
use codex_tools::ToolName;
use codex_tools::ToolSearchInfo;
use codex_tools::ToolSpec;
use futures::future::BoxFuture;
use std::sync::Arc;

/// Shared namespace description for native tools and host extensions.
pub const MULTI_AGENT_V2_NAMESPACE_DESCRIPTION: &str =
    "Tools for spawning and managing sub-agents.";

pub(super) fn multi_agent_v2_handler(
    handler: impl CoreToolRuntime + 'static,
    namespace: Option<&str>,
    description_override: Option<&str>,
    parameters_override: Option<&str>,
) -> Arc<dyn CoreToolRuntime> {
    let parameters_override = parameters_override.map(|parameters| -> Result<JsonSchema, &str> {
        let mut parameters = codex_tools::parse_catalog_tool_parameters(parameters)?;
        if let ToolSpec::Function(tool) = handler.spec()
            && let Some(properties) = &tool.parameters.properties
        {
            if tool.name == "spawn_agent"
                && let Some(catalog) = parameters.properties.as_mut()
            {
                // The harness alone grants the selector; a catalog cannot widen or require it.
                for name in ["environment_ids", "service_tier"] {
                    if let Some(schema) = properties.get(name) {
                        catalog.insert(name.to_owned(), schema.clone());
                    } else {
                        catalog.remove(name);
                    }
                }
                if let Some(required) = parameters.required.take() {
                    let mut required = required.into_vec();
                    required.retain(|name| {
                        !matches!(name.as_str(), "environment_ids" | "service_tier")
                    });
                    parameters.required = Some(required.into());
                }
            }
            if properties.contains_key("plaintext_message") {
                // Catalog customization cannot change the work-order transport contract.
                if parameters.required != tool.parameters.required
                    || parameters.one_of != tool.parameters.one_of
                    || parameters.any_of != tool.parameters.any_of
                    || parameters.all_of != tool.parameters.all_of
                    || parameters.schema_ref != tool.parameters.schema_ref
                    || parameters.enum_values != tool.parameters.enum_values
                    || parameters.encrypted == Some(true)
                {
                    return Err("schema changes agent message selection");
                }
                for name in ["message", "plaintext_message"] {
                    let bundled = &properties[name];
                    let mut property = parameters
                        .properties
                        .as_ref()
                        .and_then(|properties| properties.get(name))
                        .cloned()
                        .ok_or("schema omits an agent message parameter")?;
                    property.description.clone_from(&bundled.description);
                    if name == "message" {
                        property.encrypted = Some(true);
                    } else if property.encrypted == Some(false) {
                        property.encrypted = None;
                    }
                    if &property != bundled {
                        return Err("schema changes agent message transport");
                    }
                }
            }
            // Argument transport requires these markers even without server encryption config.
            for (name, schema) in properties.iter() {
                if schema.encrypted == Some(true) {
                    let property = parameters
                        .properties
                        .as_mut()
                        .and_then(|properties| properties.get_mut(name))
                        .ok_or("schema omits an encrypted parameter")?;
                    property.encrypted = Some(true);
                }
            }
        }
        Ok(parameters)
    });
    if let Some(Err(reason)) = &parameters_override {
        tracing::warn!(tool = %handler.tool_name(), reason, "Invalid catalog tool parameters; using bundled parameters");
    }
    let parameters_override = parameters_override.and_then(Result::ok);
    if namespace.is_none() && description_override.is_none() && parameters_override.is_none() {
        return Arc::new(handler);
    }
    Arc::new(MultiAgentV2ToolOverrides {
        handler: Arc::new(handler),
        namespace: namespace.map(str::to_owned),
        description_override: description_override.map(str::to_owned),
        parameters_override,
    })
}

struct MultiAgentV2ToolOverrides {
    handler: Arc<dyn CoreToolRuntime>,
    namespace: Option<String>,
    description_override: Option<String>,
    parameters_override: Option<JsonSchema>,
}

impl ToolExecutor<ToolInvocation> for MultiAgentV2ToolOverrides {
    fn tool_name(&self) -> ToolName {
        let tool_name = self.handler.tool_name();
        match &self.namespace {
            Some(namespace) => ToolName::namespaced(namespace.clone(), tool_name.name),
            None => tool_name,
        }
    }

    fn spec(&self) -> ToolSpec {
        let mut spec = self.handler.spec();
        if let ToolSpec::Function(tool) = &mut spec {
            if let Some(description) = &self.description_override {
                tool.description.clone_from(description);
            }
            if let Some(parameters) = &self.parameters_override {
                tool.parameters.clone_from(parameters);
            }
        }
        match (&self.namespace, spec) {
            (Some(namespace), ToolSpec::Function(tool)) => {
                ToolSpec::Namespace(ResponsesApiNamespace {
                    name: namespace.clone(),
                    description: MULTI_AGENT_V2_NAMESPACE_DESCRIPTION.to_string(),
                    tools: vec![ResponsesApiNamespaceTool::Function(tool)],
                })
            }
            (_, spec) => spec,
        }
    }

    fn exposure(&self) -> ToolExposure {
        self.handler.exposure()
    }

    fn supports_parallel_tool_calls(&self) -> bool {
        self.handler.supports_parallel_tool_calls()
    }

    fn search_info(&self) -> Option<ToolSearchInfo> {
        self.handler.search_info()
    }

    fn handle(&self, invocation: ToolInvocation) -> codex_tools::ToolExecutorFuture<'_> {
        self.handler.handle(invocation)
    }
}

impl CoreToolRuntime for MultiAgentV2ToolOverrides {
    fn wait_until_ready<'a>(&'a self, session: &'a Arc<Session>) -> Option<BoxFuture<'a, ()>> {
        self.handler.wait_until_ready(session)
    }

    fn matches_kind(&self, payload: &crate::tools::context::ToolPayload) -> bool {
        self.handler.matches_kind(payload)
    }

    fn create_diff_consumer(
        &self,
    ) -> Option<Box<dyn crate::tools::registry::ToolArgumentDiffConsumer>> {
        self.handler.create_diff_consumer()
    }
}
