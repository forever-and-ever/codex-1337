use std::collections::BTreeSet;
use std::collections::HashMap;
use std::error::Error;
use std::fs;
use std::os::unix::fs::symlink;

use codex_protocol::protocol::SkillScope;
use codex_skills::SkillMetadata;
use codex_skills::SkillPolicy;
use codex_utils_absolute_path::AbsolutePathBuf;
use codex_utils_path_uri::PathUri;
use tempfile::tempdir;

use super::retain_trusted_tool_gate_skills;
use super::trusted_tool_gate_skill;
use crate::SkillLoadOutcome;

#[test]
fn installed_skill_identity_survives_a_link_but_not_a_shadow_or_stale_target()
-> Result<(), Box<dyn Error>> {
    let temp = tempdir()?;
    let home = AbsolutePathBuf::from_absolute_path_checked(temp.path().canonicalize()?)?;
    let install_root = home.join("skills");
    fs::create_dir(install_root.as_path())?;
    let target = home.join("package");
    fs::create_dir(target.as_path())?;
    let document = target.join("SKILL.md");
    fs::write(document.as_path(), "")?;
    let link = install_root.join("papers");
    symlink(target.as_path(), link.as_path())?;
    let skill = SkillMetadata {
        name: "papers".into(),
        description: "Find a publication".into(),
        short_description: None,
        interface: None,
        dependencies: None,
        policy: Some(SkillPolicy {
            allow_implicit_invocation: Some(false),
            ..Default::default()
        }),
        path_to_skills_md: PathUri::from_abs_path(&document),
        scope: SkillScope::User,
        plugin_id: None,
        remote_plugin_id: None,
    };
    let mut outcome = SkillLoadOutcome {
        skills: vec![skill.clone()],
        skill_root_by_path: HashMap::from([(skill.path_to_skills_md.clone(), install_root)]).into(),
        skill_discovery_path_by_path: HashMap::from([(
            skill.path_to_skills_md.clone(),
            PathUri::from_abs_path(&link.join("SKILL.md")),
        )])
        .into(),
        ..Default::default()
    };
    let registration = trusted_tool_gate_skill(&outcome, &home, "papers")
        .ok_or_else(|| std::io::Error::other("installed symlink was not trusted"))?;
    assert!(registration.matches_path(link.join("SKILL.md").as_path()));
    assert!(!registration.matches_path(home.join("repo/SKILL.md").as_path()));

    let mut shadow = skill;
    shadow.scope = SkillScope::Repo;
    shadow.path_to_skills_md = PathUri::from_abs_path(&home.join("repo/SKILL.md"));
    outcome.skills.push(shadow);
    let mut active = BTreeSet::from(["papers".to_owned()]);
    retain_trusted_tool_gate_skills(&outcome, &home, &mut active);
    assert!(active.is_empty());

    outcome.skills.truncate(1);
    fs::remove_file(link.as_path())?;
    let mut active = BTreeSet::from(["papers".to_owned()]);
    retain_trusted_tool_gate_skills(&outcome, &home, &mut active);
    assert!(active.is_empty());
    Ok(())
}
