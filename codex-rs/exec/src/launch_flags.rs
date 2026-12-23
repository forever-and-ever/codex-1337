//! Local exec preferences for prompt commands.

use crate::cli::Cli;
use crate::Command;

#[derive(Debug, Default, clap::Args)]
pub(crate) struct ExecLaunchFlags {
    /// Enable subagent tools by default for a new local thread.
    ///
    /// With models that use the legacy tool selection, features.multi_agent=false
    /// can keep the tools disabled.
    #[arg(long, global = true, overrides_with_all = ["subagents", "no_subagents"])]
    subagents: bool,

    /// Disable subagent tools by default for a new local thread.
    ///
    /// The thread can retain this choice on resume and fork. Enabling
    /// features.multi_agent_v2 takes precedence over this preference.
    #[arg(long, global = true, overrides_with_all = ["subagents", "no_subagents"])]
    no_subagents: bool,
}

#[derive(Debug, Default, clap::Args)]
pub(crate) struct PromptOptions {
    /// Select the built-in web search mode for local exec. Full access can promote cached to live.
    #[arg(long, value_name = "MODE", value_parser = ["disabled", "cached", "indexed", "live"])]
    web_search: Option<String>,

    /// Choose the reviewer for on-request or granular approvals in local exec. Resume saves it.
    #[arg(long, value_parser = ["user", "auto-review", "auto_review"])]
    approvals_reviewer: Option<String>,
}

impl Cli {
    fn apply_prompt_options(&mut self) -> anyhow::Result<()> {
        let child = match &self.command {
            Command::Run(args) => Some(&args.prompt_options),
            Command::Resume(args) => Some(&args.prompt_options),
            Command::Fork(args) => Some(&args.prompt_options),
            Command::Review(_) => None,
        };
        let reviewer = child
            .and_then(|options| options.approvals_reviewer.as_deref())
            .or(self.prompt_options.approvals_reviewer.as_deref())
            .map(|reviewer| reviewer.replace('-', "_"));
        let web_search = child
            .and_then(|options| options.web_search.as_ref())
            .or(self.prompt_options.web_search.as_ref())
            .cloned();
        if matches!(self.command, Command::Review(_)) {
            anyhow::ensure!(
                web_search.is_none(),
                "--web-search requires a local exec prompt, resume, or fork"
            );
            anyhow::ensure!(
                reviewer.is_none(),
                "--approvals-reviewer requires a local exec prompt, resume, or fork"
            );
            return Ok(());
        }
        anyhow::ensure!(
            reviewer.is_none() || !self.auto_review,
            "--approvals-reviewer cannot be combined with --approve-for-me"
        );
        if matches!(&self.command, Command::Fork(args) if args.prompt.is_none()) {
            anyhow::ensure!(web_search.is_none(), "--web-search requires a prompt when forking");
        }
        self.set_string("web_search", web_search);
        self.set_string("approvals_reviewer", reviewer);
        Ok(())
    }

    pub(crate) fn apply_launch_flags(&mut self) -> anyhow::Result<()> {
        self.apply_prompt_options()?;
        let requested = self.launch_flags.subagents || self.launch_flags.no_subagents;
        if !matches!(self.command, crate::cli::Command::Run(_)) {
            anyhow::ensure!(
                !requested,
                "--subagents and --no-subagents require a fresh local exec prompt"
            );
            return Ok(());
        }
        if requested {
            self.config_overrides
                .raw_overrides
                .push(format!("agents.enabled={}", self.launch_flags.subagents));
        }
        Ok(())
    }
}
