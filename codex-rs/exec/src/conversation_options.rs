//! Conversation settings shared by the headless exec and review commands.

use crate::Cli;
use codex_config::TomlValue;
use codex_protocol::openai_models::ReasoningEffort;
use crate::Command;

#[derive(clap::Args, Debug, Default)]
pub struct ConversationOptions {
    /// Set the reasoning summary in local exec and review. On resume, replaces the saved summary.
    #[arg(long, global = true, value_parser = ["auto", "concise", "detailed", "none"])]
    pub(crate) reasoning_summary: Option<String>,

    /// Set response detail for supported models in local exec and review.
    #[arg(long, global = true, value_parser = ["low", "medium", "high"])]
    verbosity: Option<String>,

    /// Reasoning effort for the conversation (for example, high).
    #[arg(long, value_name = "LEVEL", global = true)]
    pub(crate) effort: Option<ReasoningEffort>,
}

#[derive(clap::Args, Debug, Default)]
pub(crate) struct NewConversationOptions {
    /// Request a service tier for a new local prompt, fork, or review (e.g. fast or flex).
    #[arg(long, value_name = "TIER", value_parser = clap::builder::NonEmptyStringValueParser::new())]
    service_tier: Option<String>,
}

#[derive(clap::Args, Debug, Default)]
pub(crate) struct MemoryOptions {
    /// Read saved memories for a new local prompt or review when memories are enabled.
    #[arg(long, overrides_with_all = ["read_memories", "no_read_memories"])]
    read_memories: bool,

    /// Skip reading saved memories for a new local prompt or review.
    #[arg(long, overrides_with_all = ["read_memories", "no_read_memories"])]
    no_read_memories: bool,
}

impl MemoryOptions {
    fn preference(&self) -> Option<bool> {
        (self.read_memories || self.no_read_memories).then_some(self.read_memories)
    }
}

impl Cli {
    pub(crate) fn set_string(&mut self, key: &str, value: Option<String>) {
        if let Some(value) = value {
            self.config_overrides.raw_overrides.push(format!("{key}={}", TomlValue::String(value)));
        }
    }

    pub(crate) fn apply_conversation_options(&mut self) -> anyhow::Result<Option<bool>> {
        let (child, memory) = match &self.command {
            Command::Run(args) => (Some(&args.new_conversation), Some(&args.memory)),
            Command::Review(args) => (Some(&args.new_conversation), Some(&args.memory)),
            Command::Resume(_) => (None, None),
            Command::Fork(args) => {
                anyhow::ensure!(args.prompt.is_some() || self.conversation.verbosity.is_none(),
                    "--verbosity requires a prompt when forking");
                (Some(&args.new_conversation), None)
            }
        };
        anyhow::ensure!(child.is_some() || self.new_conversation.service_tier.is_none(),
            "--service-tier requires a new local prompt, fork, or review");
        anyhow::ensure!(memory.is_some() || self.memory.preference().is_none(),
            "--read-memories and --no-read-memories require a fresh local prompt or review");
        let tier = child.and_then(|opts| opts.service_tier.clone())
            .or_else(|| self.new_conversation.service_tier.clone());
        let use_memories = memory.and_then(MemoryOptions::preference).or_else(|| self.memory.preference());
        self.set_string("service_tier", tier);
        self.set_string("model_verbosity", self.conversation.verbosity.clone());
        self.set_string("model_reasoning_summary", self.conversation.reasoning_summary.clone());
        self.set_string("model_reasoning_effort", self.conversation.effort.as_ref().map(ToString::to_string));
        Ok(use_memories)
    }
}
