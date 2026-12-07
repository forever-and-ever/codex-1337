use super::ToolRouter;
use crate::mcp_tool_exposure::gates::StepToolGates;

impl ToolRouter {
    pub(crate) fn with_mcp_gate_snapshot(mut self, snapshot: Option<StepToolGates>) -> Self {
        self.mcp_gate_snapshot = snapshot;
        self
    }

    pub(crate) fn mcp_gate_snapshot(&self) -> Option<&StepToolGates> {
        self.mcp_gate_snapshot.as_ref()
    }
}
