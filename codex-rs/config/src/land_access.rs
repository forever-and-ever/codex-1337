//! Desktop choices and the independently installed upper bound. Neither is a login.
use codex_http_client::disclosure::Scope;
use codex_protocol::models::ManagedFileSystemPermissions;
use codex_protocol::models::PermissionProfile;
use codex_protocol::permissions::NetworkSandboxPolicy;
use serde::Deserialize;
use serde::Serialize;
use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::Path;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Tools {
    // These two values can still be installed as lower operator ceilings.
    ReadOnly,
    Workspace,
    Ask,
    Guardian,
    FullAccess,
}

pub const REVIEWED: &str = ":land-review";

/// The land supplies the filesystem; ordinary command and network review
/// remain managed. Never project this through the legacy sandbox enum.
pub fn reviewed_profile() -> PermissionProfile {
    PermissionProfile::Managed {
        file_system: ManagedFileSystemPermissions::Unrestricted,
        network: NetworkSandboxPolicy::Restricted,
    }
}

impl Tools {
    fn within(self, ceiling: Self) -> Self {
        match (ceiling, self) {
            (Self::FullAccess, Self::ReadOnly | Self::Workspace) => Self::Ask,
            _ => self.min(ceiling),
        }
    }
}

/// A public Depot namespace, never a release path or a command.
#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(try_from = "String")]
pub struct Worker(String);

impl TryFrom<String> for Worker {
    type Error = &'static str;

    fn try_from(name: String) -> Result<Self, Self::Error> {
        if name.is_empty()
            || name.len() > 48
            || name == "depot"
            || !name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
        {
            return Err("Invalid Depot worker name");
        }
        Ok(Self(name))
    }
}

impl Worker {
    pub fn name(&self) -> &str {
        &self.0
    }
}

pub type Workers = BTreeSet<Worker>;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Access {
    pub id: String,
    pub providers: Scope,
    pub tools: Tools,
    #[serde(default)]
    pub depot: Workers,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub skills: Skills,
}

/// A personal skill is a catalogue name, never an installation path.
#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(try_from = "String")]
pub struct Skill(String);

impl TryFrom<String> for Skill {
    type Error = &'static str;

    fn try_from(name: String) -> Result<Self, Self::Error> {
        if name.is_empty()
            || name.len() > 64
            || !name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        {
            return Err("Invalid personal skill name");
        }
        Ok(Self(name))
    }
}

impl Skill {
    pub fn name(&self) -> &str {
        &self.0
    }
}

pub type Skills = BTreeSet<Skill>;

/// The read-only installed record binds the human section name to the
/// installation. A recycled name must not inherit the previous occupant's policy.
#[derive(Deserialize)]
struct Installed {
    label: String,
    #[serde(flatten)]
    access: Access,
}

impl Installed {
    fn read(directory: &Path, id: &str) -> io::Result<Self> {
        if id.len() != 24 || !id.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')) {
            return Err(io::Error::other("Invalid land ID"));
        }
        let path = directory.join(format!("{id}.json"));
        let metadata = path.symlink_metadata()?;
        if !metadata.is_file() || metadata.len() > 4096 {
            return Err(io::Error::other("Invalid installed land limits"));
        }
        let mut installed: Self = serde_json::from_slice(&fs::read(path)?)?;
        if matches!(installed.access.tools, Tools::Ask | Tools::Guardian) {
            return Err(io::Error::other(
                "Expected an installed tool limit, not a reviewer",
            ));
        }
        if installed.access.id != id || installed.label.eq_ignore_ascii_case("host") {
            return Err(io::Error::other("Check the installed land identity"));
        }
        let library = directory.join("skills");
        if library.try_exists()? {
            for entry in fs::read_dir(library)? {
                let entry = entry?;
                if entry.file_type()?.is_dir()
                    && !entry.file_name().as_encoded_bytes().starts_with(b".")
                    && entry
                        .path()
                        .join("SKILL.md")
                        .symlink_metadata()
                        .is_ok_and(|m| m.is_file())
                {
                    let name = entry
                        .file_name()
                        .into_string()
                        .map_err(|_| io::Error::other("Invalid skill folder"))?;
                    installed
                        .access
                        .skills
                        .insert(Skill::try_from(name).map_err(io::Error::other)?);
                }
            }
        }
        Ok(installed)
    }
}

pub const FILE: &str = "lands.toml";

/// A publisher pass reads one coherent document. Decode each land separately:
/// a malformed selection cannot withdraw credentials from an unrelated land.
pub struct Settings {
    text: String,
    tables: toml::Table,
}

impl Settings {
    pub fn read(directory: &Path) -> io::Result<Self> {
        let path = directory.join(FILE);
        let metadata = path.symlink_metadata()?;
        if !metadata.is_file() || metadata.len() > 1024 * 1024 {
            return Err(io::Error::other("Invalid lands.toml file"));
        }
        let text = fs::read_to_string(path)?;
        let tables =
            toml::from_str(&text).map_err(|_| io::Error::other("Invalid lands.toml syntax"))?;
        Ok(Self { text, tables })
    }

    pub fn access(&self, ceilings: &Path, id: &str) -> io::Result<LandAccess> {
        let Installed {
            label,
            access: ceiling,
        } = Installed::read(ceilings, id)?;
        let bad_choice = || io::Error::other(format!("Check [{label}] in lands.toml"));
        let choice: Access = self
            .tables
            .get(&label)
            .ok_or_else(bad_choice)?
            .clone()
            .try_into()
            .map_err(|_| bad_choice())?;
        if choice.id != id {
            return Err(bad_choice());
        }
        Ok(LandAccess {
            label,
            ceiling,
            choice,
        })
    }

    pub fn source(&self) -> &str {
        &self.text
    }
}

/// The channel supplies a stable directory outside its rotating credential
/// generations. Host and standalone installations keep their own user roots.
pub fn managed_skills() -> Option<&'static Path> {
    let current = codex_http_client::disclosure::grant_directory()?;
    (current == Path::new("/etc/codex-grants/current"))
        .then_some(Path::new("/etc/codex-grants/skills"))
}

/// Publishers supply their own policy as a final, independent ceiling.
/// Require both records for enrolled installations; never substitute a broader default.
#[derive(Debug, Eq, PartialEq)]
pub struct LandAccess {
    pub label: String,
    pub ceiling: Access,
    pub choice: Access,
}

impl LandAccess {
    pub fn read(ceilings: &Path, choices: &Path, id: &str) -> io::Result<Self> {
        Settings::read(choices)?.access(ceilings, id)
    }

    pub fn providers(&self, policy: &Scope) -> Scope {
        self.admitted().intersect(policy)
    }

    fn admitted(&self) -> Scope {
        self.choice.providers.intersect(&self.ceiling.providers)
    }

    pub fn effective(&self) -> Access {
        Access {
            id: self.choice.id.clone(),
            providers: self.admitted(),
            tools: self.choice.tools.within(self.ceiling.tools),
            depot: &self.choice.depot & &self.ceiling.depot,
            skills: &self.choice.skills & &self.ceiling.skills,
        }
    }
}
