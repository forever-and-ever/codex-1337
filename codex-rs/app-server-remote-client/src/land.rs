//! A controller has one immutable routing table, including during reconnect.
//! The wire and saved addresses use installation IDs. Labels are not destinations.
use crate::RemoteAppServerEndpoint;
use crate::SshAlias;
use codex_utils_absolute_path::AbsolutePathBuf;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::io;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::OnceLock;
use tokio::process::Command;

static ROUTES: OnceLock<Routes> = OnceLock::new();

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Installation {
    id: SshAlias,
    label: SshAlias,
    address: Address,
    directory: AbsolutePathBuf,
    // Consumed by the operator launcher only. A view never selects a transport.
    #[serde(rename = "view")]
    _view: Option<DesktopView>,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum DesktopView {
    Home,
    Projects,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Address {
    Local,
    #[serde(untagged)]
    Ssh(SocketAddr),
}

struct Routes {
    by_id: BTreeMap<SshAlias, Installation>,
    order: Vec<SshAlias>,
}

fn denied(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, reason)
}

impl Routes {
    fn load(data: &[u8], selected: Option<&str>) -> io::Result<(Self, SshAlias)> {
        let mut names = BTreeSet::new();
        let mut routes = BTreeMap::new();
        let mut order = Vec::new();
        for entry in serde_json::from_slice::<Vec<Installation>>(data)? {
            let id = entry.id.as_str();
            let name = entry.label.as_str();
            if id.len() != 24
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                || name.len() > 24
                || name.eq_ignore_ascii_case("host")
                || !names.insert(name.to_ascii_lowercase())
                || matches!(entry.address, Address::Ssh(addr) if addr.port() == 0 || addr.ip().is_unspecified())
                || routes.contains_key(&entry.id)
            {
                return Err(denied("invalid or duplicate land installation"));
            }
            if selected.is_none_or(|label| label == name) {
                order.push(entry.id.clone());
            }
            routes.insert(entry.id.clone(), entry);
        }
        let primary = order
            .first()
            .ok_or_else(|| denied("no matching land configured"))?
            .clone();
        if selected.is_some() {
            routes.retain(|id, _| id == &primary);
        }
        Ok((
            Self {
                by_id: routes,
                order,
            },
            primary,
        ))
    }

    fn lookup(&self, alias: &SshAlias) -> io::Result<&Installation> {
        self.by_id
            .get(alias)
            .ok_or_else(|| denied("land is not in this controller's roster"))
    }
}

/// Validate against the operator's full roster, not a controller's --land filter.
pub fn check_addition(data: &[u8], id: &str, name: &str) -> io::Result<()> {
    let (routes, _) = Routes::load(data, None)?;
    if routes
        .by_id
        .values()
        .any(|entry| entry.id.as_str() == id || entry.label.as_str().eq_ignore_ascii_case(name))
    {
        return Err(denied("land name or ID already in use"));
    }
    Ok(())
}

/// Install before any connection or user configuration is loaded.
pub fn initialize(selected: Option<&str>) -> io::Result<(RemoteAppServerEndpoint, PathBuf)> {
    let data = std::fs::read("/etc/codex-lands/controller.json")?;
    let (routes, alias) = Routes::load(&data, selected)?;
    let directory = routes.lookup(&alias)?.directory.to_path_buf();
    ROUTES
        .set(routes)
        .map_err(|_| denied("controller already initialized"))?;
    Ok((RemoteAppServerEndpoint::Ssh { alias }, directory))
}

impl crate::RemoteAppServerRequestHandle {
    /// Local authority comes from the connection, never from server metadata or focus.
    pub fn local_land(&self) -> Option<&'static SshAlias> {
        self.local_land
    }
}

pub fn active() -> bool {
    ROUTES.get().is_some()
}

/// Only the desktop's own local installations share its account defaults.
pub fn is_local(alias: &SshAlias) -> bool {
    ROUTES
        .get()
        .and_then(|routes| routes.by_id.get(alias))
        .is_some_and(|entry| matches!(entry.address, Address::Local))
}

