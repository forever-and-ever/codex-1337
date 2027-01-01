//! Deliberate desktop actions. No failure in the file view leads here.
use std::collections::BTreeMap;
use std::collections::HashMap;
use std::env;
use std::io;
use std::path::Path;
use std::time::Duration;

use codex_host_access::Outcome;
use codex_install_context::host_session;
use codex_install_context::host_session::Operator;
use codex_protocol::protocol::AskForApproval;
use codex_protocol::protocol::SessionSource;
use codex_tools::FunctionCallError;
use codex_tools::JsonSchema;
use codex_tools::JsonToolOutput;
use codex_tools::ResponsesApiTool;
use codex_tools::ToolExecutor;
use codex_tools::ToolExecutorFuture;
use codex_tools::ToolExposure;
use codex_tools::ToolName;
use codex_tools::ToolOutput;
use codex_tools::ToolSpec;
use codex_utils_pty::SpawnedProcess;
use codex_utils_pty::spawn_pipe_process_no_stdin;
use serde::Deserialize;
use serde_json::json;
use tokio::time::timeout;

use super::admits_view;
use super::fault;
use crate::session::turn_context::TurnContext;
use crate::tools::context::ToolCallSource;
use crate::tools::context::ToolInvocation;
use crate::tools::context::ToolPayload;
use crate::tools::registry::CoreToolRuntime;
use crate::tools::registry::ToolRegistry;

const LIMIT: usize = 64 * 1024;
const DEADLINE: Duration = Duration::from_secs(120);

#[derive(Clone, Copy)]
enum Action {
    Login,
    Sudo,
}

struct DesktopTool {
    operator: &'static Operator,
    action: Action,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    argv: Vec<String>,
    reason: String,
}

fn admitted(turn: &TurnContext, operator: &Operator) -> bool {
    let config = &turn.config;
    let requirements = config.config_layer_stack.requirements();
    matches!(turn.session_source, SessionSource::Cli)
        && turn.parent_thread_id.is_none()
        && !turn.root_capabilities_restricted
        && config.codex_home.as_path() == operator.profile()
        && config.sqlite.home() == operator.profile()
        && requirements.exec_policy.is_none()
        && requirements.network.is_none()
        && config.permissions.network.is_none()
        && config
            .permissions
            .approval_policy
            .can_set(&AskForApproval::Never)
            .is_ok()
        && requirements
            .allow_local
            .as_ref()
            .is_none_or(|rule| rule.value)
}

pub(super) fn register(registry: &mut ToolRegistry, turn: &TurnContext) {
    if let Some(operator) = host_session::operator().filter(|operator| admitted(turn, operator)) {
        for action in [Action::Login, Action::Sudo] {
            registry.add_with_exposure(
                DesktopTool { operator, action },
                ToolExposure::DirectModelOnly,
            );
        }
    }
}

impl DesktopTool {
    fn name(&self) -> &'static str {
        match self.action {
            Action::Login => "operator_exec",
            Action::Sudo => "operator_sudo",
        }
    }

    async fn run(&self, invocation: &ToolInvocation) -> Result<Outcome, FunctionCallError> {
        let step = &invocation.step_context;
        if invocation.source != ToolCallSource::Direct
            || !admitted(&step.turn, self.operator)
            || !admits_view(step)
        {
            return Err(fault(
                "Desktop administration is unavailable for this action.",
            ));
        }
        let ToolPayload::Function { arguments } = &invocation.payload else {
            return Err(fault("Expected desktop command arguments."));
        };
        let request: Request = serde_json::from_str(arguments)
            .map_err(|_| fault("Supply argv and a reason for the desktop command."))?;
        let home = self.operator.home();
        let (program, args) = self.action.command(home, request)?;
        let env = environment(home)?;
        let process = spawn_pipe_process_no_stdin(program, &args, Path::new("/"), &env, &None, &[])
            .await
            .map_err(|_| fault("Could not start the desktop command."))?;
        capture(process)
            .await
            .map_err(|_| fault("Desktop command result unavailable. Check before retrying."))
    }
}

