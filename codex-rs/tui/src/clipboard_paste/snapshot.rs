//! Pasted file paths reserve a frontend attachment before a worker copies the pinned source.
//! Only an atomically published final file can leave the frontend in a turn.

use std::fs::File;
use std::fs::Metadata;
use std::io;
use std::io::Read;
use std::io::Seek;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::SystemTime;

use image::ImageFormat;
use uuid::Uuid;

use crate::app_event::AppEvent;
use crate::app_event_sender::AppEventSender;
use crate::tui::FrameRequester;

const DIRECTORY: &str = "clipboard";
const SNAPSHOTS: &str = "pasted";
const STAGING_PREFIX: &str = ".stage-";
const PREFIX: &str = "codex-pasted-image-";
const MAX_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_PENDING: usize = 4;
const CONTROLLER_UPLOADS: &str = "/operator/uploads/clipboard/pasted";

/// The controller's private mount is fresh for each invocation. Neither a
/// server path in restored history nor an inbox name is a published upload.
pub(crate) fn can_upload(path: &Path) -> bool {
    !crate::controller::active()
        || (path.parent() == Some(Path::new(CONTROLLER_UPLOADS))
            && id(path).is_some()
            && std::fs::symlink_metadata(path).is_ok_and(|file| file.is_file()))
}

static PENDING: Mutex<Vec<Uuid>> = Mutex::new(Vec::new());

fn open_regular_file(path: &Path) -> Option<(File, Metadata)> {
    #[cfg(unix)]
    use std::os::unix::fs::OpenOptionsExt;

    if crate::controller::active() {
        if path.parent() != Some(Path::new("/inbox")) {
            return None;
        }
    } else if !path.is_file() {
        return None;
    }
    let mut options = File::options();
    options.read(true);
    // A FIFO swapped in after the metadata check must not block terminal input.
    #[cfg(unix)]
    options.custom_flags(if crate::controller::active() {
        libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_NOCTTY
    } else {
        libc::O_NONBLOCK
    });
    let file = options.open(path).ok()?;
    let metadata = file.metadata().ok()?;
    metadata.is_file().then_some((file, metadata))
}

pub(crate) struct Source {
    file: File,
    format: ImageFormat,
    extension: &'static str,
    length: u64,
    modified: Option<SystemTime>,
}

impl Source {
    pub(crate) fn open(pasted: &str) -> Option<Self> {
        Self::from_path(&super::normalize_pasted_path(pasted)?)
    }

    pub(super) fn from_path(path: &Path) -> Option<Self> {
        let format = ImageFormat::from_path(path).ok()?;
        let (file, metadata) = open_regular_file(path)?;
        Some(Self {
            file,
            format,
            extension: format.extensions_str().first()?,
            length: metadata.len(),
            modified: metadata.modified().ok(),
        })
    }

    pub(crate) fn start(
        self,
        codex_home: &Path,
        frame: Option<FrameRequester>,
        events: &AppEventSender,
    ) -> io::Result<PathBuf> {
        if self.length > MAX_BYTES {
            return Err(io::Error::other("Image exceeds the 1 GiB input limit"));
        }
        let runtime = tokio::runtime::Handle::try_current().map_err(io::Error::other)?;
        let lease = Pending::admit(frame)?;
        let destination =
            attachment_dir(codex_home).join(format!("{PREFIX}{}.{}", lease.id, self.extension));
        let path = destination.clone();
        let events = events.clone();
        runtime.spawn_blocking(move || {
            let result = self.publish(&path);
            let id = lease.id;
            drop(lease);
            if let Err(error) = result {
                // Error payloads contain no source path or image contents.
                events.send(AppEvent::ImagePasteFailed { id, error });
            }
        });
        Ok(destination)
    }

    fn publish(self, path: &Path) -> Result<(), &'static str> {
        let directory = path.parent().ok_or("No attachment directory")?;
        let fail_write = |_| "Could not write the private image attachment";
        ensure_private_directory(directory).map_err(fail_write)?;
        let mut staged = tempfile::Builder::new()
            .prefix(STAGING_PREFIX)
            .tempfile_in(directory)
            .map_err(fail_write)?;
        let mut source = self.file.take(self.length);
        let copied = io::copy(&mut source, staged.as_file_mut())
            .map_err(|_| "Could not copy the image attachment")?;
        let metadata = source
            .get_ref()
            .metadata()
            .map_err(|_| "Could not read the image")?;
        // Renaming and unlinking do not change mtime. An observed in-place write does.
        if copied != self.length
            || metadata.len() != self.length
            || metadata.modified().ok() != self.modified
        {
            return Err("The image changed while it was being copied");
        }
        staged.as_file_mut().rewind().map_err(fail_write)?;
        image::ImageReader::with_format(io::BufReader::new(staged.as_file_mut()), self.format)
            .into_dimensions()
            .map_err(|_| "The file is not a readable image")?;
        staged.as_file().sync_data().map_err(fail_write)?;
        staged
            .persist_noclobber(path)
            .map_err(|_| "Could not publish the private image attachment")?;
        Ok(())
    }
}

