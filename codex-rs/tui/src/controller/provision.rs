//! A request is inert data. The operator chooses the reviewed release and Git adapter.
use codex_app_server_client::land;
use codex_http_client::disclosure::Scope;
use codex_http_client::land_access::Access;
use codex_http_client::land_access::Tools;
use codex_http_client::land_access::Workers;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;
use serde_json::json;
use std::fs;
use std::io;
use std::path::Path;
use tempfile::NamedTempFile;

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Git {
    None,
    Developer,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    pub(crate) name: String,
    pub(crate) providers: Scope,
    pub(crate) git: Git,
    pub(crate) depot: Workers,
}

pub(crate) fn validate(name: &str) -> io::Result<()> {
    if name.len() > 24
        || !name.starts_with(|c: char| c.is_ascii_alphabetic())
        || name
            .split('-')
            .any(|part| part.is_empty() || !part.bytes().all(|c| c.is_ascii_alphanumeric()))
    {
        return Err(io::Error::other(
            "Use up to 24 letters, digits or hyphens. Start with a letter.",
        ));
    }
    if name.eq_ignore_ascii_case("host") {
        return Err(io::Error::other("Host is reserved"));
    }
    Ok(())
}

impl Request {
    pub(crate) fn save(&self, directory: &Path) -> io::Result<String> {
        validate(&self.name)?;
        let name = format!("{}.json", self.name.to_ascii_lowercase());
        fs::create_dir_all(directory)?;
        let file = NamedTempFile::new_in(directory)?;
        serde_json::to_writer(file.as_file(), self)?;
        file.as_file().sync_all()?;
        file.persist_noclobber(directory.join(&name))
            .map_err(|error| {
                if error.error.kind() == io::ErrorKind::AlreadyExists {
                    io::Error::other("A request for this name already exists")
                } else {
                    error.error
                }
            })?;
        fs::File::open(directory)?.sync_all()?;
        Ok(name)
    }
}

pub fn land_plan(roster: &[u8], request: &[u8]) -> io::Result<Value> {
    let Request {
        name,
        providers,
        git,
        depot,
    } = serde_json::from_slice(request)?;
    validate(&name)?;
    let id = format!("{:024x}", rand::random::<u128>() >> 32);
    land::check_addition(roster, &id, &name)?;
    let login = format!("codex-{}", name.to_ascii_lowercase());
    let access = Access {
        id,
        providers,
        tools: Tools::FullAccess,
        depot,
    };
    let credentials = match git {
        Git::None => json!({"mode": "none"}),
        Git::Developer => json!({
            "mode": "developer",
            "signing": "fresh-land-key",
            "transport": "fresh-land-credential",
            "repositories": "operator-selection",
        }),
    };
    Ok(json!({
        "recipe": "managed-land-v1",
        "locked_user": login,
        "scratch": format!("/data/{login}"),
        "git": credentials,
        "initial_access": access,
        "append_after_checks": {
            "id": access.id,
            "label": name,
            "address": "local",
            "directory": format!("/home/{login}/programming"),
        },
    }))
}
