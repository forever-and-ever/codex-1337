//! A ceiling on tool selection and construction, independent of session identity.
//! This policy only restricts tools; permission and approval checks still apply.

use std::sync::Arc;

use codex_protocol::protocol::SessionSource;

use crate::ExtensionData;

mod selection;
pub use selection::ToolPolicy;
pub use selection::ToolSources;

/// Host callback returning an optional restriction for the current model step.
/// The arguments are the current configuration, session source, and session store.
/// Hosts own policy selection and may retain stable decisions in the session store.
/// Read live conditions without consuming them: warmup and sampling can each call
/// this provider. Core intersects every returned policy with the startup ceiling.
pub type HostToolPolicy<C> =
    dyn Fn(&C, &SessionSource, &ExtensionData) -> Option<ToolRestriction> + Send + Sync;

/// How to enforce an additional host restriction for one model step.
#[derive(Clone, Debug)]
pub enum ToolRestriction {
    /// Hide and disable tools outside the policy.
    Remove(Arc<ToolPolicy>),
}

impl Default for ToolPolicy {
    fn default() -> Self {
        Self {
            allowed_tools: None,
            sources: ToolSources::All,
            require_managed_sandbox: false,
            require_unified_exec: false,
            expose_additional_permissions: true,
        }
    }
}
