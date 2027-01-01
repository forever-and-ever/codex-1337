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
    /// Print the names accepted by --land, default first.
    ListLands,
}

#[derive(Parser)]
struct Options {
    /// Read a land request on stdin and print a review plan against this roster.
    #[arg(long, value_name = "CONTROLLER_JSON", conflicts_with_all = ["land", "cd", "view"])]
    plan: Option<PathBuf>,
    /// Show only this installation.
    #[arg(long, value_name = "NAME")]
    land: Option<String>,
    /// Start a chat in this absolute directory on the land.
    #[arg(short = 'C', long, conflicts_with = "view")]
    cd: Option<PathBuf>,
    view: Option<View>,
}

/// The service mounts this directory, not the file: an atomic replacement
/// must reach the next config load without restarting a worker.
fn publish_defaults(source: &std::path::Path) -> io::Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::PermissionsExt;

    let directory = std::path::Path::new("/operator/defaults");
    // Two simultaneous starts must not publish the older snapshot last.
    let writer = std::fs::File::open(directory)?;
    writer.lock()?;
    let path = directory.join("config.toml");
    let defaults =
        codex_config::loader::land_preferences::worker_defaults(&std::fs::read_to_string(source)?)?;
    if std::fs::read_to_string(&path).is_ok_and(|current| current == defaults) {
        return Ok(());
    }
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    file.write_all(defaults.as_bytes())?;
    file.as_file()
        .set_permissions(std::fs::Permissions::from_mode(0o644))?;
    file.persist(path)?;
    Ok(())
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
    // Probes must not open a terminal, read the roster or write preferences.
    let args = || std::env::args_os().skip(1);
    if args().eq(["debug", "tui-reload-probe"]) {
        println!("{}", codex_tui::UI_RELOAD_PROTOCOL);
        return Ok(());
    }
    if args().eq(["debug", "tui-reload-probe", "--checkpoint-versions"]) {
        println!(
            "{}",
            serde_json::to_string(codex_tui::UI_RELOAD_CHECKPOINT_VERSIONS)?
        );
        return Ok(());
    }
    let options = Options::parse();
    codex_http_client::disclosure::install_controller()?;
    if let Some(roster) = options.plan {
        use std::io::Read;
        let mut request = Vec::new();
        io::stdin().take(4097).read_to_end(&mut request)?;
        ensure!(request.len() <= 4096, "oversized land request");
        let plan = codex_tui::land_plan(&std::fs::read(roster)?, &request)?;
        serde_json::to_writer_pretty(io::stdout().lock(), &plan)?;
        println!();
        return Ok(());
    }
    ensure!(
        std::env::var_os("CODEX_HOME").as_deref()
            == Some(std::ffi::OsStr::new("/operator/profile")),
        "start the installed land controller"
    );
    ensure!(
        options.cd.as_ref().is_none_or(|path| path.is_absolute()),
        "--cd requires an absolute path on the land"
    );
    let listing = matches!(options.view, Some(View::ListLands));
    ensure!(
        !listing || options.land.is_none(),
        "list-lands takes no --land"
    );
    let (endpoint, directory) = land::initialize(options.land.as_deref())?;
    if listing {
        use std::io::Write as _;
        let mut out = io::stdout().lock();
        for id in land::installations().ok_or_else(|| io::Error::other("missing land roster"))? {
            writeln!(out, "{}", id.label())?;
        }
        return Ok(());
    }
    ensure!(
        io::stdin().is_terminal() && io::stdout().is_terminal(),
        "a terminal is required"
    );
    #[cfg(target_os = "linux")]
    if codex_install_context::Distribution::running().is_some() && codex_tui::should_host_ui() {
        let status = codex_tui::run_ui_host(None).await?;
        ensure!(status == 0, "UI exited with status {status}");
        return Ok(());
    }
    let preferences = codex_utils_absolute_path::AbsolutePathBuf::from_absolute_path(
        "/operator/preferences/config.toml",
    )?;
    publish_defaults(&preferences)?;
    let mut cli = Cli::try_parse_from(["codex-land"])?;
    cli.agents_overview = options.view.is_some();
    if !cli.agents_overview {
        cli.cwd = Some(options.cd.unwrap_or(directory));
    }
    #[cfg(target_os = "linux")]
    codex_tui::initialize_ui_worker(&mut cli).await?;
    let paths = Arg0DispatchPaths {
        codex_self_exe: Some(std::env::current_exe()?),
        ..Default::default()
    };
    let exit = codex_tui::run_main(
        cli,
        paths,
        codex_config::LoaderOverrides {
            operator_preferences: Some(preferences),
            ignore_project_config: true,
            ..Default::default()
        },
        Some(endpoint),
    )
    .await?;
    if let ExitReason::Fatal(message) = exit.exit_reason {
        anyhow::bail!("{message}");
    }
    Ok(())
}
