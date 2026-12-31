//! The desktop accepts a closed input language. In particular, an option
//! added to ordinary exec never becomes a way to configure the Host.
use std::path::PathBuf;

use anyhow::Result;
use anyhow::ensure;
use clap::Parser;
use codex_host_access::Batch;
use codex_utils_cli::CliConfigOverrides;
use codex_utils_cli::SandboxModeCliArg;

use crate::Cli;
use crate::Command;

#[cfg(test)]
mod tests;

#[derive(Parser)]
#[command(
    bin_name = "codex exec run",
    about = "Run one ChatGPT job. No tools unless you choose search or share files."
)]
pub struct HostBatch {
    /// Allow public search only.
    #[arg(long, requires = "output_schema", conflicts_with_all = ["read", "write"])]
    web_search_only: bool,

    /// Share a read-only file or directory at /files/NAME. Repeat for more.
    #[arg(long, value_name = "NAME=PATH")]
    read: Vec<String>,

    /// Share a writable file or directory at /files/NAME. Repeat for more.
    #[arg(long, value_name = "NAME=PATH")]
    write: Vec<String>,

    /// Model name.
    #[arg(short, long)]
    model: Option<String>,

    #[arg(
        short,
        long,
        value_name = "KEY=VALUE",
        help = "Set model_reasoning_effort or service_tier"
    )]
    config: Vec<String>,

    /// Require a final answer matching this JSON schema.
    #[arg(long, value_name = "FILE")]
    output_schema: Option<PathBuf>,

    /// Write the final answer to this file.
    #[arg(short = 'o', long, value_name = "FILE")]
    output_last_message: Option<PathBuf>,

    /// Print JSON Lines events.
    #[arg(long)]
    json: bool,

    #[arg(long = "skip-git-repo-check", hide = true)]
    _skip_git_repo_check: bool,

    /// Omit or use - to read stdin.
    prompt: Option<String>,
}

impl HostBatch {
    pub fn prepare(self) -> Result<Cli> {
        let home = crate::find_codex_home()?;
        let mut cli = Cli::try_parse_from(["codex-exec", "run"])?;
        let Command::Run(run) = &mut cli.command else {
            anyhow::bail!("Expected a new run.");
        };
        run.prompt = self.prompt;
        run.web_search_only = self.web_search_only;
        cli.shared.model = self.model;
        cli.shared.cwd = Some("/".into());
        cli.skip_git_repo_check = true;
        cli.json = self.json;
        cli.output_schema = self.output_schema;
        cli.last_message_file = self.output_last_message;

        let config = CliConfigOverrides {
            raw_overrides: self.config,
        };
        for (key, value) in config.parse_overrides().map_err(anyhow::Error::msg)? {
            match (key.as_str(), value.as_str()) {
                ("model_reasoning_effort" | "service_tier", Some(setting)) => {
                    cli.set_string(&key, Some(setting.to_owned()));
                }
                // Accept existing review callers. Neither argument selects a login.
                ("model_provider", Some("openai"))
                | ("cli_auth_credentials_store", Some("auto" | "file")) => {}
                _ => anyhow::bail!("Unsupported Host batch setting: {key}"),
            }
        }
        cli.config_overrides.raw_overrides.extend(
            [
                "model_provider=\"openai\"",
                "cli_auth_credentials_store=\"file\"",
                "approval_policy=\"never\"",
                "features.code_mode_host=false",
                "suppress_unstable_features_warning=true",
            ]
            .map(str::to_owned),
        );

        if !self.web_search_only {
            cli.set_string("web_search", Some("disabled".to_owned()));
        }
        let batch = if !self.read.is_empty() || !self.write.is_empty() {
            ensure!(
                std::env::var_os("CODEX_DISABLE_TOOLS").is_none(),
                "File tools are disabled."
            );
            Batch::files(&home, &self.read, &self.write)?
        } else if self.web_search_only {
            Batch::Search
        } else {
            Batch::Text
        };
        cli.shared.sandbox_mode = Some(match &batch {
            Batch::Files(files) if files.writable() => SandboxModeCliArg::DangerFullAccess,
            _ => SandboxModeCliArg::ReadOnly,
        });
        batch.install(&home)?;
        Ok(cli)
    }
}
