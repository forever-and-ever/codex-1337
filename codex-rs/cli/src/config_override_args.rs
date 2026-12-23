//! Collect explicit config arguments in order before expanding root launch flags.

use crate::MultitoolCli;
use crate::Subcommand;
use clap::CommandFactory;
use clap::FromArgMatches;
use codex_utils_cli::CliConfigOverrides;
use codex_utils_cli::scoped_config_overrides;
use std::ffi::OsString;

pub(super) fn try_parse_from(
    args: impl IntoIterator<Item = impl Into<OsString>>,
) -> Result<MultitoolCli, clap::Error> {
    let args: Vec<OsString> = args.into_iter().map(Into::into).collect();
    let mut command = MultitoolCli::command();
    let mut matches = command.try_get_matches_from_mut(&args)?;
    crate::queue_cmd::validate_options(&command, &matches)?;
    if supplied(&matches, "approvals_reviewer") && supplied(&matches, "auto_review") {
        return Err(command.error(
            clap::error::ErrorKind::ArgumentConflict,
            "--approvals-reviewer cannot be combined with --approve-for-me",
        ));
    }
    let mut cli = MultitoolCli::from_arg_matches_mut(&mut matches)
        .map_err(|error| error.format(&mut command))?;
    if cli.subcommand.is_none() || cli.config_overrides.raw_overrides.is_empty() {
        return Ok(cli);
    }

    // Keep child copies: dispatch applies them after generated feature overrides.
    cli.config_overrides = scoped_config_overrides::<MultitoolCli>(&args)?;
    Ok(cli)
}

pub(super) fn validate_server_overrides(
    server: &crate::AppServerCommand,
    overrides: &CliConfigOverrides,
) -> Result<(), String> {
    // The PID manager replays persisted booleans after upgrades, including
    // names no longer in the registry. Validate interactive overrides strictly.
    let saved_settings = server.analytics_default_enabled
        && server.subcommand.is_none()
        && codex_app_server::AppServerTransport::from_listen_url("unix://")
            .is_ok_and(|daemon| server.listen == daemon);
    for (path, value) in overrides.parse_overrides()? {
        if saved_settings && value.as_bool().is_some() {
            continue;
        }
        if let Some(feature) = path
            .strip_prefix("features.")
            .and_then(|p| p.split('.').next())
        {
            crate::FeatureToggles::validate_feature(feature).map_err(|error| error.to_string())?;
        }
    }
    Ok(())
}

// Shared launch options can be supplied on either side of a subcommand.
fn supplied(scope: &clap::ArgMatches, id: &str) -> bool {
    (scope.ids().any(|arg| arg.as_str() == id)
        && scope.value_source(id) == Some(clap::parser::ValueSource::CommandLine))
        || scope
            .subcommand()
            .is_some_and(|(_, child)| supplied(child, id))
}

/// Before expansion, the root contains every explicit `-c` exactly once.
/// Child copies still participate in command-specific precedence during dispatch.
pub(super) fn expand_flags(cli: &mut MultitoolCli) -> anyhow::Result<()> {
    cli.config_overrides
        .raw_overrides
        .extend(cli.feature_toggles.to_overrides()?);
    if !matches!(
        cli.subcommand,
        None | Some(Subcommand::Agents(_) | Subcommand::Resume(_) | Subcommand::Fork(_))
    ) {
        cli.interactive
            .shared
            .take_auto_review_config_overrides(&mut cli.config_overrides);
    }
    Ok(())
}

#[cfg(test)]
#[path = "config_override_args_tests.rs"]
mod tests;
