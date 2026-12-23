//! Regression coverage for overrides split across CLI command boundaries.

use super::try_parse_from;
use crate::Subcommand;
use crate::mcp_cmd::McpSubcommand;
use codex_config::LoaderOverrides;
use codex_core::config::ConfigBuilder;
use codex_protocol::config_types::ForcedLoginMethod;
use pretty_assertions::assert_eq;

#[test]
fn preserves_scoped_overrides_and_forwarded_arguments() {
    let mut cli = try_parse_from([
        "codex",
        "--config=features.unified_exec=true",
        "--disable",
        "unified_exec",
        "mcp",
        "-cmodel=example",
        "add",
        "example",
        "-c",
        "features.unified_exec=true",
        "--",
        "program",
        "-c",
        "payload",
    ])
    .expect("parse");
    assert_eq!(
        cli.config_overrides.raw_overrides,
        [
            "features.unified_exec=true",
            "model=example",
            "features.unified_exec=true"
        ]
    );
    super::expand_flags(&mut cli).expect("expand");
    let Some(Subcommand::Mcp(mut mcp)) = cli.subcommand else {
        panic!("expected mcp");
    };
    crate::prepend_config_flags(&mut mcp.config_overrides, cli.config_overrides);
    assert_eq!(
        mcp.config_overrides.raw_overrides,
        [
            "features.unified_exec=true",
            "model=example",
            "features.unified_exec=true",
            "features.unified_exec=false",
            "features.unified_exec=true"
        ]
    );
    let McpSubcommand::Add(add) = mcp.subcommand else {
        panic!("expected add");
    };
    assert_eq!(
        add.transport_args.stdio.expect("stdio transport").command,
        ["program", "-c", "payload"],
    );
    let cli = try_parse_from([
        "codex", "-c", "a=1", "exec", "-c", "b=2", "run", "-c", "a=3", "prompt",
    ])
    .expect("parse exec overrides across all scopes");
    let Some(Subcommand::Exec(mut exec)) = cli.subcommand else {
        panic!("expected exec");
    };
    exec.config_overrides
        .prepend_root_overrides(cli.config_overrides);
    assert_eq!(exec.config_overrides.raw_overrides, ["a=1", "b=2", "a=3"]);
}

#[test]
fn conflicting_approvals_reviewer_choices_across_scopes() {
    let error = try_parse_from([
        "codex",
        "--approve-for-me",
        "exec",
        "resume",
        "--last",
        "--approvals-reviewer",
        "user",
    ])
    .unwrap_err();
    assert_eq!(error.kind(), clap::error::ErrorKind::ArgumentConflict);
}
