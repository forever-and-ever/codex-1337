//! Assembles multi-agent role instructions from selected text and runtime capabilities.
//! The segment owns rendering and attribution; consumers select and capture its inputs.

use crate::without_update_plan_instructions;
use codex_context_fragments::ContextualUserFragment;
use codex_protocol::models::ContentItem;
use codex_protocol::models::ContentItemKind;
use codex_protocol::models::input_text;

const DEFAULT_MULTI_AGENT_V2_MODEL_OVERRIDE_USAGE_HINT_TEXT: &str = "Full-history forks (`fork_turns` omitted or `\"all\"`) inherit the parent model and reasoning effort and do not accept overrides. Only set `model` or `reasoning_effort` when explicitly requested by the user, applicable `AGENTS.md` instructions, or skill instructions; when doing so, set `fork_turns` to `\"none\"`.";
const DEFAULT_MULTI_AGENT_V2_WAIT_AGENT_USAGE_HINT_TEXT: &str =
    "Let `wait_agent` block; do not poll.";
const DEFAULT_MULTI_AGENT_V2_DIRECT_USAGE_HINT_TEXT: &str = "Agent-control tools cannot be called from inside `exec`. Call `spawn_agent`, `send_message`, `followup_task`, `wait_agent`, `interrupt_agent`, and `list_agents` directly using the exact exposed names in their tool definitions. They are intentionally absent from the JavaScript `tools.*` namespace. Tools available inside `exec` are listed in `ALL_TOOLS` and accessed through `tools.*`.";
const DEFAULT_MULTI_AGENT_V2_CODE_MODE_USAGE_HINT_TEXT: &str = "When `exec` is available, non-blocking agent-control tools can also be called inside it through `tools.*` (listed in `ALL_TOOLS`); batch them with other calls.";
const DEFAULT_MULTI_AGENT_V2_SHARED_USAGE_HINT_TEXT: &str =
    "Agents share a working directory and see each other's edits.\n";

/// Multi-agent role text and the captured capabilities used to render its context segment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MultiAgentRoleInstructions {
    /// Complete role body.
    Configured(String),
    /// Selected catalog or bundled text, composed with captured runtime guidance.
    Composed {
        base: String,
        omit_update_plan_instructions: bool,
        max_concurrency: usize,
        config_tools_enabled: bool,
        wait_agent_enabled: bool,
        agent_tools_in_code_mode: bool,
        expose_model_overrides: bool,
    },
}

impl MultiAgentRoleInstructions {
    /// Content classification shared by role producers and inherited-history filtering.
    pub const KIND: &str = "multi_agent.role_instructions";

    pub fn concurrency_only(max_concurrency: usize, config_tools_enabled: bool) -> Self {
        Self::Configured(concurrency_guidance(max_concurrency, config_tools_enabled))
    }
}

impl ContextualUserFragment for MultiAgentRoleInstructions {
    fn content_kind(&self) -> ContentItemKind {
        ContentItemKind(Self::KIND.to_string())
    }

    fn role(&self) -> &'static str {
        "developer"
    }

    fn markers(&self) -> (&'static str, &'static str) {
        match self {
            Self::Configured(text) if Self::matches_text(text) => ("", ""),
            Self::Configured(_) | Self::Composed { .. } => Self::type_markers(),
        }
    }

    fn type_markers() -> (&'static str, &'static str) {
        ("<multi_agent_role>", "</multi_agent_role>")
    }

    fn body(&self) -> ContentItem {
        input_text(match self {
            Self::Configured(text) => text.clone(),
            Self::Composed {
                base,
                omit_update_plan_instructions,
                max_concurrency,
                config_tools_enabled,
                wait_agent_enabled,
                agent_tools_in_code_mode,
                expose_model_overrides,
            } => {
                let base = if *omit_update_plan_instructions {
                    without_update_plan_instructions(base)
                } else {
                    base.clone()
                };
                let wait_agent_guidance = if *wait_agent_enabled {
                    format!("{DEFAULT_MULTI_AGENT_V2_WAIT_AGENT_USAGE_HINT_TEXT}\n\n")
                } else {
                    String::new()
                };
                let shared = DEFAULT_MULTI_AGENT_V2_SHARED_USAGE_HINT_TEXT;
                let concurrency = concurrency_guidance(*max_concurrency, *config_tools_enabled);
                let exposure = if *agent_tools_in_code_mode {
                    DEFAULT_MULTI_AGENT_V2_CODE_MODE_USAGE_HINT_TEXT
                } else {
                    DEFAULT_MULTI_AGENT_V2_DIRECT_USAGE_HINT_TEXT
                };
                let direct_wait = if *agent_tools_in_code_mode && *wait_agent_enabled {
                    " Call `wait_agent` directly, never inside `exec`. To wait after a send or spawn, put `fence({})` between `exec` and `wait_agent` in the same response."
                } else {
                    ""
                };
                let mut text = format!(
                    "{base}\n{exposure}{direct_wait}\n\n{shared}\n{wait_agent_guidance}{concurrency}"
                );
                if *expose_model_overrides {
                    text.push_str("\n\n");
                    text.push_str(DEFAULT_MULTI_AGENT_V2_MODEL_OVERRIDE_USAGE_HINT_TEXT);
                }
                text
            }
        })
    }
}

fn concurrency_guidance(max_concurrency: usize, config_tools_enabled: bool) -> String {
    let mut text = format!("{max_concurrency} available concurrency slots, including yours.");
    if config_tools_enabled {
        text.push_str(" The limit is configurable; consult the match-settings-to-the-task skill if the task needs more slots.");
    }
    text
}

#[cfg(test)]
#[path = "multi_agent_instructions_tests.rs"]
mod tests;
