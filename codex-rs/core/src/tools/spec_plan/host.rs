//! Closed registry: never build the desktop-capable plan and then try to
//! subtract things from it. Operator adds a separately authorized, direct route.
mod operator;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use codex_extension_api::ToolPolicy;
use codex_host_access::Action;
use codex_host_access::Suggestion;
use codex_prompts::ResolvedModelMessages;
use codex_protocol::models::PermissionProfile;
use codex_protocol::protocol::AskForApproval;
use codex_protocol::tool_policy::ToolPolicyCeiling;
use codex_tools::FunctionCallError;
use codex_tools::JsonSchema;
use codex_tools::JsonToolOutput;
use codex_tools::ResponsesApiTool;
use codex_tools::ToolExecutor;
use codex_tools::ToolExecutorFuture;
use codex_tools::ToolExposure;
use codex_tools::ToolName;
use codex_tools::ToolSpec;
use serde::Deserialize;
use serde_json::Value;
use serde_json::json;

use crate::session::step_context::StepContext;
use crate::tools::context::ToolInvocation;
use crate::tools::context::ToolPayload;
use crate::tools::registry::CoreToolRuntime;
use crate::tools::registry::ToolRegistry;

pub(super) fn router(
    turn: &super::TurnContext,
    model: &super::ModelInfo,
    policy: &Arc<ToolPolicy>,
    ceiling: Option<ToolPolicyCeiling>,
) -> super::CodexResult<super::ToolRouter> {
    let mut registry = ToolRegistry::with_tool_policy(Arc::clone(policy));
    registry.host_only = true;
    let enabled =
        ceiling.is_none() && !policy.dynamic_tools_only() && !policy.require_managed_sandbox;
    if let Some(batch) = codex_host_access::batch() {
        if let codex_host_access::Batch::Files(files) = batch
            && enabled
        {
            for tool in [FileTool::List, FileTool::Read, FileTool::Exec] {
                registry.add_with_exposure(tool, ToolExposure::DirectModelOnly);
            }
            if files.writable() {
                registry.add_with_exposure(FileTool::Save, ToolExposure::DirectModelOnly);
            }
        }
    } else if enabled {
        operator::register(&mut registry, turn);
        let features = turn.config.features.get();
        registry.add(super::WorkStatusHandler);
        registry.add(super::CurrentTimeHandler);
        if turn.config.update_plan_enabled {
            registry.add(super::PlanHandler);
        }
        if turn.config.experimental_request_user_input_enabled {
            registry.add_with_exposure(
                super::RequestUserInputHandler {
                    available_modes: super::request_user_input_available_modes(features),
                },
                ToolExposure::DirectModelOnly,
            );
        }
        if !turn.root_capabilities_restricted
            && features.enabled(super::Feature::SendMessageToUserAsync)
        {
            registry.add(super::SendMessageToUserAsyncHandler::new(
                ResolvedModelMessages::from_model(model).send_message_to_user_async(),
            ));
        }
        crate::tools::handlers::pins::register(&mut registry, false);
        if crate::tools::handlers::public_page::available(turn) {
            registry.add(crate::tools::handlers::public_page::Reader::Open);
            registry.add(crate::tools::handlers::public_page::Reader::Read);
        }
        for tool in [
            FileTool::List,
            FileTool::Request,
            FileTool::Install,
            FileTool::Exec,
            FileTool::Read,
            FileTool::Save,
        ] {
            registry.add_with_exposure(tool, ToolExposure::DirectModelOnly);
        }
    }
    super::assemble_tool_router(
        turn,
        model,
        registry,
        Vec::new(),
        super::ToolMode::Direct,
        BTreeMap::new(),
        None,
    )
}

#[derive(Clone, Copy)]
enum FileTool {
    List,
    Request,
    Install,
    Exec,
    Read,
    Save,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    paths: Vec<Suggestion>,
}