impl Action {
    fn command(
        self,
        home: &Path,
        request: Request,
    ) -> Result<(&'static str, Vec<String>), FunctionCallError> {
        let Request { argv, reason } = request;
        let Some(program) = argv.first() else {
            return Err(fault("Expected a nonempty argv."));
        };
        if program.is_empty()
            || argv.iter().any(|arg| arg.contains('\0'))
            || reason.trim().is_empty()
            || reason.chars().any(char::is_control)
        {
            return Err(fault("Give an executable and a single-line reason."));
        }
        let (program, mut args) = match self {
            // The ordinary route does not use a cached sudo timestamp or a terminal.
            Self::Login => (
                "/usr/bin/setpriv",
                vec!["--no-new-privs".to_owned(), "--".to_owned()],
            ),
            Self::Sudo => {
                if !Path::new(program).is_absolute() {
                    return Err(fault("Use an absolute executable path for sudo."));
                }
                // The desktop's installed approval helper owns the exact-argv
                // display, fresh authentication and one-shot execution together.
                let bridge = home.join(".codex/skills/ask-for-sudo/scripts/approval.py");
                let path = bridge
                    .to_str()
                    .ok_or_else(|| fault("Invalid approval helper path."))?;
                (
                    "/usr/bin/python3",
                    vec![
                        "-ISB".into(),
                        path.into(),
                        "direct".into(),
                        "root".into(),
                        reason,
                    ],
                )
            }
        };
        args.extend(argv);
        Ok((program, args))
    }
}

fn environment(home: &Path) -> Result<HashMap<String, String>, FunctionCallError> {
    let mut env = HashMap::from([
        (
            "HOME".into(),
            home.to_str()
                .ok_or_else(|| fault("Invalid login home."))?
                .to_owned(),
        ),
        ("PATH".into(), "/usr/local/bin:/usr/bin:/bin".into()),
        ("LANG".into(), "C.UTF-8".into()),
    ]);
    for key in [
        "USER",
        "LOGNAME",
        "XDG_RUNTIME_DIR",
        "DBUS_SESSION_BUS_ADDRESS",
        "DISPLAY",
        "WAYLAND_DISPLAY",
        "XAUTHORITY",
        "SSH_AUTH_SOCK",
    ] {
        if let Ok(value) = env::var(key) {
            env.insert(key.to_owned(), value);
        }
    }
    Ok(env)
}

async fn capture(process: SpawnedProcess) -> io::Result<Outcome> {
    let SpawnedProcess {
        session: _session,
        mut stdout_rx,
        mut stderr_rx,
        exit_rx,
    } = process;
    let mut bytes = Vec::new();
    let mut truncated = false;
    loop {
        let chunk = tokio::select! {
            Some(chunk) = stdout_rx.recv() => chunk,
            Some(chunk) = stderr_rx.recv() => chunk,
            else => break,
        };
        let take = chunk.len().min(LIMIT - bytes.len());
        bytes.extend_from_slice(&chunk[..take]);
        truncated |= take < chunk.len();
    }
    Ok(Outcome {
        output: String::from_utf8_lossy(&bytes).into_owned(),
        exit_code: Some(exit_rx.await.map_err(io::Error::other)?),
        truncated,
    })
}

impl ToolExecutor<ToolInvocation> for DesktopTool {
    fn tool_name(&self) -> ToolName {
        ToolName::plain(self.name())
    }

    fn spec(&self) -> ToolSpec {
        let description = match self.action {
            Action::Login => {
                "For explicit desktop administration only. Runs as the login user outside /access, with SSH, network and devices. Use host_exec for ordinary work. Never retry a denied file operation here."
            }
            Action::Sudo => {
                "Request fresh graphical approval of one local administrator command outside /access. Use an absolute executable path. Never ask for a password."
            }
        };
        let fields = BTreeMap::from([
            ("argv".into(), JsonSchema::array(JsonSchema::string(None), Some("Executable and arguments, no shell expansion. Starts in /; no stdin. 120s. Up to 64 KiB of output enters this chat.".into()))),
            ("reason".into(), JsonSchema::string(Some("Why this task needs desktop administration".into()))),
        ]);
        ToolSpec::Function(ResponsesApiTool {
            name: self.name().into(),
            description: description.into(),
            strict: false,
            defer_loading: None,
            parameters: JsonSchema::object(
                fields,
                Some(vec!["argv".into(), "reason".into()]),
                Some(false.into()),
            ),
            output_schema: None,
        })
    }

    fn handle(&self, invocation: ToolInvocation) -> ToolExecutorFuture<'_> {
        Box::pin(async move {
            let result = tokio::select! {
                biased;
                () = invocation.cancellation_token.cancelled() => return Err(fault("Cancelled. Check before retrying.")),
                result = timeout(DEADLINE, self.run(&invocation)) => result
                    .map_err(|_| fault("Desktop command timed out. Check before retrying."))??,
            };
            Ok(Box::new(JsonToolOutput::new(json!(result))) as Box<dyn ToolOutput>)
        })
    }
}

impl CoreToolRuntime for DesktopTool {}
