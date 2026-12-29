//! Socket-activated worker. No listener selection, registration or CLI dispatch.
#![recursion_limit = "256"]

#[cfg(target_os = "linux")]
fn main() -> anyhow::Result<()> {
    use codex_app_server::AppServerExit;
    use codex_app_server::AppServerRuntimeOptions;
    use codex_app_server::AppServerTransport;
    use codex_app_server::RemoteControlStartupMode;
    use codex_app_server::run_main_with_transport_options;
    use codex_arg0::arg0_dispatch_or_else;
    use codex_protocol::protocol::SessionSource;
    use codex_sandboxing::LinuxSandboxPidNamespace;

    // The executor re-enters as its sandbox and filesystem helpers.
    let socket = (std::env::args_os().len() == 1)
        .then(AppServerTransport::land)
        .transpose()?;
    arg0_dispatch_or_else(move |paths| async move {
        let transport = socket.ok_or_else(|| anyhow::anyhow!("land server takes no arguments"))?;
        let exit = Box::pin(run_main_with_transport_options(
            paths,
            codex_utils_cli::CliConfigOverrides::default(),
            codex_config::LoaderOverrides::default(),
            /*strict_config*/ false,
            /*default_analytics_enabled*/ false,
            transport,
            SessionSource::Cli,
            codex_websocket_auth::WebsocketAuthSettings::default(),
            AppServerRuntimeOptions {
                linux_sandbox_pid_namespace: LinuxSandboxPidNamespace::Inherit,
                managed_daemon: true,
                remote_control_startup_mode: RemoteControlStartupMode::DisabledEphemeral,
                ..Default::default()
            },
        ))
        .await?;
        if exit == AppServerExit::Forced {
            std::process::exit(0);
        }
        Ok(())
    })
}

#[cfg(not(target_os = "linux"))]
fn main() -> anyhow::Result<()> {
    anyhow::bail!("land services require Linux")
}