// Admission is all-or-nothing. An external constraint incompatible with
// this executor must not turn a reported write grant into a read-only mount.
fn admits_view(step: &StepContext) -> bool {
    let config = &step.turn.config;
    let requirements = config.config_layer_stack.requirements();
    let policy = step
        .turn
        .permission_profile_for_environments(&step.environments)
        .file_system_sandbox_policy();
    if !policy.has_full_disk_read_access()
        || matches!(
            step.settings.approval_policy(),
            AskForApproval::UnlessTrusted
        )
        || requirements.auto_review_required_for_model(&step.settings.model_info.slug)
        || step.turn.strict_auto_review_enabled()
    {
        return false;
    }
    if let Some(batch) = codex_host_access::batch() {
        return matches!(batch, codex_host_access::Batch::Files(files)
            if !files.writable() || policy.has_full_disk_write_access());
    }
    let permissions = &config.permissions;
    config
        .config_layer_stack
        .requirements_toml()
        .allowed_permission_profiles
        .is_none()
        && permissions.active_permission_profile().is_none_or(|p| {
            p.extends.is_none() && crate::config::is_builtin_permission_profile_name(&p.id)
        })
        && permissions
            .permission_profile_state()
            .constrained_profile()
            .is_none()
        && permissions
            .can_set_permission_profile(&PermissionProfile::Disabled)
            .is_ok()
        && requirements
            .approvals_reviewer
            .can_set(&codex_protocol::config_types::ApprovalsReviewer::User)
            .is_ok()
}

impl FileTool {
    const fn name(self) -> &'static str {
        match self {
            Self::List => "list_access",
            Self::Request => "request_file_access",
            Self::Install => "apply_system_changes",
            Self::Exec => "host_exec",
            Self::Read => "read_file",
            Self::Save => "save_file",
        }
    }

    async fn run(self, invocation: &ToolInvocation) -> Result<Value, FunctionCallError> {
        let ToolPayload::Function { arguments } = &invocation.payload else {
            return Err(fault("Expected JSON arguments."));
        };
        if !admits_view(&invocation.step_context) {
            return Err(fault("This policy does not allow the Host file view."));
        }
        let family = codex_host_access::family(&invocation.session.thread_id().to_string())
            .map_err(|_| fault("No active Host family."))?;
        match self {
            Self::List => {
                return tokio::task::spawn_blocking(move || family.handles())
                    .await
                    .map_err(|_| fault("File table unavailable."))?
                    .map(|files| json!(files))
                    .map_err(|_| fault("File table unavailable."));
            }
            Self::Request | Self::Install => {
                let reply = if matches!(self, Self::Install) {
                    if !serde_json::from_str::<serde_json::Map<String, Value>>(arguments)
                        .is_ok_and(|obj| obj.is_empty())
                    {
                        return Err(fault("apply_system_changes takes no arguments."));
                    }
                    family
                        .request_install()
                        .map_err(|_| fault("No staged changes, or a review is already pending."))?
                } else {
                    let request: Request = serde_json::from_str(arguments)
                        .map_err(|_| fault("Each item needs a desktop path and reason. Ask in chat if the path is unknown."))?;
                    family.request(request.paths)
                        .map_err(|_| fault("Request pending or invalid. Give 1–16 distinct absolute desktop paths with reasons. Ask in chat if unknown."))?
                };
                return reply
                    .answer()
                    .await
                    .map(|decision| json!(decision))
                    .map_err(|_| fault("File request cancelled."));
            }
            Self::Exec | Self::Read | Self::Save => {}
        }
        let parse = || fault("Invalid arguments for this Host tool.");
        let action = match self {
            Self::Read => Action::Read(serde_json::from_str(arguments).map_err(|_| parse())?),
            Self::Save => Action::Save(serde_json::from_str(arguments).map_err(|_| parse())?),
            Self::Exec => Action::Exec(serde_json::from_str(arguments).map_err(|_| parse())?),
            Self::List | Self::Request | Self::Install => return Err(parse()),
        };
        let outcome = tokio::time::timeout(Duration::from_secs(120), family.run(action))
            .await.map_err(|_| fault("Host action exceeded two minutes."))?
            .map_err(|error| if let Some(failure) = error.downcast_ref::<codex_host_access::CopyFailure>() {
                fault(&failure.to_string())
            } else if codex_host_access::batch().is_some() {
                fault("Cannot prepare the fixed file view. Check the granted paths and mounts.")
            } else {
                fault("Cannot prepare this view. Ask the user to check /access for changed files or mounts.")
            })?;
        Ok(json!(outcome))
    }
}

