//! A request is inert data. The operator chooses the reviewed release and Git adapter.
use crate::tui::FrameRequester;
use codex_app_server_client::land;
use codex_config::land_access::Access;
use codex_config::land_access::Skills;
use codex_config::land_access::Tools;
use codex_config::land_access::Workers;
use codex_http_client::disclosure::Scope;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;
use serde_json::json;
use std::io;
use std::io::ErrorKind;
use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::io::AsyncWriteExt;
use tokio::net::UnixStream;
use tokio::sync::oneshot;

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Git {
    None,
    Developer,
}

#[derive(Clone, Deserialize, Serialize)]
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

#[derive(Clone, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Action {
    Create(Request),
    Open { id: String, name: String },
}

#[derive(Deserialize)]
#[serde(tag = "status", rename_all = "lowercase", deny_unknown_fields)]
pub(crate) enum Receipt {
    Ready { id: String },
    Opened,
    Error { message: String },
}

pub(crate) type Pending = oneshot::Receiver<io::Result<Receipt>>;

impl Action {
    pub(crate) fn start(&self, endpoint: &Path, frames: FrameRequester) -> Pending {
        let (send, receive) = oneshot::channel();
        let action = self.clone();
        let path = endpoint.to_owned();
        tokio::spawn(async move {
            let result = tokio::time::timeout(Duration::from_secs(600), action.submit(path))
                .await
                .unwrap_or_else(|_| Err(io::Error::from(ErrorKind::TimedOut)));
            if send.send(result).is_ok() {
                frames.schedule_frame();
            }
        });
        receive
    }

    async fn submit(self, path: PathBuf) -> io::Result<Receipt> {
        let mut stream = UnixStream::connect(path).await?;
        stream.write_all(&serde_json::to_vec(&self)?).await?;
        stream.shutdown().await?;
        let mut reply = Vec::new();
        stream.take(4097).read_to_end(&mut reply).await?;
        if reply.len() > 4096 {
            return Err(io::Error::from(ErrorKind::InvalidData));
        }
        Ok(serde_json::from_slice(&reply)?)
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
        skills: Skills::new(),
    };
    let credentials = match git {
        Git::None => json!({"mode": "none"}),
        Git::Developer => json!({
            "mode": "developer",
            "signing": "fresh-land-key",
            "transport": "shared-repository-login",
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
