//! Requested defaults for a new local exec thread.

use crate::cli::Cli;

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

impl Cli {
    pub(crate) fn apply_launch_flags(&mut self) -> anyhow::Result<()> {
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
