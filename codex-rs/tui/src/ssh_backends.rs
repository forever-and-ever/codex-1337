//! Laptop-authorized SSH backends. A project, profile or remote server cannot add a destination.
use crate::AppServerTarget;
use crate::backend_id::BackendId;
use codex_app_server_client::RemoteAppServerEndpoint;
use codex_app_server_client::SshAlias;
use serde::Deserialize;
use std::collections::BTreeSet;
use std::io;
use std::path::Path;

#[derive(Default, Deserialize)]
struct SshConfig {
    #[serde(default)]
    tui: SshTuiConfig,
}

#[derive(Default, Deserialize)]
struct SshTuiConfig {
    #[serde(default)]
    ssh_backends: Vec<String>,
}

// The reload host must make the same authorization decision as its worker. Its
// input is the base user file, not the effective project/profile/CLI config.
pub(crate) fn user_ssh_aliases(codex_home: &Path) -> io::Result<Vec<SshAlias>> {
    if let Some(aliases) = codex_app_server_client::land::roster() {
        return Ok(aliases);
    }
    if codex_install_context::host_session::active() {
        return Ok(Vec::new());
    }
    let text = match std::fs::read_to_string(codex_home.join("config.toml")) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let config: SshConfig = toml::from_str(&text).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid user config for SSH backends",
        )
    })?;
    let mut aliases = BTreeSet::new();
    for name in config.tui.ssh_backends {
        let alias = name.parse::<SshAlias>().map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid OpenSSH alias in tui.ssh_backends",
            )
        })?;
        aliases.insert(alias);
    }
    Ok(aliases.into_iter().collect())
}

pub(crate) fn ssh_alias(target: &AppServerTarget) -> Option<&SshAlias> {
    match target {
        AppServerTarget::Remote {
            endpoint: RemoteAppServerEndpoint::Ssh { alias },
        } => Some(alias),
        _ => None,
    }
}

pub(crate) struct SshBackends {
    primary: (BackendId, AppServerTarget),
    peers: Vec<(BackendId, SshAlias)>,
}

impl SshBackends {
    pub(crate) fn new(primary: BackendId, target: AppServerTarget, aliases: Vec<SshAlias>) -> Self {
        // --remote is exclusive. A land controller starts with a remote primary.
        let combined = !matches!(target, AppServerTarget::Remote { .. })
            || codex_app_server_client::land::active();
        let peers = aliases
            .into_iter()
            .filter(|alias| combined && Some(alias) != ssh_alias(&target))
            .map(|alias| (BackendId::new(), alias))
            .collect();
        Self {
            primary: (primary, target),
            peers,
        }
    }

    /// On reload the live session can be a peer, not the laptop's launch backend.
    pub(crate) fn for_launch(
        active: BackendId,
        target: AppServerTarget,
        primary_on_reload: Option<AppServerTarget>,
        aliases: Vec<SshAlias>,
    ) -> io::Result<Self> {
        let Some(primary) = primary_on_reload else {
            return Ok(Self::new(active, target, aliases));
        };
        let AppServerTarget::Remote {
            endpoint: RemoteAppServerEndpoint::Ssh { alias },
        } = target
        else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "restored backend is not SSH",
            ));
        };
        let mut backends = Self::new(BackendId::new(), primary, aliases);
        let (id, _) = backends
            .peers
            .iter_mut()
            .find(|(_, peer)| *peer == alias)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "restored SSH backend is no longer configured",
                )
            })?;
        *id = active;
        Ok(backends)
    }

    pub(crate) fn primary_id(&self) -> BackendId {
        self.primary.0
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (BackendId, &SshAlias)> {
        self.peers.iter().map(|(id, alias)| (*id, alias))
    }

    pub(crate) fn name(&self, backend: BackendId) -> Option<&str> {
        self.address(backend).map(SshAlias::label)
    }

    pub(crate) fn address(&self, backend: BackendId) -> Option<&SshAlias> {
        if backend == self.primary.0
            && let AppServerTarget::Remote {
                endpoint: RemoteAppServerEndpoint::Ssh { alias },
            } = &self.primary.1
        {
            return Some(alias);
        }
        self.iter()
            .find(|(id, _)| *id == backend)
            .map(|(_, alias)| alias)
    }

    pub(crate) fn target(&self, backend: BackendId) -> Option<AppServerTarget> {
        if backend == self.primary.0 {
            return Some(self.primary.1.clone());
        }
        self.iter()
            .find(|(id, _)| *id == backend)
            .map(|(_, alias)| AppServerTarget::Remote {
                endpoint: RemoteAppServerEndpoint::Ssh {
                    alias: alias.clone(),
                },
            })
    }
}

#[cfg(test)]
impl Default for SshBackends {
    fn default() -> Self {
        Self::new(BackendId::new(), AppServerTarget::Embedded, Vec::new())
    }
}
