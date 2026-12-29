//! A controller has one immutable routing table, including during reconnect.
//! The wire and saved addresses use installation IDs. Labels are not destinations.
use crate::RemoteAppServerEndpoint;
use crate::SshAlias;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::io;
use std::net::SocketAddr;
use std::sync::OnceLock;
use tokio::process::Command;

static ROUTES: OnceLock<Routes> = OnceLock::new();

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Installation {
    id: SshAlias,
    label: SshAlias,
    address: SocketAddr,
}

struct Routes(BTreeMap<SshAlias, Installation>);

fn denied(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, reason)
}

impl Routes {
    fn load(data: &[u8], selected: Option<&str>) -> io::Result<(Self, SshAlias)> {
        let mut names = BTreeSet::new();
        let mut routes = BTreeMap::new();
        let mut primary = None;
        for entry in serde_json::from_slice::<Vec<Installation>>(data)? {
            let id = entry.id.as_str();
            let name = entry.label.as_str();
            if id.len() != 24
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                || name.len() > 24
                || !names.insert(name.to_ascii_lowercase())
                || entry.address.port() == 0
                || entry.address.ip().is_unspecified()
                || routes.contains_key(&entry.id)
            {
                return Err(denied("invalid or duplicate land installation"));
            }
            if primary.is_none() && selected.is_none_or(|label| label == name) {
                primary = Some(entry.id.clone());
            }
            routes.insert(entry.id.clone(), entry);
        }
        let primary = primary.ok_or_else(|| denied("no matching land configured"))?;
        if selected.is_some() {
            routes.retain(|id, _| id == &primary);
        }
        Ok((Self(routes), primary))
    }

    fn lookup(&self, alias: &SshAlias) -> io::Result<&Installation> {
        self.0
            .get(alias)
            .ok_or_else(|| denied("land is not in this controller's roster"))
    }
}

/// Install before any connection or user configuration is loaded.
pub fn initialize(selected: Option<&str>) -> io::Result<RemoteAppServerEndpoint> {
    let data = std::fs::read("/etc/codex-lands/controller.json")?;
    let (routes, alias) = Routes::load(&data, selected)?;
    ROUTES
        .set(routes)
        .map_err(|_| denied("controller already initialized"))?;
    Ok(RemoteAppServerEndpoint::Ssh { alias })
}

pub fn active() -> bool {
    ROUTES.get().is_some()
}

pub fn roster() -> Option<Vec<SshAlias>> {
    Some(ROUTES.get()?.0.keys().cloned().collect())
}

impl SshAlias {
    pub fn label(&self) -> &str {
        ROUTES
            .get()
            .and_then(|routes| routes.0.get(self))
            .map_or_else(|| self.as_str(), |entry| entry.label.as_str())
    }
}

pub(crate) fn admit(endpoint: &RemoteAppServerEndpoint) -> io::Result<()> {
    if let Some(routes) = ROUTES.get() {
        let RemoteAppServerEndpoint::Ssh { alias } = endpoint else {
            return Err(denied("controller requires an enrolled SSH endpoint"));
        };
        routes.lookup(alias)?;
    }
    Ok(())
}

pub(super) fn ssh(alias: &SshAlias) -> io::Result<Command> {
    let Some(routes) = ROUTES.get() else {
        return Ok(Command::new("ssh"));
    };
    let entry = routes.lookup(alias)?;
    let id = entry.id.as_str();
    let mut command = Command::new("/usr/bin/ssh");
    command
        .env_clear()
        .args([
            "-F",
            "none",
            "-oIdentitiesOnly=yes",
            "-oIdentityAgent=none",
            "-oPreferredAuthentications=publickey",
            "-oGlobalKnownHostsFile=none",
            "-oCanonicalizeHostname=no",
            "-oEscapeChar=none",
            "-oHostKeyAlgorithms=ssh-ed25519",
        ])
        .arg(format!("-oHostKeyAlias={id}"))
        .arg(format!("-oUserKnownHostsFile=/etc/codex-lands/{id}.hosts"))
        .arg(format!("-oHostName={}", entry.address.ip()))
        .arg("-p")
        .arg(entry.address.port().to_string())
        .arg("-i")
        .arg(format!("/etc/codex-lands/{id}.key"))
        .arg("-l")
        .arg(format!("gate-{id}"));
    Ok(command)
}
