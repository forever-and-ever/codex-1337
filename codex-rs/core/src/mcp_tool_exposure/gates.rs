use std::collections::BTreeSet;
use std::sync::Arc;

use arc_swap::ArcSwapOption;
use codex_extension_api::ExtensionData;

use crate::config::Config;
use crate::function_tool::FunctionCallError;
use crate::session::session::Session;
use crate::session::skill_tool_gates::eligible_skills;
use crate::session::skill_tool_gates::eligible_skills_for_config;
use crate::session::skill_tool_gates::eligible_skills_for_step;
use crate::session::step_context::StepContext;
use crate::session::turn_context::TurnContext;
use crate::tools::context::ToolInvocation;
use crate::tools::registry::CoreToolRuntime;
use crate::tools::registry::RegisteredTool;

/// The gate-relevant projection of the latest accepted session configuration.
pub(crate) struct LiveToolGates(ArcSwapOption<Config>);

impl LiveToolGates {
    pub(crate) fn new(config: &Arc<Config>) -> Self {
        Self(ArcSwapOption::new(gated_config(config)))
    }

    // Called at the session's configuration publication seam, under its state lock.
    pub(crate) fn publish(&self, config: &Arc<Config>) {
        self.0.store(gated_config(config));
    }

    pub(crate) fn config(&self) -> Option<Arc<Config>> {
        self.0.load_full()
    }
}

fn gated_config(config: &Arc<Config>) -> Option<Arc<Config>> {
    (!config.tool_gates.is_empty()).then(|| Arc::clone(config))
}

pub(crate) struct StepToolGates {
    config: Arc<Config>,
    eligible: BTreeSet<String>,
}

impl StepToolGates {
    pub(crate) async fn capture(
        session: &Session,
        turn: &TurnContext,
        step_store: &ExtensionData,
    ) -> Option<Self> {
        let config = session.services.live_tool_gates.config()?;
        let eligible = eligible_skills_for_step(session, turn, step_store, &config).await;
        Some(Self { config, eligible })
    }

    pub(super) fn allows(&self, server: &str, method: &str) -> bool {
        self.config
            .tool_gates
            .allows(server, method, &self.eligible)
    }
}

pub(crate) async fn changed_since_capture(session: &Session, step: &StepContext) -> bool {
    match (
        step.tool_router.mcp_gate_snapshot(),
        StepToolGates::capture(session, &step.turn, &step.extension_data).await,
    ) {
        (None, None) => false,
        (Some(issued), Some(current)) => {
            !Arc::ptr_eq(&issued.config, &current.config) || issued.eligible != current.eligible
        }
        _ => true,
    }
}

pub(crate) async fn allows_invocation(invocation: &ToolInvocation, tool: &RegisteredTool) -> bool {
    let Some(info) = tool.runtime.mcp_tool_info() else {
        return true;
    };
    admit_step_method(
        &invocation.session,
        &invocation.step_context,
        info.server_name(),
        &info.tool.name,
    )
    .await
    .is_ok()
}

pub(crate) fn can_wait_for_readiness(
    session: &Session,
    step: &StepContext,
    runtime: &dyn CoreToolRuntime,
) -> bool {
    let Some(info) = runtime.mcp_tool_info() else {
        return true;
    };
    let current = session.services.live_tool_gates.0.load();
    let Some(current) = &*current else {
        return true;
    };
    // A stale step must reach the registry's live check before starting a newly gated server.
    current
        .tool_gates
        .required_skills(info.server_name(), &info.tool.name)
        .is_none()
        || step.tool_router.mcp_gate_snapshot().is_some_and(|issued| {
            Arc::ptr_eq(&issued.config, current)
                && issued.allows(info.server_name(), &info.tool.name)
        })
}

pub(crate) async fn admit_step_method<'a>(
    session: &Session,
    issuing_step: &StepContext,
    server: &'a str,
    method: &'a str,
) -> Result<McpGateAdmission<'a>, FunctionCallError> {
    let issued = issuing_step.tool_router.mcp_gate_snapshot();
    if issued.is_some_and(|issued| !issued.allows(server, method)) {
        return Err(unavailable(server, method));
    }
    let config = session.services.live_tool_gates.config();
    let issued_under_current_config = issued
        .zip(config.as_ref())
        .is_some_and(|(issued, current)| Arc::ptr_eq(&issued.config, current));
    if !issued_under_current_config
        && !allows_method(
            session,
            Some(issuing_step),
            config.as_deref(),
            server,
            method,
        )
        .await
    {
        return Err(unavailable(server, method));
    }
    let admission = McpGateAdmission {
        config,
        server,
        method,
    };
    admission.authorize_handoff(session)?;
    Ok(admission)
}

fn unavailable(server: &str, method: &str) -> FunctionCallError {
    FunctionCallError::RespondToModel(format!("MCP tool `{server}/{method}` is unavailable"))
}

pub(crate) struct McpGateAdmission<'a> {
    config: Option<Arc<Config>>,
    server: &'a str,
    method: &'a str,
}

impl McpGateAdmission<'_> {
    pub(crate) fn authorize_handoff(&self, session: &Session) -> Result<(), FunctionCallError> {
        let current = session.services.live_tool_gates.0.load();
        if let Some(current) = &*current
            && current
                .tool_gates
                .required_skills(self.server, self.method)
                .is_some()
            && !self
                .config
                .as_ref()
                .is_some_and(|checked| Arc::ptr_eq(checked, current))
        {
            return Err(unavailable(self.server, self.method));
        }
        Ok(())
    }
}

pub(crate) async fn allows_turn_method(
    session: &Session,
    turn: &TurnContext,
    server: &str,
    method: &str,
) -> bool {
    let gates = &turn.config.tool_gates;
    if let Some(required) = gates.required_skills(server, method)
        && required.is_disjoint(&eligible_skills(session, turn).await)
    {
        return false;
    }
    allows_host_method(session, server, method).await
}

async fn allows_method(
    session: &Session,
    step: Option<&StepContext>,
    config: Option<&Config>,
    server: &str,
    method: &str,
) -> bool {
    let Some(config) = config else { return true };
    let Some(required) = config.tool_gates.required_skills(server, method) else {
        return true;
    };
    let eligible = match step {
        Some(step) => {
            eligible_skills_for_step(session, &step.turn, &step.extension_data, config).await
        }
        None => eligible_skills_for_config(session, config).await,
    };
    !required.is_disjoint(&eligible)
}

pub(crate) async fn allows_host_method(session: &Session, server: &str, method: &str) -> bool {
    let config = session.services.live_tool_gates.config();
    allows_method(
        session,
        /*step*/ None,
        config.as_deref(),
        server,
        method,
    )
    .await
}

pub(crate) async fn require_host_method(
    session: &Session,
    server: &str,
    method: &str,
) -> anyhow::Result<()> {
    anyhow::ensure!(
        allows_host_method(session, server, method).await,
        "MCP tool `{server}/{method}` is unavailable"
    );
    Ok(())
}
