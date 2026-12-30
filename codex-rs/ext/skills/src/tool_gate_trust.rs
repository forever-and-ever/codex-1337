use std::collections::BTreeSet;
use std::path::Path;

use codex_protocol::protocol::SkillScope;
use codex_utils_absolute_path::AbsolutePathBuf;
use codex_utils_path_uri::PathUri;

use crate::SkillLoadOutcome;

pub fn retain_trusted_tool_gate_skills(
    outcome: &SkillLoadOutcome,
    codex_home: &AbsolutePathBuf,
    names: &mut BTreeSet<String>,
) {
    names.retain(|name| trusted_tool_gate_skill(outcome, codex_home, name).is_some());
}

#[derive(PartialEq, Eq)]
pub struct TrustedToolGateSkill {
    canonical: AbsolutePathBuf,
    discovery: AbsolutePathBuf,
    installed: AbsolutePathBuf,
}

impl TrustedToolGateSkill {
    pub fn matches_path(&self, path: &Path) -> bool {
        [
            self.canonical.as_path(),
            self.discovery.as_path(),
            self.installed.as_path(),
        ]
        .contains(&path)
    }
}

pub fn trusted_tool_gate_skill(
    outcome: &SkillLoadOutcome,
    codex_home: &AbsolutePathBuf,
    name: &str,
) -> Option<TrustedToolGateSkill> {
    let mut matches = outcome.skills.iter().filter(|skill| skill.name == name);
    let skill = matches.next()?;
    if matches.next().is_some()
        || !outcome.is_skill_enabled(skill)
        || skill.scope != SkillScope::User
        || skill.plugin_id.is_some()
        || skill.remote_plugin_id.is_some()
        || skill.allows_implicit_invocation()
    {
        return None;
    }
    let install_root = match codex_config::land_access::managed_skills() {
        Some(root) => AbsolutePathBuf::from_absolute_path_checked(root).ok()?,
        None => codex_home.join("skills"),
    };
    let root = AbsolutePathBuf::from_absolute_path_checked(
        std::fs::canonicalize(install_root.as_path()).ok()?,
    )
    .ok()?;
    if outcome.skill_root_for_path(&skill.path_to_skills_md) != Some(&root) {
        return None;
    }
    let discovery = root.join(name).join("SKILL.md");
    if outcome.skill_discovery_path_for_path(&skill.path_to_skills_md)
        != Some(&PathUri::from_abs_path(&discovery))
    {
        return None;
    }
    // A cached catalog cannot vouch for an installation whose symlink has since moved.
    let canonical = skill.path_to_skills_md.to_abs_path().ok()?;
    let current = std::fs::canonicalize(discovery.as_path()).ok()?;
    (current.as_path() == canonical.as_path()).then_some(TrustedToolGateSkill {
        canonical,
        discovery,
        installed: install_root.join(name).join("SKILL.md"),
    })
}

#[cfg(all(test, unix))]
#[path = "tool_gate_trust_tests.rs"]
mod tests;
