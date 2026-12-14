//! The roster of nested tools a tool plan presents to the model.

use std::sync::Arc;

use codex_code_mode::RosterEntry;
use codex_code_mode::normalize_code_mode_identifier;
use codex_tools::ToolName;
use codex_tools::code_mode_name_for_tool_name;

use super::ToolRouter;

impl ToolRouter {
    /// A JavaScript name is not a policy key. Resolve it in the issuing step:
    /// two different structured names can normalize to the same member.
    pub(crate) fn nested_member(&self, requested: &ToolName) -> Option<String> {
        let member = normalize_code_mode_identifier(&code_mode_name_for_tool_name(requested));
        self.code_mode_tool_names
            .get(&member)?
            .same_identity(requested)
            .then_some(member)
    }

    pub(crate) fn with_nested_tools(mut self, nested_tools: Vec<RosterEntry>) -> Self {
        self.nested_tools = nested_tools.into();
        self
    }

    pub(crate) fn nested_tools(&self) -> Arc<[RosterEntry]> {
        Arc::clone(&self.nested_tools)
    }
}
