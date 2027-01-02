//! A dedicated user service owns the TUI, its in-process server and its last descendant.
use codex_config::land_access::instructions::Desktop as Audience;
use std::io::IsTerminal;
use std::ops::ControlFlow;
use std::os::unix::fs::MetadataExt;
use std::process::Command;

use clap::Parser;
use codex_install_context::Channel;
use codex_install_context::host_session::Mode;

use crate::InteractiveRemoteOptions;
use crate::MultitoolCli;
use crate::Subcommand;
use crate::TuiCli;

const GRANTS: &str = "/run/codex-land-grants/host/current";

#[derive(clap::Args, Debug)]
pub(super) struct Desktop {
    /// Authenticate a private session confined to approved files.
    #[arg(long, conflicts_with = "operator")]
    host: bool,
    /// Trust this session to administer the desktop as your login user.
    #[arg(long)]
    operator: bool,
}

impl Desktop {
    pub(super) fn mode(&self) -> Option<Mode> {
        if self.operator {
            Some(Mode::Operator)
        } else {
            self.host.then_some(Mode::Host)
        }
    }
}

pub(super) fn enter(cli: &mut MultitoolCli) -> anyhow::Result<ControlFlow<()>> {
    let Some(mode) = cli.desktop.mode() else {
        return Ok(ControlFlow::Continue(()));
    };
    let (flag, unit) = match mode {
        Mode::Host => ("--host", "codex-host-"),
        Mode::Operator => ("--operator", "codex-operator-"),
    };
    check(&cli.interactive, &cli.remote)?;
    match &cli.subcommand {
        None => {}
        Some(Subcommand::Resume(resume)) => check(&resume.config_overrides, &resume.remote)?,
        _ => anyhow::bail!("Use codex {flag} or codex {flag} resume [SESSION_ID]."),
    }
    let channel = Channel::desktop(&std::env::current_exe()?)?;
    if mode == Mode::Operator {
        anyhow::ensure!(
            channel == Some(Channel::Production),
            "Use the installed production desktop for Operator."
        );
    }
    anyhow::ensure!(
        channel != Some(Channel::Staging)
            && std::io::stdin().is_terminal()
            && std::io::stdout().is_terminal()
            && std::io::stderr().is_terminal()
            && std::fs::read_to_string("/proc/self/status")?
                .lines()
                .any(|line| line == "NoNewPrivs:\t0"),
        "Start {flag} in your own Linux terminal."
    );
    // A unit name selects lifecycle management only. It never authenticates a user.
    let in_unit = std::fs::read_to_string("/proc/self/cgroup")?
        .lines()
        .any(|line| {
            line.starts_with("0::")
                && line
                    .rsplit('/')
                    .next()
                    .is_some_and(|name| name.starts_with(unit) && name.ends_with(".service"))
        });
    if !in_unit {
        let mut service = Command::new("/usr/bin/systemd-run");
        if std::env::var_os("SSH_CONNECTION").is_some() {
            anyhow::ensure!(
                std::env::var_os("DISPLAY").is_some_and(|value| !value.is_empty()),
                "Reconnect with X11 forwarding to approve {flag} over SSH."
            );
            service.args(["--setenv=DISPLAY", "--setenv=SSH_CONNECTION"]);
            for name in ["XAUTHORITY", "SSH_TTY"] {
                if std::env::var_os(name).is_some() {
                    service.arg(format!("--setenv={name}"));
                }
            }
        }
        if mode == Mode::Operator {
            service.arg("--setenv=CODEX_SQLITE_HOME");
        }
        if std::env::var_os("CODEX_HOME").is_some() {
            service.arg("--setenv=CODEX_HOME");
        }
        let status = service
            .args([
                "--user",
                "--quiet",
                "--wait",
                "--collect",
                "--pty",
                "--same-dir",
                "--service-type=exec",
                "--property=KillMode=control-group",
                "--property=TimeoutStopSec=5s",
            ])
            .arg(format!("--unit={unit}{}", std::process::id()))
            .arg("--")
            .arg(std::env::current_exe()?)
            .args(std::env::args_os().skip(1))
            .status()?;
        anyhow::ensure!(status.success(), "{flag} session ended with {status}");
        return Ok(ControlFlow::Break(()));
    }
    codex_http_client::disclosure::install_host(GRANTS.into()).map_err(|_| {
        anyhow::anyhow!("Desktop access requires a current ChatGPT or OpenRouter grant.")
    })?;
    let hint = match &cli.subcommand {
        Some(Subcommand::Resume(resume)) => resume.config_overrides.cwd.as_deref(),
        _ => None,
    };
    codex_install_context::host_session::authorize(mode, hint.or(cli.interactive.cwd.as_deref()))?;
    match mode {
        Mode::Host => Audience::Host,
        Mode::Operator => Audience::Operator,
    }
    .install(std::path::Path::new("/run/codex-land-grants"))?;
    cli.interactive.no_daemon = true;
    cli.interactive.cwd = Some("/".into());
    if let Some(Subcommand::Resume(resume)) = &mut cli.subcommand {
        resume.config_overrides.cwd = Some("/".into());
    }
    Ok(ControlFlow::Continue(()))
}

pub(super) async fn batch(paths: codex_arg0::Arg0DispatchPaths) -> anyhow::Result<()> {
    let job = codex_exec::HostBatch::parse_from(std::env::args_os().skip(1));
    anyhow::ensure!(
        Channel::desktop(&std::env::current_exe()?)? == Some(Channel::Production),
        "Host batch requires the production desktop installation."
    );
    let home = codex_core::config::find_codex_home()?;
    let metadata = std::fs::symlink_metadata(&home)?;
    let runtime = std::path::Path::new("/run/user").join(metadata.uid().to_string());
    anyhow::ensure!(
        home.as_path().parent() == Some(runtime.as_path())
            && home
                .file_name()
                .is_some_and(|name| name.as_encoded_bytes().starts_with(b"codex-batch-"))
            && metadata.is_dir()
            && metadata.mode() & 0o777 == 0o700,
        "Use the desktop launcher: codex exec run."
    );
    codex_http_client::disclosure::install_host_batch(GRANTS.into())
        .map_err(|_| anyhow::anyhow!("Host batch requires an enrolled ChatGPT login."))?;
    Box::pin(codex_exec::run_main(job.prepare()?, paths)).await
}

fn check(cli: &TuiCli, remote: &InteractiveRemoteOptions) -> anyhow::Result<()> {
    anyhow::ensure!(
        remote.remote.is_none()
            && remote.remote_auth_token_env.is_none()
            && std::env::var_os("CODEX_EXEC_SERVER_URL").is_none()
            && std::env::var_os("CODEX_UI_HOST").is_none()
            && std::env::var_os("CODEX_TUI_IDLE_RESTART").is_none(),
        "Desktop access requires a fresh local window."
    );
    anyhow::ensure!(
        cli.prompt.is_none() && cli.images.is_empty() && cli.add_dir.is_empty(),
        "Enter your prompt and share files with /access after opening the session."
    );
    Ok(())
}
