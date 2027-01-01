//! The controller writes only choices. A separate, read-only directory enrolls
//! each editable installation and limits the settings it can accept.
use codex_app_server_client::AppServerRequestHandle;
use codex_app_server_protocol::ApprovalsReviewer;
use codex_app_server_protocol::AskForApproval;
use codex_app_server_protocol::ThreadStartParams;
use codex_config::land_access::Access;
use codex_config::land_access::FILE;
use codex_config::land_access::LandAccess;
use codex_config::land_access::Settings;
use codex_config::land_access::Skill;
use codex_config::land_access::Tools;
use codex_config::land_access::Worker;
use codex_config::land_access::Workers;
use codex_protocol::models::BUILT_IN_PERMISSION_PROFILE_DANGER_FULL_ACCESS;
use codex_protocol::models::BUILT_IN_PERMISSION_PROFILE_READ_ONLY;
use codex_protocol::models::BUILT_IN_PERMISSION_PROFILE_WORKSPACE;
use std::fs::File;
use std::io;
use std::io::Write;
use std::path::Path;
use tempfile::NamedTempFile;

#[derive(Clone, Copy)]
pub(crate) struct Store<'a> {
    pub(crate) ceilings: &'a Path,
    pub(crate) choices: &'a Path,
}

pub(crate) fn desktop() -> Store<'static> {
    Store {
        ceilings: Path::new("/etc/codex-lands/access"),
        choices: Path::new("/operator/settings"),
    }
}

impl Store<'_> {
    pub(crate) fn depot(self) -> io::Result<(Workers, Workers)> {
        let candidates = match std::fs::read_dir(self.ceilings.join("depot")) {
            Ok(dir) => dir,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Default::default()),
            Err(error) => return Err(error),
        };
        let mut available = Workers::new();
        for entry in candidates {
            let entry = entry?;
            if !entry.file_type()?.is_dir()
                || entry.file_name().as_encoded_bytes().starts_with(b".")
            {
                continue;
            }
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| io::Error::other("Invalid Depot namespace"))?;
            available.insert(Worker::try_from(name).map_err(io::Error::other)?);
        }
        let defaults = available
            .iter()
            .filter(|worker| {
                matches!(
                    worker.name(),
                    "lsp" | "jira_at_home" | "papercuts" | "vauban"
                )
            })
            .cloned()
            .collect();
        Ok((available, defaults))
    }

    pub(crate) fn load(self, id: &str) -> io::Result<Option<LandAccess>> {
        match LandAccess::read(self.ceilings, self.choices, id) {
            Ok(access) => Ok(Some(access)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let file = format!("{id}.json");
                if self.ceilings.join(file).try_exists()? {
                    return Err(io::Error::other("Incomplete land access policy"));
                }
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    pub(crate) fn save(self, snapshot: &LandAccess, choice: &Access) -> io::Result<()> {
        let directory = File::open(self.choices)?;
        directory.try_lock().map_err(io::Error::from)?;
        let path = self.choices.join(FILE);
        let settings = Settings::read(self.choices)?;
        if settings.access(self.ceilings, &snapshot.ceiling.id)? != *snapshot {
            return Err(io::Error::other("Access changed. Reopen /lands."));
        }
        if choice.id != snapshot.ceiling.id
            || choice.tools > snapshot.ceiling.tools
            || !choice.depot.is_subset(&snapshot.ceiling.depot)
            || !choice.skills.is_subset(&snapshot.ceiling.skills)
            || choice.providers.intersect(&snapshot.ceiling.providers) != choice.providers
        {
            return Err(io::Error::other("Outside the installed limits"));
        }

        let mut doc = settings
            .source()
            .parse::<toml_edit::DocumentMut>()
            .map_err(|_| io::Error::other("Check lands.toml"))?;
        let row = doc
            .get_mut(&snapshot.label)
            .and_then(toml_edit::Item::as_table_like_mut)
            .ok_or_else(|| io::Error::other("Check the land section in lands.toml"))?;
        let old = &snapshot.choice;
        if choice.providers != old.providers {
            let scope = row
                .get_mut("providers")
                .and_then(toml_edit::Item::as_table_like_mut)
                .ok_or_else(|| io::Error::other("Check providers in lands.toml"))?;
            for (key, value) in [
                ("chatgpt", choice.providers.chatgpt),
                ("claude", choice.providers.claude),
                ("openrouter", choice.providers.openrouter),
            ] {
                set(scope, key, value.into());
            }
        }
        if choice.tools != old.tools {
            set(
                row,
                "tools",
                toml::Value::try_from(choice.tools)
                    .map_err(io::Error::other)?
                    .as_str()
                    .ok_or_else(|| io::Error::other("Invalid permissions preset"))?
                    .into(),
            );
        }
        if choice.depot != old.depot {
            set(
                row,
                "depot",
                choice
                    .depot
                    .iter()
                    .map(Worker::name)
                    .collect::<toml_edit::Array>()
                    .into(),
            );
        }
        if choice.skills != old.skills {
            set(
                row,
                "skills",
                choice
                    .skills
                    .iter()
                    .map(Skill::name)
                    .collect::<toml_edit::Array>()
                    .into(),
            );
        }
        let file = NamedTempFile::new_in(self.choices)?;
        file.as_file().write_all(doc.to_string().as_bytes())?;
        file.as_file().sync_all()?;
        if std::fs::read_to_string(&path)? != settings.source() {
            return Err(io::Error::other("lands.toml changed. Reopen /lands."));
        }
        file.persist(path)?;
        directory.sync_all()?;
        Ok(())
    }
}

fn set(row: &mut dyn toml_edit::TableLike, key: &str, mut value: toml_edit::Value) {
    if let Some(before) = row.get(key).and_then(toml_edit::Item::as_value) {
        *value.decor_mut() = before.decor().clone();
    }
    row.insert(key, toml_edit::value(value));
}

pub(crate) fn apply_defaults(
    handle: &AppServerRequestHandle,
    params: &mut ThreadStartParams,
) -> io::Result<()> {
    if let AppServerRequestHandle::Remote(remote) = handle
        && let Some(id) = remote.local_land()
    {
        desktop().apply(id.as_str(), params)?;
    }
    Ok(())
}

impl Store<'_> {
    pub(crate) fn apply(self, id: &str, params: &mut ThreadStartParams) -> io::Result<()> {
        if params.ambient_permissions
            && let Some(access) = self.load(id)?
        {
            apply_preset(params, access.effective().tools);
        }
        Ok(())
    }
}

fn apply_preset(params: &mut ThreadStartParams, tools: Tools) {
    let (profile, approval) = match tools {
        Tools::ReadOnly => (
            BUILT_IN_PERMISSION_PROFILE_READ_ONLY,
            AskForApproval::OnRequest,
        ),
        Tools::Workspace => (
            BUILT_IN_PERMISSION_PROFILE_WORKSPACE,
            AskForApproval::OnRequest,
        ),
        Tools::Ask | Tools::Guardian => (
            codex_config::land_access::REVIEWED,
            AskForApproval::OnRequest,
        ),
        Tools::FullAccess => (
            BUILT_IN_PERMISSION_PROFILE_DANGER_FULL_ACCESS,
            AskForApproval::Never,
        ),
    };
    params.permissions = Some(profile.to_owned());
    params.sandbox = None;
    params.approval_policy = Some(approval);
    params.approvals_reviewer = Some(match tools {
        Tools::Guardian => ApprovalsReviewer::AutoReview,
        _ => ApprovalsReviewer::User,
    });
}
