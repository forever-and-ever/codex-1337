//! The codex-1337 distribution an executable was installed from.
//!
//! `scripts/install-local` publishes immutable bundles
//! `<distributions>/<identity>/{bin/,distribution}` and links the installed
//! release as `<distributions>/current`. Each channel owns its root:
//! `codex-1337/distributions` for production, `codex-1337/staging/distributions`
//! for staging, so neither channel's cleanup can collect the other's bundles.
//! The `distribution` manifest holds `key=value` lines; a trial build's
//! carries `channel=staging`.
//!
//! Staging runs its own daemon beside production's, so a broken trial build
//! cannot take other conversations down. Both share the Codex home:
//! configuration, credentials, sessions and the `SQLite` state. Only the daemon's
//! runtime files differ. The channel is a property of the installed bundle, not
//! of the environment, so commands that agents run never inherit it.

use std::io;
use std::io::Read;
use std::path::Path;
use std::path::PathBuf;
use std::sync::LazyLock;

const MANIFEST_FILENAME: &str = "distribution";
const MANIFEST_LIMIT: u64 = 4096;

static RUNNING: LazyLock<Option<Distribution>> = LazyLock::new(|| {
    match std::env::current_exe().and_then(|executable| Distribution::of(&executable)) {
        Ok(distribution) => distribution,
        Err(error) => {
            tracing::warn!(%error, "cannot read the running Codex distribution");
            None
        }
    }
});

/// The installed release a process belongs to.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Channel {
    Production,
    /// A trial build serving its own daemon beside production.
    Staging,
}

impl Channel {
    /// A pinned desktop snapshot has a manifest but no update target.
    pub fn desktop(executable: &Path) -> io::Result<Option<Self>> {
        let Some(root) = executable.parent().and_then(Path::parent) else {
            return Ok(None);
        };
        Ok(Distribution::read_manifest(root)?.map(|(channel, _)| channel))
    }

    /// The running executable's channel; uninstalled builds are production.
    pub fn current() -> Self {
        Distribution::running().map_or(Self::Production, Distribution::channel)
    }

    /// Root of this channel's daemon runtime files under `codex_home`.
    pub fn daemon_home(self, codex_home: &Path) -> PathBuf {
        match self {
            Self::Production => codex_home.to_path_buf(),
            Self::Staging => codex_home.join("staging"),
        }
    }
}

/// An installed bundle, as its manifest describes it.
#[derive(Debug, Eq, PartialEq)]
pub struct Distribution {
    entrypoint: PathBuf,
    channel: Channel,
    tui_revision: Option<u64>,
}

impl Distribution {
    /// The running executable's distribution, absent for an uninstalled build.
    pub fn running() -> Option<&'static Self> {
        RUNNING.as_ref()
    }

    /// The distribution holding `executable`, absent for an uninstalled build.
    pub fn of(executable: &Path) -> io::Result<Option<Self>> {
        let Some(bundle) = executable
            .parent()
            .filter(|bin| bin.file_name().is_some_and(|name| name == "bin"))
            .and_then(Path::parent)
        else {
            return Ok(None);
        };
        let Some(distributions) = bundle.parent().filter(|parent| {
            parent
                .file_name()
                .is_some_and(|name| name == "distributions")
        }) else {
            return Ok(None);
        };
        let Some((channel, tui_revision)) = Self::read_manifest(bundle)? else {
            return Ok(None);
        };
        Ok(Some(Self {
            entrypoint: if executable.ends_with("bin/codex-land") {
                distributions.join("switch/current/bin/codex-land")
            } else {
                distributions.join("current/bin/codex")
            },
            channel,
            tui_revision,
        }))
    }

    /// Pinned workers and Host have a manifest but no update root.
    pub fn running_revision() -> Option<u64> {
        static REVISION: LazyLock<Option<u64>> = LazyLock::new(|| {
            if let Some(bundle) = Distribution::running() {
                return bundle.tui_revision();
            }
            let executable = std::env::current_exe().ok()?;
            Distribution::pinned_revision(&executable)
        });
        *REVISION
    }

    // Read the running image's manifest, never the mutable channel selector.
    // The desktop Host and the two mounted entrypoints own no reload target.
    fn pinned_revision(executable: &Path) -> Option<u64> {
        let bundle = executable.parent()?.parent()?;
        let host =
            executable.ends_with("bin/codex") && bundle.parent()?.ends_with("channels/production");
        if host
            || matches!(
                executable.to_str()?,
                "/opt/bin/codex-land" | "/opt/bin/backend"
            )
        {
            Self::read_manifest(bundle).ok()??.1
        } else {
            None
        }
    }

    fn read_manifest(bundle: &Path) -> io::Result<Option<(Channel, Option<u64>)>> {
        let mut manifest = String::new();
        match std::fs::File::open(bundle.join(MANIFEST_FILENAME)) {
            Ok(file) => file.take(MANIFEST_LIMIT).read_to_string(&mut manifest)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let mut channel = Channel::Production;
        let mut tui_revision = None;
        for field in manifest.lines().filter_map(|line| line.split_once('=')) {
            match field {
                ("channel", "staging") => channel = Channel::Staging,
                ("channel", channel) => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("unknown distribution channel `{channel}`"),
                    ));
                }
                ("tui_revision", revision) => {
                    tui_revision = Some(
                        revision
                            .parse()
                            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?,
                    );
                }
                _ => {}
            }
        }
        Ok(Some((channel, tui_revision)))
    }

    pub fn channel(&self) -> Channel {
        self.channel
    }

    /// The number `scripts/tui_revision.py` assigned to this bundle's binary.
    pub fn tui_revision(&self) -> Option<u64> {
        self.tui_revision
    }

    /// The executable of the latest release installed beside this bundle.
    pub fn entrypoint(&self) -> PathBuf {
        self.entrypoint.clone()
    }
}

#[cfg(test)]
#[path = "distribution_tests.rs"]
mod tests;
