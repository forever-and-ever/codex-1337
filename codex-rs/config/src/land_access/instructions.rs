//! The operator edits audiences. Only the publisher resolves their files.
use super::LandAccess;
use super::Settings;
use super::Skill;
use super::Skills;
use serde::Deserialize;
use serde::Serialize;
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::Path;
use std::path::PathBuf;
use std::sync::OnceLock;

/// Land labels start with a letter. This table cannot also be an installation.
pub const TABLE: &str = "__instructions";
pub const LOGICAL: &str = "/instructions";
pub const MODEL: &str = "model-instructions";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Desktop {
    Host,
    Operator,
}

impl Desktop {
    pub const ALL: [Self; 2] = [Self::Host, Self::Operator];

    pub fn key(self) -> &'static str {
        match self {
            Self::Host => "host",
            Self::Operator => "operator",
        }
    }

    pub fn directory(self, runtime: &Path) -> PathBuf {
        runtime.join(self.key()).join("instructions")
    }

    pub fn install(self, runtime: &Path) -> io::Result<()> {
        DESKTOP
            .set(self.directory(runtime))
            .map_err(|_| io::Error::other("Duplicate instruction audience"))
    }
}

static DESKTOP: OnceLock<PathBuf> = OnceLock::new();

pub fn desktop() -> Option<&'static Path> {
    DESKTOP.get().map(PathBuf::as_path)
}

pub fn managed() -> bool {
    codex_http_client::disclosure::grant_directory() == Some(Path::new("/etc/codex-grants/current"))
}

pub fn root() -> Option<&'static Path> {
    desktop().or_else(|| managed().then_some(Path::new(LOGICAL)))
}

#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(try_from = "String")]
pub struct Document(String);

impl TryFrom<String> for Document {
    type Error = &'static str;

    fn try_from(name: String) -> Result<Self, Self::Error> {
        if !super::package_name(&name) {
            return Err("Invalid instruction name");
        }
        Ok(Self(name))
    }
}

impl Document {
    pub fn name(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Library {
    pub documents: BTreeSet<Document>,
    pub skills: Skills,
}

fn entries(path: &Path) -> io::Result<Vec<fs::DirEntry>> {
    match fs::read_dir(path) {
        Ok(dir) if path.symlink_metadata()?.is_dir() => dir.collect(),
        Ok(_) => Err(io::Error::other("Indirect instruction library")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

pub(super) fn installed_skills(directory: &Path) -> io::Result<Skills> {
    let mut skills = Skills::new();
    for entry in entries(&directory.join("skills"))? {
        if entry.file_type()?.is_dir()
            && let Ok(name) = entry.file_name().into_string()
            && let Ok(skill) = Skill::try_from(name)
            && entry
                .path()
                .join("SKILL.md")
                .symlink_metadata()
                .is_ok_and(|m| m.is_file())
        {
            skills.insert(skill);
        }
    }
    Ok(skills)
}

impl Library {
    pub fn read(directory: &Path) -> io::Result<Self> {
        let mut documents = BTreeSet::new();
        for entry in entries(&directory.join("instructions"))? {
            if entry.file_type()?.is_file()
                && let Some(stem) = entry
                    .file_name()
                    .to_str()
                    .and_then(|name| name.strip_suffix(".md"))
                && let Ok(doc) = Document::try_from(stem.to_owned())
            {
                documents.insert(doc);
            }
        }
        Ok(Self {
            documents,
            skills: installed_skills(directory)?,
        })
    }
}

pub type Choices = BTreeMap<Document, bool>;

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct DesktopChoices {
    pub instructions: Choices,
    pub skills: Skills,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Policy {
    pub defaults: BTreeSet<Document>,
    pub host: DesktopChoices,
    pub operator: DesktopChoices,
    pub lands: BTreeMap<String, Choices>,
}

impl Settings {
    pub fn instructions(&self) -> io::Result<Policy> {
        self.tables
            .get(TABLE)
            .cloned()
            .map(|table| {
                table
                    .try_into()
                    .map_err(|_| io::Error::other("Check [__instructions] in lands.toml"))
            })
            .transpose()
            .map(Option::unwrap_or_default)
    }
}

impl Policy {
    pub fn desktop(&self, mode: Desktop) -> &DesktopChoices {
        match mode {
            Desktop::Host => &self.host,
            Desktop::Operator => &self.operator,
        }
    }

    pub fn desktop_mut(&mut self, mode: Desktop) -> &mut DesktopChoices {
        match mode {
            Desktop::Host => &mut self.host,
            Desktop::Operator => &mut self.operator,
        }
    }

    pub fn enabled(&self, choices: Option<&Choices>, doc: &Document) -> bool {
        choices
            .and_then(|row| row.get(doc))
            .copied()
            .unwrap_or_else(|| self.defaults.contains(doc))
    }

    pub fn project(&self, library: &Library, audience: Audience<'_>) -> Edition {
        let (row, skills) = match audience {
            Audience::Land(land) => (
                self.lands.get(&land.ceiling.id),
                &land.choice.skills & &land.ceiling.skills,
            ),
            Audience::Desktop(mode) => {
                let choice = self.desktop(mode);
                (Some(&choice.instructions), choice.skills.clone())
            }
        };
        Edition {
            documents: library
                .documents
                .iter()
                .filter(|doc| self.enabled(row, doc))
                .cloned()
                .collect(),
            skills: &library.skills & &skills,
        }
    }
}

#[derive(Clone, Copy)]
pub enum Audience<'a> {
    Land(&'a LandAccess),
    Desktop(Desktop),
}

/// The payload reader gets only the projected names, never the full inventory.
#[derive(Debug, Default)]
pub struct Edition {
    documents: BTreeSet<Document>,
    skills: Skills,
}

impl Edition {
    pub fn documents(&self) -> impl Iterator<Item = &Document> {
        self.documents.iter()
    }

    pub fn skills(&self) -> &Skills {
        &self.skills
    }
}
