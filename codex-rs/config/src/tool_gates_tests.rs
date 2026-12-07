use super::*;
use crate::ConfigLayerStack;
use crate::ConfigRequirements;
use crate::ConfigRequirementsToml;
use crate::config_toml::ConfigToml;
use codex_utils_absolute_path::AbsolutePathBuf;

const SHOPPING: &str = r#"
[[tool_gates]]
server = "depot"
method_prefix = "shopping."
any_explicit_skill = ["shopping", "find-best-seller"]
"#;

const PAPERS: &str = r#"
[[tool_gates]]
server = "depot"
method = "papers.search"
any_explicit_skill = ["papers"]
"#;

#[test]
fn tool_gates_accumulate_across_trusted_layers_but_cannot_be_removed_by_session()
-> anyhow::Result<()> {
    let home = tempfile::tempdir()?;
    let user = ConfigLayerSource::User {
        file: AbsolutePathBuf::from_absolute_path(home.path().join("config.toml"))?,
        profile: None,
    };
    let policy = ConfigLayerStack::new(
        vec![
            ConfigLayerEntry::new(
                ConfigLayerSource::EnterpriseManaged {
                    id: "gates".to_string(),
                    name: "Gates".to_string(),
                },
                toml::from_str(SHOPPING)?,
            ),
            ConfigLayerEntry::new(user, toml::from_str(PAPERS)?),
        ],
        ConfigRequirements::default(),
        ConfigRequirementsToml::default(),
    )?;
    for override_toml in ["tool_gates = []", PAPERS] {
        let error = policy
            .clone()
            .with_session_config(toml::from_str(override_toml)?)
            .err()
            .ok_or_else(|| anyhow::anyhow!("session override accepted"))?;
        assert!(error.to_string().contains("tool_gates cannot be set"));
    }

    let project_error = ConfigLayerStack::new(
        vec![ConfigLayerEntry::new(
            ConfigLayerSource::Project {
                dot_codex_folder: AbsolutePathBuf::from_absolute_path(home.path().join(".codex"))?,
            },
            toml::from_str("tool_gates = []")?,
        )],
        ConfigRequirements::default(),
        ConfigRequirementsToml::default(),
    )
    .err()
    .ok_or_else(|| anyhow::anyhow!("project-local tool_gates accepted"))?;
    assert!(
        project_error
            .to_string()
            .contains("tool_gates cannot be set")
    );

    let config = ConfigToml::try_from(policy.effective_config())?;
    let gates = config.tool_gates;
    let inactive = BTreeSet::new();
    assert!(!gates.allows("depot", "shopping.hunt.status", &inactive));
    assert!(!gates.allows("depot", "papers.search", &inactive));
    assert!(gates.allows("depot", "papers.search_more", &inactive));
    assert!(gates.allows("depot", "shopping_extra.hunt.status", &inactive));
    assert!(gates.allows("not-depot", "shopping.hunt.status", &inactive));
    let active = BTreeSet::from(["find-best-seller".to_string()]);
    assert!(gates.allows("depot", "shopping.hunt.status", &active));
    assert!(!gates.allows("depot", "papers.search", &active));
    Ok(())
}

#[test]
fn tool_gates_reject_ambiguous_or_overlapping_selectors() -> anyhow::Result<()> {
    for malformed in [
        PAPERS.replace("method =", "method_prefix = \"papers.\"\nmethod ="),
        SHOPPING.replace("\"shopping.\"", "\"shopping\""),
        PAPERS.replace("[\"papers\"]", "[]"),
    ] {
        assert!(toml::from_str::<ConfigToml>(&malformed).is_err());
    }

    for conflict in [
        SHOPPING.replace("\"shopping.\"", "\"shopping.hunt.\""),
        PAPERS.replace("\"papers.search\"", "\"shopping.hunt.status\""),
    ] {
        let policy = ConfigLayerStack::new(
            vec![
                ConfigLayerEntry::new(
                    ConfigLayerSource::EnterpriseManaged {
                        id: "gates".to_string(),
                        name: "Gates".to_string(),
                    },
                    toml::from_str(SHOPPING)?,
                ),
                ConfigLayerEntry::new(
                    ConfigLayerSource::LegacyManagedConfigTomlFromMdm,
                    toml::from_str(&conflict)?,
                ),
            ],
            ConfigRequirements::default(),
            ConfigRequirementsToml::default(),
        )?;
        let error = ConfigToml::try_from(policy.effective_config())
            .err()
            .ok_or_else(|| anyhow::anyhow!("overlapping tool gates accepted"))?;
        assert!(error.to_string().contains("overlapping tool_gates"));
    }
    Ok(())
}
