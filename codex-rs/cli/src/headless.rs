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
    // Both launchers supply a private runtime. The enclave has no procfs.
    // This only avoids nesting; the managed service always enters through its launcher.
    // SAFETY: Neither query takes pointers. PR_GET_NO_NEW_PRIVS requires four zero words.
    let (uid, restricted) = unsafe {
        let zero: libc::c_ulong = 0;
        (
            libc::geteuid(),
            libc::prctl(libc::PR_GET_NO_NEW_PRIVS, zero, zero, zero, zero),
        )
    };
    if restricted < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(
        restricted == 1
            && std::path::Path::new(&format!("/run/user/{uid}/.headless-exec")).is_dir(),
    )
}
