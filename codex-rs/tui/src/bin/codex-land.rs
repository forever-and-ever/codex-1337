//! Terminal-only client. The ordinary CLI and the embedded runtime are not linked.
use codex_arg0::Arg0DispatchPaths;
use std::io;
use std::io::IsTerminal;
use std::path::PathBuf;

use anyhow::ensure;
use clap::Parser;
use clap::ValueEnum;
use codex_app_server_client::land;
use codex_tui::Cli;
use codex_tui::ExitReason;

#[derive(Debug, Clone, Copy, ValueEnum)]
enum View {
    Agents,
    Resume,
}

#[derive(Parser)]
struct Options {
    /// Show only this installation.
    #[arg(long, value_name = "NAME")]
    land: Option<String>,
    /// Start a chat in this absolute directory on the land.
    #[arg(short = 'C', long, conflicts_with = "view")]
    cd: Option<PathBuf>,
    view: Option<View>,
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    match run().await {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("codex-land: {}", error.to_string().escape_default());
            std::process::ExitCode::FAILURE
        }
    }
}

async fn run() -> anyhow::Result<()> {
    let options = Options::parse();
    ensure!(
        io::stdin().is_terminal() && io::stdout().is_terminal(),
        "a terminal is required"
    );
    ensure!(
        std::env::var_os("CODEX_HOME").as_deref()
            == Some(std::ffi::OsStr::new("/operator/profile")),
        "start the installed land controller"
    );
    ensure!(
        options.cd.as_ref().is_none_or(|path| path.is_absolute()),
        "--cd requires an absolute path on the land"
    );
    let endpoint = land::initialize(options.land.as_deref())?;
    let mut cli = Cli::try_parse_from(["codex-land"])?;
    cli.agents_overview = options.view.is_some();
    if !cli.agents_overview {
        cli.cwd = Some(options.cd.unwrap_or_else(|| PathBuf::from("/land/work")));
    }
    let paths = Arg0DispatchPaths {
        codex_self_exe: Some(std::env::current_exe()?),
        ..Default::default()
    };
    let exit = codex_tui::run_main(
        cli,
        paths,
        codex_config::LoaderOverrides::default(),
        Some(endpoint),
    )
    .await?;
    if let ExitReason::Fatal(message) = exit.exit_reason {
        anyhow::bail!("{message}");
    }
    Ok(())
}