pub fn roster() -> Option<Vec<SshAlias>> {
    Some(ROUTES.get()?.by_id.keys().cloned().collect())
}

/// Display the frozen registry in operator order, independent of connection order.
pub fn installations() -> Option<&'static [SshAlias]> {
    Some(&ROUTES.get()?.order)
}

impl SshAlias {
    pub fn land_directory(&self) -> Option<&'static AbsolutePathBuf> {
        Some(&ROUTES.get()?.by_id.get(self)?.directory)
    }

    /// Unlike SSH labels and connection slots, installation IDs stay bound
    /// to the same recipient across renderer replacements.
    pub fn land_socket_name(&self) -> Option<String> {
        let entry = ROUTES.get()?.by_id.get(self)?;
        Some(format!("land-{}.sock", entry.id.as_str()))
    }

    pub fn local_land(&self) -> Option<&'static Self> {
        let entry = ROUTES.get()?.by_id.get(self)?;
        matches!(entry.address, Address::Local).then_some(&entry.id)
    }

    pub fn label(&self) -> &str {
        ROUTES
            .get()
            .and_then(|routes| routes.by_id.get(self))
            .map_or_else(|| self.as_str(), |entry| entry.label.as_str())
    }
}

/// Resolve a logical installation only at connection time. No caller can
/// substitute an arbitrary socket, including after an SSH failure.
pub(crate) fn resolve(
    endpoint: RemoteAppServerEndpoint,
) -> io::Result<(RemoteAppServerEndpoint, Option<&'static SshAlias>)> {
    let Some(routes) = ROUTES.get() else {
        return Ok((endpoint, None));
    };
    // The supervisor owns the upstream connection. Its renderer can use
    // only that installation's socket in this window's private IPC directory.
    #[cfg(target_os = "linux")]
    if let RemoteAppServerEndpoint::UnixSocket { socket_path } = &endpoint {
        let directory = std::env::var_os("CODEX_UI_HOST")
            .map(PathBuf::from)
            .ok_or_else(|| denied("missing UI supervisor"))?;
        let root = codex_uds::shared_daemon_socket_directory()?;
        if directory.parent() == Some(root.as_path())
            && directory
                .file_name()
                .is_some_and(|name| name.as_encoded_bytes().starts_with(b"ui-"))
            && let Some(id) = routes.by_id.keys().find(|id| {
                id.land_socket_name()
                    .is_some_and(|name| directory.join(name) == socket_path.as_path())
            })
        {
            return Ok((endpoint, id.local_land()));
        }
        return Err(denied("not an enrolled UI socket"));
    }
    let RemoteAppServerEndpoint::Ssh { alias } = &endpoint else {
        return Err(denied("controller requires an enrolled installation"));
    };
    let entry = routes.lookup(alias)?;
    match entry.address {
        Address::Local => Ok((
            RemoteAppServerEndpoint::UnixSocket {
                socket_path: AbsolutePathBuf::from_absolute_path(format!(
                    "/run/codex-lands/gate-{}.sock",
                    alias.as_str()
                ))?,
            },
            Some(&entry.id),
        )),
        Address::Ssh(_) => Ok((endpoint, None)),
    }
}

pub(super) fn ssh(alias: &SshAlias) -> io::Result<Command> {
    let Some(routes) = ROUTES.get() else {
        return Ok(Command::new("ssh"));
    };
    let Address::Ssh(address) = routes.lookup(alias)?.address else {
        return Err(denied("local installations do not use SSH"));
    };
    let id = alias.as_str();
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
        .arg(format!("-oHostName={}", address.ip()))
        .arg("-p")
        .arg(address.port().to_string())
        .arg("-i")
        .arg(format!("/etc/codex-lands/{id}.key"))
        .arg("-l")
        .arg(format!("gate-{id}"));
    Ok(command)
}
