//! Untrusted review input can reach hosted search but never a local executor.

use crate::Cli;
use crate::ExecCommand;
use codex_app_server_protocol::ThreadStartResponse;
use codex_app_server_protocol::ToolPolicyCeiling;
use codex_utils_cli::SandboxModeCliArg;

pub(super) fn requested(command: &ExecCommand) -> bool {
    matches!(command, ExecCommand::Run(args) if args.web_search_only)
}

pub(super) fn prepare(mut cli: Cli) -> anyhow::Result<Cli> {
    let ExecCommand::Run(args) = &cli.command else {
        return Ok(cli);
    };
    if !args.web_search_only {
        if codex_host_access::batch().is_some() {
            isolate(&mut cli);
        }
        return Ok(cli);
    }
    anyhow::ensure!(
        cli.output_schema.is_some(),
        "--web-search-only requires --output-schema"
    );
    anyhow::ensure!(
        !cli.trust
            && !cli.shared.bypass_hook_trust
            && !cli.shared.dangerously_bypass_approvals_and_sandbox
            && !cli.shared.auto_review
            && cli.shared.config_profile_v2.is_none()
            && cli.shared.add_dir.is_empty()
            && matches!(
                cli.shared.sandbox_mode,
                None | Some(SandboxModeCliArg::ReadOnly)
            ),
        "--web-search-only cannot grant trust, load a profile, bypass protections or enable writes"
    );
    anyhow::ensure!(
        cli.shared.images.is_empty() && args.images.is_empty(),
        "--web-search-only accepts text input only"
    );

    isolate(&mut cli);
    cli.shared.sandbox_mode = Some(SandboxModeCliArg::ReadOnly);
    cli.config_overrides.raw_overrides.extend([
        "web_search=\"live\"".to_owned(),
        "features.standalone_web_search=true".to_owned(),
    ]);
    Ok(cli)
}

fn isolate(cli: &mut Cli) {
    cli.ephemeral = true;
    cli.ignore_user_config = true;
    cli.ignore_rules = true;
    cli.config_overrides.raw_overrides.extend(
        [
            "features.hooks=false",
            "features.plugins=false",
            "features.apps=false",
            "features.memories=false",
            "features.shell_snapshot=false",
            "features.shell_snapshot_v2=false",
        ]
        .map(str::to_owned),
    );
}

pub(super) fn ceiling(command: &ExecCommand) -> Option<ToolPolicyCeiling> {
    if matches!(
        codex_host_access::batch(),
        Some(codex_host_access::Batch::Text)
    ) {
        Some(ToolPolicyCeiling::NoTools)
    } else {
        requested(command).then_some(ToolPolicyCeiling::WebSearchOnly)
    }
}

pub(super) fn confirmed(
    requested: Option<ToolPolicyCeiling>,
    response: ThreadStartResponse,
) -> Result<ThreadStartResponse, String> {
    if requested.is_some_and(|limit| !limit.confirmed_by(response.tool_policy)) {
        return Err(
            "The server did not confirm the requested tool policy. No prompt was sent.".into(),
        );
    }
    Ok(response)
}