impl ToolExecutor<ToolInvocation> for FileTool {
    fn tool_name(&self) -> ToolName {
        ToolName::plain(self.name())
    }

    fn spec(&self) -> ToolSpec {
        let path = || JsonSchema::string(Some("Path inside /files or /work".into()));
        let (description, fields, required) = match self {
            Self::List => (
                "List family grants. An unavailable entry shows the saved mode and reason, not a mounted path.",
                BTreeMap::new(),
                vec![],
            ),
            Self::Exec => (
                "Run Bash in private /work with the current file grants. Foreground only; 120s, 64 KiB output. Python 3 (stdlib) and basic Unix tools; no network.",
                BTreeMap::from([("command".into(), JsonSchema::string(None))]),
                vec!["command".into()],
            ),
            Self::Read => (
                "Read a file in the current view (up to 64 KiB).",
                BTreeMap::from([(
                    "path".into(),
                    JsonSchema::string(Some(
                        if codex_config::land_access::instructions::desktop().is_some() {
                            "Path inside /files, /work or /instructions (read only)"
                        } else {
                            "Path inside /files or /work"
                        }
                        .into(),
                    )),
                )]),
                vec!["path".into()],
            ),
            Self::Save => (
                "Write UTF-8 text in place; the file must be writable. Overwrites the entire file.",
                BTreeMap::from([
                    ("path".into(), path()),
                    ("text".into(), JsonSchema::string(None)),
                ]),
                vec!["path".into(), "text".into()],
            ),
            Self::Install => (
                "Submit all staged root file edits together for diff review and authentication. Only an installed result means the originals changed.",
                BTreeMap::new(),
                vec![],
            ),
            Self::Request => {
                let row = JsonSchema::object(
                    BTreeMap::from([
                        (
                            "reason".into(),
                            JsonSchema::string(Some("What you need and why".into())),
                        ),
                        (
                            "path".into(),
                            JsonSchema::string(Some(
                                "Absolute desktop path, before the /files prefix. Ask in chat if unknown.".into(),
                            )),
                        ),
                        (
                            "access".into(),
                            JsonSchema::string_enum(vec![json!("ls"),json!("r"),json!("rw"),json!("create")], Some(
                                "ls: immediate names and types only (no mount); r: read; rw: edit (default); create: stage a new file in an existing directory (requires admin).".into(),
                            )),
                        ),
                        (
                            "admin".into(),
                            JsonSchema::boolean(Some(
                                "Snapshot as root. ls for directories; r/rw for existing text files; create for a new one. UTF-8, 64 KiB max. Review staged edits with apply_system_changes.".into(),
                            )),
                        ),
                    ]),
                    Some(vec!["path".into(), "reason".into()]),
                    Some(false.into()),
                );
                (
                    "Request 1–16 desktop paths. Returns the decision, note, grants under /files or listing entries, substitutions and per-path errors. Snapshots last for this Host window. Use list_access for current grants.",
                    BTreeMap::from([("paths".into(), JsonSchema::array(row, None))]),
                    vec!["paths".into()],
                )
            }
        };
        ToolSpec::Function(ResponsesApiTool {
            name: self.name().into(),
            description: description.into(),
            strict: false,
            defer_loading: None,
            parameters: JsonSchema::object(fields, Some(required), Some(false.into())),
            output_schema: None,
        })
    }

    fn handle(&self, invocation: ToolInvocation) -> ToolExecutorFuture<'_> {
        Box::pin(async move {
            let output = tokio::select! {
                biased;
                () = invocation.cancellation_token.cancelled() => return Err(fault("Cancelled.")),
                result = self.run(&invocation) => result?,
            };
            Ok(Box::new(JsonToolOutput::new(output)) as Box<dyn codex_tools::ToolOutput>)
        })
    }
}

impl CoreToolRuntime for FileTool {}

fn fault(message: &str) -> FunctionCallError {
    FunctionCallError::RespondToModel(message.into())
}
