//! A sealed process talks to one offline interpreter. Never execute on the client.
use super::direct_router;
use crate::tools::ToolRouter;
use crate::tools::handlers::extension_tools::ExtensionToolAdapter;
use crate::tools::registry::ToolRegistry;
use codex_extension_api::ToolPolicy;
use codex_tools::FunctionCallError;
use codex_tools::JsonSchema;
use codex_tools::JsonToolOutput;
use codex_tools::ResponsesApiTool;
use codex_tools::ToolCall;
use codex_tools::ToolExecutor;
use codex_tools::ToolExecutorFuture;
use codex_tools::ToolName;
use codex_tools::ToolOutput;
use codex_tools::ToolSpec;
use serde::Deserialize;
use serde_json::from_slice;
use serde_json::from_str;
use serde_json::json;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::LazyLock;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::io::AsyncWriteExt;
use tokio::net::UnixStream;
use tokio::time::timeout;

pub(super) static ENABLED: LazyLock<bool> =
    LazyLock::new(|| std::env::var_os("CODEX_OFFLINE_WORKSPACE").is_some());

pub(super) fn restrict(policy: &ToolPolicy) -> ToolPolicy {
    policy.intersect(&ToolPolicy {
        allowed_tools: Some(vec![Workspace.tool_name()]),
        expose_additional_permissions: false,
        ..ToolPolicy::default()
    })
}

pub(super) fn router(policy: &Arc<ToolPolicy>) -> ToolRouter {
    let mut registry = ToolRegistry::with_tool_policy(Arc::clone(policy));
    let mut specs = Vec::new();
    if !policy.require_managed_sandbox
        && !policy.require_unified_exec
        && registry.register_external(Arc::new(ExtensionToolAdapter::new(Arc::new(Workspace))))
    {
        specs.push(Workspace.spec());
    }
    direct_router(registry, specs)
}

struct Workspace;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Script {
    command: String,
}

#[derive(Deserialize)]
struct Receipt {
    exit: i32,
    output: String,
}

async fn execute(command: &str) -> std::io::Result<Receipt> {
    let mut socket = UnixStream::connect("/run/workspace.sock").await?;
    let length = u32::try_from(command.len()).map_err(std::io::Error::other)?;
    socket.write_u32(length).await?;
    socket.write_all(command.as_bytes()).await?;
    // Keep the write side open. EOF on the broker side cancels the job.
    let mut bytes = Vec::new();
    socket.take(256 * 1024).read_to_end(&mut bytes).await?;
    from_slice(&bytes).map_err(std::io::Error::other)
}

impl ToolExecutor for Workspace {
    fn tool_name(&self) -> ToolName {
        ToolName::plain("workspace")
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec::Function(ResponsesApiTool {
            name: "workspace".to_string(),
            description: "Run a Bash command in /work. Files persist; each call starts a fresh shell. Python 3 (standard library), rg, core utilities. No network. Limit: 60 seconds, 32 KiB output.".to_string(),
            strict: true,
            parameters: JsonSchema::object(
                BTreeMap::from([("command".to_string(), JsonSchema::string(None))]),
                Some(vec!["command".to_string()]),
                Some(false.into()),
            ),
            output_schema: None,
            defer_loading: None,
        })
    }

    fn handle<'a>(&'a self, call: ToolCall<'a>) -> ToolExecutorFuture<'a> {
        Box::pin(async move {
            let Script { command } = from_str(call.function_arguments()?).map_err(|_| {
                FunctionCallError::RespondToModel("Supply one command string.".into())
            })?;
            if command.trim().is_empty() || command.len() > 65536 || command.contains('\0') {
                return Err(FunctionCallError::RespondToModel(
                    "Expected 1–65536 bytes of command text.".into(),
                ));
            }
            let Ok(Ok(Receipt { exit, output })) =
                timeout(Duration::from_secs(70), execute(&command)).await
            else {
                return Err(FunctionCallError::RespondToModel(
                    "No workspace receipt. Check files before retrying.".into(),
                ));
            };
            let receipt = json!({"exit": exit, "output": output});
            Ok(
                Box::new(JsonToolOutput::with_success(receipt, Some(exit == 0)))
                    as Box<dyn ToolOutput>,
            )
        })
    }
}
