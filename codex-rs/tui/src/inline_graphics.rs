//! Transcript thumbnails. Only pixels decoded here reach the terminal; neither a
//! filename nor an encoded image supplied by a chat is a graphics command.

mod kitty;
pub(crate) use kitty::Gallery;
pub(crate) use kitty::Placement;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use image::ImageEncoder as _;
use image::codecs::png::PngEncoder;
use std::fs::File;
use std::io::Cursor;
use std::io::Read as _;
use std::path::Path;
use std::sync::Arc;

const INPUT_BYTES: usize = 16 * 1024 * 1024;
const CELL_WIDTH: u32 = 8;
const MAX_ROWS: u16 = 16;
const MAX_COLUMNS: u16 = 72;
pub(crate) const INDENT: u16 = crate::transcript_geometry::TITLE_COLUMN;

/// Rasterize at a fixed sampling density, with the terminal's cell proportions.
/// A remote workspace never names a file on this machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Surface {
    cell_height: u32,
    local: bool,
}

impl Surface {
    pub(crate) fn new(aspect: crate::terminal_aspect::Aspect, remote: bool) -> Self {
        let width = u64::from(aspect.width.max(1));
        let height = u64::from(aspect.height) * u64::from(CELL_WIDTH);
        let cell_height = u32::try_from((height + width / 2) / width).unwrap_or(16);
        Self {
            cell_height: cell_height.clamp(4, 32),
            local: !remote,
        }
    }
}

#[derive(PartialEq, Eq)]
pub(crate) struct Picture {
    png: String,
    columns: u16,
    rows: u16,
    cell_height: u32,
}

/// The text layout owns these trailing rows. They have no offsets in the
/// source and contribute no text to copy, search, annotations or exports.
#[derive(Default, PartialEq)]
pub(crate) struct Strip {
    images: Vec<Arc<Picture>>,
    pub(crate) rows: usize,
}

impl Strip {
    pub(crate) fn bytes(&self) -> usize {
        self.images
            .iter()
            .map(|picture| picture.png.capacity())
            .sum()
    }

    pub(crate) fn at(&self, mut row: usize) -> Option<(&Arc<Picture>, u16)> {
        for picture in &self.images {
            if row < usize::from(picture.rows) {
                return Some((picture, u16::try_from(row).ok()?));
            }
            row -= usize::from(picture.rows);
        }
        None
    }
}

/// Per-entry admission budget. Work runs in the bounded transcript preparation
/// pool, never in the painter or terminal writer.
pub(crate) struct Thumbnails {
    surface: Surface,
    columns: u16,
    remaining: u8,
    strip: Strip,
}

impl Thumbnails {
    pub(crate) fn new(surface: Surface, width: u16) -> Self {
        let columns = width.saturating_sub(INDENT).min(MAX_COLUMNS);
        Self {
            surface,
            columns,
            remaining: if columns < 4 { 0 } else { 4 },
            strip: Strip::default(),
        }
    }

    pub(crate) fn finish(self) -> Strip {
        self.strip
    }

    pub(crate) fn data_url(&mut self, url: &str) {
        if let Some(header) = url.as_bytes().get(..url.len().min(96))
            && let Some(comma) = header.iter().position(|byte| *byte == b',')
            && header.starts_with(b"data:image/")
            && header[..comma].ends_with(b";base64")
        {
            self.base64(&url[comma + 1..]);
        }
    }

    pub(crate) fn base64(&mut self, encoded: &str) {
        self.add(|| {
            if encoded.len() > INPUT_BYTES.div_ceil(3) * 4 {
                return None;
            }
            STANDARD.decode(encoded).ok()
        });
    }

    pub(crate) fn local_file(&mut self, path: &Path) {
        if self.surface.local && path.is_absolute() {
            self.add(|| read_image(path));
        }
    }

    fn add(&mut self, read: impl FnOnce() -> Option<Vec<u8>>) {
        if self.remaining == 0 {
            return;
        }
        self.remaining -= 1;
        if let Some(picture) = read().and_then(|bytes| self.preview(&bytes)) {
            self.strip.rows += usize::from(picture.rows);
            self.strip.images.push(Arc::new(picture));
        }
    }

    fn preview(&self, bytes: &[u8]) -> Option<Picture> {
        if bytes.len() > INPUT_BYTES {
            return None;
        }
        let reader = image::ImageReader::new(Cursor::new(bytes))
            .with_guessed_format()
            .ok()?;
        let mut limits = image::Limits::default();
        limits.max_alloc = Some(48 * 1024 * 1024);
        limits.max_image_width = Some(8192);
        limits.max_image_height = Some(8192);
        let image = crate::image_decode::decode_oriented(reader, limits).ok()?;
        let cell_height = self.surface.cell_height;
        let pixels = image
            .thumbnail(
                image.width().min(u32::from(self.columns) * CELL_WIDTH),
                image.height().min(u32::from(MAX_ROWS) * cell_height),
            )
            .into_rgba8();
        let columns = pixels.width().div_ceil(CELL_WIDTH);
        let rows = pixels.height().div_ceil(cell_height);
        let mut padded = image::RgbaImage::new(columns * CELL_WIDTH, rows * cell_height);
        image::imageops::replace(&mut padded, &pixels, 0, 0);
        let mut png = Vec::new();
        PngEncoder::new(&mut png)
            .write_image(
                &padded,
                padded.width(),
                padded.height(),
                image::ExtendedColorType::Rgba8,
            )
            .ok()?;
        Some(Picture {
            png: STANDARD.encode(png),
            columns: u16::try_from(columns).ok()?,
            rows: u16::try_from(rows).ok()?,
            cell_height,
        })
    }
}

fn read_image(path: &Path) -> Option<Vec<u8>> {
    let mut options = File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        // A file may have been replaced by a pipe since the turn was saved.
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_NOCTTY);
    }
    let mut file = options.open(path).ok()?;
    let metadata = file.metadata().ok()?;
    let len = usize::try_from(metadata.len()).ok()?;
    if !metadata.is_file() || !(1..=INPUT_BYTES).contains(&len) {
        return None;
    }
    let mut bytes = vec![0; len];
    file.read_exact(&mut bytes).ok()?;
    Some(bytes)
}
