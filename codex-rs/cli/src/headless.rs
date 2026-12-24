//! Direct local executors enter the same domain as the managed service.
//! Proxy and lifecycle clients stay outside it.
use std::os::unix::process::CommandExt;
use std::process::Command;

use codex_install_context::Distribution;

use crate::AppServerCommand;
use crate::MultitoolCli;
use crate::Subcommand;

pub(super) fn enforce(cli: &MultitoolCli) -> anyhow::Result<()> {
    if cli.host {
        return Ok(());
    }
    let executor = match &cli.subcommand {
        Some(
            Subcommand::Exec(_)
            | Subcommand::Review(_)
            | Subcommand::ExecServer(_)
            | Subcommand::AppServer(AppServerCommand {
                subcommand: None, ..
            }),
        ) => true,
        None | Some(Subcommand::Resume(_) | Subcommand::Fork(_)) => {
            std::env::var_os("CODEX_ALLOW_EMBEDDED_SERVER").is_some()
        }
        Some(_) => false,
    };
    if !executor || inside()? {
        return Ok(());
    }
    let exe = std::env::current_exe()?;
    let bundle = exe
        .parent()
        .and_then(std::path::Path::parent)
        .ok_or_else(|| anyhow::anyhow!("no distribution directory"))?;
    let launcher = bundle.join("libexec/codex-headless");
    // An unreadable or malformed manifest is not a development build.
    if Distribution::of(&exe)?.is_none() && !launcher.try_exists()? {
        return Ok(());
    }
    let error = Command::new(launcher)
        .arg(&exe)
        .args(std::env::args_os().skip(1))
        .exec();
    Err(error.into())
}

fn inside() -> std::io::Result<bool> {
    // Never use a caller's environment as proof of isolation. This check only
    // avoids nesting; the managed service always enters through the launcher.
    let status = std::fs::read_to_string("/proc/self/status")?;
    let uid = status
        .lines()
        .find_map(|line| line.strip_prefix("Uid:"))
        .and_then(|fields| fields.split_whitespace().nth(1))
        .ok_or_else(|| std::io::Error::other("missing process UID"))?;
    Ok(status.lines().any(|line| line == "NoNewPrivs:\t1")
        && std::path::Path::new(&format!("/run/user/{uid}/.headless-exec")).is_dir())
}