/// Clipboard bitmaps pass the same upload-origin check as pasted files.
pub(super) fn publish_controller_png(png: &[u8]) -> io::Result<PathBuf> {
    let directory = Path::new(CONTROLLER_UPLOADS);
    ensure_private_directory(directory)?;
    let path = directory.join(format!("{PREFIX}{}.png", Uuid::new_v4()));
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    io::Write::write_all(&mut file, png)?;
    file.persist_noclobber(&path)?;
    Ok(path)
}

fn attachment_dir(codex_home: &Path) -> PathBuf {
    if crate::controller::active() {
        PathBuf::from(CONTROLLER_UPLOADS)
    } else {
        codex_home.join(DIRECTORY).join(SNAPSHOTS)
    }
}

fn ensure_private_directory(directory: &Path) -> io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(directory)?;
    let metadata = std::fs::symlink_metadata(directory)?;
    if !metadata.is_dir() {
        return Err(io::Error::other("Invalid image clipboard directory"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o077 != 0 {
            return Err(io::Error::other(
                "Image clipboard is not a private directory",
            ));
        }
    }
    Ok(())
}

struct Pending {
    id: Uuid,
    frame: Option<FrameRequester>,
}

impl Pending {
    fn admit(frame: Option<FrameRequester>) -> io::Result<Self> {
        let mut pending = PENDING
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if pending.len() == MAX_PENDING {
            return Err(io::Error::other("Image clipboard is busy; try again"));
        }
        let id = Uuid::new_v4();
        pending.push(id);
        Ok(Self { id, frame })
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        PENDING
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|id| *id != self.id);
        if let Some(frame) = &self.frame {
            frame.schedule_frame();
        }
    }
}

pub(crate) fn copying_any() -> bool {
    !PENDING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .is_empty()
}

fn copying(id: Uuid) -> bool {
    PENDING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .contains(&id)
}

pub(crate) fn id(path: &Path) -> Option<Uuid> {
    let parent = path.parent()?;
    if parent.file_name()?.to_str()? != SNAPSHOTS
        || parent.parent()?.file_name()?.to_str()? != DIRECTORY
    {
        return None;
    }
    Uuid::parse_str(path.file_stem()?.to_str()?.strip_prefix(PREFIX)?).ok()
}

/// There is no serializable in-flight state. The same unexposed destination identifies the
/// attachment in all draft copies; readiness depends on publication, not a late UI event.
pub(crate) fn submission_blocker<'a>(
    paths: impl IntoIterator<Item = &'a Path>,
) -> Option<&'static str> {
    for path in paths {
        let Some(id) = id(path) else { continue };
        if copying(id) {
            return Some("Image is still copying; try again when it finishes");
        }
        if !std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_file()) {
            return Some("Image paste failed; remove the attachment and paste it again");
        }
    }
    None
}

#[cfg(test)]
pub(crate) async fn wait_for_copy(path: &Path) -> io::Result<()> {
    use std::time::Duration;

    let id = id(path).ok_or_else(|| io::Error::other("not a reserved image"))?;
    tokio::time::timeout(Duration::from_secs(5), async {
        while copying(id) {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinned_source_survives_path_replacement_and_failed_copy_never_publishes()
    -> anyhow::Result<()> {
        use anyhow::Context;

        let directory = tempfile::tempdir()?;
        let home = attachment_dir(directory.path());
        let source_path = directory.path().join("source.png");
        image::RgbImage::new(2, 3).save(&source_path)?;
        let text = source_path.to_str().context("UTF-8 source path")?;
        let source = Source::open(text).context("open original image")?;
        let bytes = std::fs::read(&source_path)?;
        std::fs::remove_file(&source_path)?;
        std::fs::write(&source_path, b"replacement")?;

        let lease = Pending::admit(None)?;
        let published = home.join(format!("{PREFIX}{}.png", lease.id));
        assert!(submission_blocker([published.as_path()]).is_some());
        assert!(!published.exists());
        source.publish(&published).map_err(anyhow::Error::msg)?;
        drop(lease);
        assert_eq!(submission_blocker([published.as_path()]), None);
        assert_eq!(std::fs::read(&published)?, bytes);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&published)?.permissions().mode() & 0o077,
                0
            );
        }

        let rejected = home.join(format!("{PREFIX}{}.png", Uuid::new_v4()));
        let invalid = Source::open(text).context("open replacement")?;
        assert_eq!(
            invalid.publish(&rejected),
            Err("The file is not a readable image")
        );
        assert!(!rejected.exists());
        assert!(submission_blocker([rejected.as_path()]).is_some());
        assert_eq!(home.read_dir()?.count(), 1);
        Ok(())
    }
}
