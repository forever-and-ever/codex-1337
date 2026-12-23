#![cfg(test)]

//! Parsing and compatibility of top-level config.toml sections.

use crate::config_toml::AgentsToml;
use crate::config_toml::ConfigToml;
use crate::config_toml::ExperimentalRequestUserInput;
use crate::config_toml::ToolsToml;
use crate::types::BundledSkillsConfig;
use crate::types::SkillsConfig;
use pretty_assertions::assert_eq;

#[test]
fn parses_bundled_skills_config() {
    let cfg: ConfigToml = toml::from_str(
        r#"
[skills]
include_instructions = false
max_context_tokens = 1200

[skills.bundled]
enabled = false
"#,
    )
    .expect("TOML deserialization should succeed");

    assert_eq!(
        cfg.skills,
        Some(SkillsConfig {
            catalog_layout: None,
            bundled: Some(BundledSkillsConfig { enabled: false }),
            include_instructions: Some(false),
            max_context_tokens: std::num::NonZeroUsize::new(1_200),
            config: Vec::new(),
        })
    );

    assert!(toml::from_str::<ConfigToml>("[skills]\nmax_context_tokens = 0\n").is_err());
}

#[test]
fn tools_web_search_true_deserializes_to_none() {
    let cfg: ConfigToml = toml::from_str(
        r#"
[tools]
web_search = true
"#,
    )
    .expect("TOML deserialization should succeed");

    assert_eq!(
        cfg.tools,
        Some(ToolsToml {
            web_search: None,
            experimental_request_user_input: None,
            update_plan: None,
            thread_coordination: None,
            image_generation: None,
        })
    );
}

#[test]
fn tools_web_search_false_deserializes_to_none() {
    let cfg: ConfigToml = toml::from_str(
        r#"
[tools]
web_search = false
"#,
    )
    .expect("TOML deserialization should succeed");

    assert_eq!(
        cfg.tools,
        Some(ToolsToml {
            web_search: None,
            experimental_request_user_input: None,
            update_plan: None,
            thread_coordination: None,
            image_generation: None,
        })
    );
}

#[test]
fn tools_experimental_request_user_input_defaults_to_enabled() {
    let cfg: ConfigToml = toml::from_str(
        r#"
[tools.experimental_request_user_input]
"#,
    )
    .expect("TOML deserialization should succeed");

    assert_eq!(
        cfg.tools,
        Some(ToolsToml {
            web_search: None,
            experimental_request_user_input: Some(ExperimentalRequestUserInput { enabled: true }),
            update_plan: None,
            thread_coordination: None,
            image_generation: None,
        })
    );
}

#[test]
fn tools_experimental_request_user_input_can_be_disabled() {
    let cfg: ConfigToml = toml::from_str(
        r#"
[tools.experimental_request_user_input]
enabled = false
"#,
    )
    .expect("TOML deserialization should succeed");

    assert_eq!(
        cfg.tools,
        Some(ToolsToml {
            web_search: None,
            experimental_request_user_input: Some(ExperimentalRequestUserInput { enabled: false }),
            update_plan: None,
            thread_coordination: None,
            image_generation: None,
        })
    );
}

#[test]
fn legacy_agent_job_max_runtime_seconds_is_accepted_as_noop() {
    let parsed = toml::from_str::<ConfigToml>(
        r#"
[agents]
job_max_runtime_seconds = 900
"#,
    )
    .expect("legacy agent job setting should deserialize");

    assert_eq!(
        parsed.agents,
        Some(AgentsToml {
            job_max_runtime_seconds: Some(900),
            ..Default::default()
        })
    );
}

#[test]
fn agents_max_threads_alias_matches_canonical_config() {
    let canonical: ConfigToml = toml::from_str(
        r#"[agents]
max_concurrent_threads_per_session = 7
"#,
    )
    .expect("canonical agents thread limit should parse");
    let legacy: ConfigToml = toml::from_str(
        r#"[agents]
max_threads = 7
"#,
    )
    .expect("legacy agents thread limit should parse");

    assert_eq!(legacy, canonical);
    let serialized = toml::to_string(&legacy).expect("agents config should serialize");
    assert!(serialized.contains("max_concurrent_threads_per_session = 7"));
    assert!(!serialized.contains("max_threads"));
}

#[test]
fn rejects_provider_auth_with_env_key() {
    let err = toml::from_str::<ConfigToml>(
        r#"
[model_providers.corp]
name = "Corp"
env_key = "CORP_TOKEN"

[model_providers.corp.auth]
command = "print-token"
"#,
    )
    .unwrap_err();

    assert!(
        err.to_string()
            .contains("model_providers.corp: provider auth cannot be combined with env_key")
    );
}

#[test]
fn config_toml_deserializes_auto_review_policy() {
    let cfg = toml::from_str::<ConfigToml>(
        r#"
[auto_review]
policy = "Use the user-configured guardian policy."
"#,
    )
    .expect("TOML deserialization should succeed");

    let auto_review = cfg.auto_review.as_ref().expect("auto-review config");
    assert_eq!(
        auto_review.policy.as_deref(),
        Some("Use the user-configured guardian policy.")
    );
}

#[test]
fn desktop_toml_round_trips_opaque_nested_values() -> anyhow::Result<()> {
    let parsed = toml::from_str::<ConfigToml>(
        r#"
[desktop]
appearanceTheme = "dark"
selected-avatar-id = "codex"
recentViews = ["threads", "settings"]

[desktop.workspace]
collapsed = true
width = 320
pane = { selected = "console", expanded = false }
"#,
    )?;

    let desktop = parsed
        .desktop
        .as_ref()
        .expect("desktop settings should deserialize");
    assert_eq!(
        desktop.get("appearanceTheme"),
        Some(&serde_json::json!("dark"))
    );
    assert_eq!(
        desktop.get("selected-avatar-id"),
        Some(&serde_json::json!("codex"))
    );
    assert_eq!(
        desktop.get("recentViews"),
        Some(&serde_json::json!(["threads", "settings"]))
    );
    assert_eq!(
        desktop.get("workspace"),
        Some(&serde_json::json!({
            "collapsed": true,
            "width": 320,
            "pane": {
                "selected": "console",
                "expanded": false,
            },
        }))
    );

    let serialized = toml::to_string(&parsed)?;
    let reparsed = toml::from_str::<ConfigToml>(&serialized)?;
    assert_eq!(reparsed.desktop, parsed.desktop);

    Ok(())
}
