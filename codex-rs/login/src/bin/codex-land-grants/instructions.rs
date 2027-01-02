//! Publish a complete edition outside the credential rotation. The staging
//! directory and retired trees are never inside a worker's mount.
use super::snapshot_tree;
use super::tree;
use anyhow::Context;
use anyhow::Result;
use anyhow::ensure;
use codex_config::land_access::Skills;
use codex_config::land_access::instructions::Desktop;
use codex_config::land_access::instructions::Edition;
use codex_config::land_access::instructions::MODEL;
use rustix::fs::CWD;
use rustix::fs::RenameFlags;
use rustix::fs::renameat_with;
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::path::PathBuf;

const GUIDE: &str = include_str!("../../../../../docs/manuals/lands.md");
const DEPLOY: &str = include_str!("../../../../../docs/land-deploy.md");

pub(super) enum Target<'a> {
    Land { id: &'a str, label: &'a str },
    Desktop(Desktop),
}

impl Target<'_> {
    fn id(&self) -> &str {
        match self {
            Self::Land { id, .. } => id,
            Self::Desktop(mode) => mode.key(),
        }
    }

    fn orientation(&self) -> String {
        let mode = match self {
            Self::Land { label, .. } => {
                format!("Land: {label}. Files and tools belong to this land.")
            }
            Self::Desktop(Desktop::Host) => {
                "Host. Desktop administration commands require Operator.".into()
            }
            Self::Desktop(Desktop::Operator) => {
                "Operator. Use operator_exec only for explicit desktop administration.".into()
            }
        };
        format!(
            "{mode} For Lands, access and legacy chat migration, read /instructions/manuals/lands.md."
        )
    }
}

fn read(directory: &Path, name: &str) -> Result<String> {
    ensure!(directory.symlink_metadata()?.is_dir());
    let path = directory.join(format!("{name}.md"));
    let meta = path.symlink_metadata()?;
    ensure!(meta.is_file() && meta.nlink() == 1 && meta.len() <= 1024 * 1024);
    Ok(fs::read_to_string(path)?)
}

/// A conditional paragraph is dropped as a unit. Never resolve a name
/// against the unselected library, even to decide what to redact.
fn compose(text: &str, skills: &Skills) -> String {
    text.split("\n\n")
        .filter(|paragraph| {
            paragraph.split('$').skip(1).all(|suffix| {
                let name = suffix
                    .split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '-' | '_'))
                    .next()
                    .unwrap_or_default();
                !name.starts_with(|c: char| c.is_ascii_lowercase())
                    || skills.iter().any(|s| s.name() == name)
            })
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

type Tree = BTreeMap<PathBuf, (bool, Vec<u8>)>;

fn assemble(library: &Path, target: &Target<'_>, edition: &Edition) -> Result<Tree> {
    let mut files = Tree::new();
    let mut doctrine = Vec::new();
    let skills = edition.skills();
    let mut environment = target.orientation();
    let local = library.join("environments");
    if local.join(format!("{}.md", target.id())).try_exists()? {
        environment.push_str("\n\n");
        environment.push_str(&compose(&read(&local, target.id())?, skills));
    }
    for document in edition.documents() {
        let body = compose(
            &read(&library.join("instructions"), document.name())?,
            skills,
        );
        if document.name() == MODEL {
            files.insert("model-instructions.md".into(), (false, body.into_bytes()));
        } else {
            doctrine.push(body);
        }
    }
    for (name, text) in [
        ("AGENTS.md", doctrine.join("\n\n")),
        ("environment.md", environment),
        ("manuals/lands.md", GUIDE.to_owned()),
        ("manuals/land-deploy.md", DEPLOY.to_owned()),
    ] {
        files.insert(name.into(), (false, text.into_bytes()));
    }
    for skill in skills {
        let prefix = Path::new("skills").join(skill.name());
        let contents = tree(&library.join(&prefix))?;
        ensure!(contents.contains_key(Path::new("SKILL.md")));
        for (relative, (executable, mut bytes)) in contents {
            ensure!(
                relative == Path::new("SKILL.md")
                    || relative.file_name().is_none_or(|file| file != "SKILL.md")
            );
            if relative.extension().is_some_and(|ext| ext == "md")
                && let Ok(text) = std::str::from_utf8(&bytes)
            {
                let own = format!("skills/{}/", skill.name());
                for home in ["~/.codex", "${CODEX_HOME:-$HOME/.codex}"] {
                    let source = format!("{home}/{own}");
                    if text.contains(&source) {
                        bytes = text
                            .replace(&source, &format!("/instructions/{own}"))
                            .into_bytes();
                        break;
                    }
                }
            }
            files.insert(prefix.join(relative), (executable, bytes));
        }
    }
    Ok(files)
}

fn publish(root: &Path, destination: &Path, files: Tree) -> Result<()> {
    if destination.try_exists()? && tree(destination).is_ok_and(|active| active == files) {
        return Ok(());
    }
    let stage = tempfile::Builder::new()
        .prefix(".edition-")
        .tempdir_in(root)?;
    let ready = stage.path().join("ready");
    snapshot_tree(stage.path(), &ready, files)?;
    if !ready.join("skills").exists() {
        fs::create_dir(ready.join("skills"))?;
        fs::set_permissions(ready.join("skills"), fs::Permissions::from_mode(0o755))?;
    }
    if destination.try_exists()? {
        ensure!(destination.symlink_metadata()?.is_dir());
        renameat_with(CWD, &ready, CWD, destination, RenameFlags::EXCHANGE)?;
    } else {
        fs::rename(ready, destination)?;
    }
    Ok(())
}

pub(super) fn replace(
    root: &Path,
    library: &Path,
    target: &Target<'_>,
    edition: Option<Edition>,
) -> Result<()> {
    let directory = root.join(target.id());
    fs::create_dir_all(&directory)?;
    ensure!(directory.symlink_metadata()?.is_dir());
    let destination = directory.join("instructions");
    let result = edition
        .context("Invalid instruction selection")
        .and_then(|selected| assemble(library, target, &selected))
        .and_then(|files| publish(root, &destination, files));
    if result.is_err() && destination.try_exists()? {
        let retired = tempfile::tempdir_in(root)?;
        fs::rename(&destination, retired.path().join("withdrawn"))?;
    }
    // The former publisher exclusively owned this runtime directory.
    let previous = directory.join("skills");
    if previous.try_exists()? {
        let retired = tempfile::tempdir_in(root)?;
        fs::rename(previous, retired.path().join("previous"))?;
    }
    result
}
