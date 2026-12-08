use std::collections::HashSet;
use std::fmt::Write as _;
use std::fs::DirBuilder;
use std::fs::File;
use std::fs::Metadata;
use std::io;
use std::io::BufReader;
use std::io::Write;
use std::ops::Range;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use codex_protocol::ThreadId;
use pulldown_cmark::Event;
use pulldown_cmark::Parser;
use pulldown_cmark::Tag;
use rustix::fs::Mode;
use rustix::fs::OFlags;
use rustix::fs::open;
use rustix::fs::openat;
use rustix::process::geteuid;
use serde::Deserialize;
use serde::Serialize;
use sha2::Digest;
use sha2::Sha256;
use tempfile::NamedTempFile;

const REVIEW_DIR: &str = "plan-reviews";

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ReviewKey {
    pub backend: String,
    pub thread_id: ThreadId,
    pub item_id: String,
}

impl ReviewKey {
    fn filename(&self) -> String {
        let mut hash = Sha256::new();
        for part in [
            self.backend.as_bytes(),
            self.thread_id.to_string().as_bytes(),
            self.item_id.as_bytes(),
        ] {
            hash.update((part.len() as u64).to_le_bytes());
            hash.update(part);
        }
        format!("{:x}.json", hash.finalize())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct ReviewNote {
    pub id: u64,
    pub range: Range<usize>,
    pub quote: String,
    pub text: String,
}

#[derive(Serialize, Deserialize)]
struct StoredReview<Notes> {
    plan_digest: [u8; 32],
    notes: Notes,
}

pub(crate) fn load(
    home: &Path,
    key: &ReviewKey,
    markdown: &str,
) -> Result<Vec<ReviewNote>, String> {
    let directory = match open_directory(&home.join(REVIEW_DIR)) {
        Ok(directory) => directory,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(format!("Cannot open plan reviews: {error}")),
    };
    read_notes(&directory, &key.filename(), markdown).map_err(|error| error.to_string())
}

pub(crate) fn save(
    home: &Path,
    key: &ReviewKey,
    markdown: &str,
    before: &[ReviewNote],
    after: &[ReviewNote],
) -> Result<(), String> {
    validate_notes(markdown, after).map_err(|error| error.to_string())?;
    let path = home.join(REVIEW_DIR);
    match DirBuilder::new().mode(0o700).create(&path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(format!("Cannot create plan reviews: {error}")),
    }
    let directory =
        open_directory(&path).map_err(|error| format!("Cannot open plan reviews: {error}"))?;
    // Lock the directory inode, not the file that the atomic replacement swaps out.
    directory
        .lock()
        .map_err(|error| format!("Cannot lock plan reviews: {error}"))?;
    let filename = key.filename();
    if read_notes(&directory, &filename, markdown).map_err(|error| error.to_string())? != before {
        return Err("Plan review changed in another window. Reopen it before editing.".to_string());
    }
    if before == after {
        return Ok(());
    }
    let review = StoredReview {
        plan_digest: Sha256::digest(markdown).into(),
        notes: after,
    };
    let mut temporary = NamedTempFile::new_in(&path)
        .map_err(|error| format!("Cannot save plan review: {error}"))?;
    let data = serde_json::to_vec(&review)
        .map_err(|error| format!("Cannot encode plan review: {error}"))?;
    temporary
        .write_all(&data)
        .and_then(|()| temporary.as_file().sync_all())
        .map_err(|error| format!("Cannot save plan review: {error}"))?;
    temporary
        .persist(path.join(filename))
        .map_err(|error| format!("Cannot replace plan review: {}", error.error))?;
    directory.sync_all().map_err(|error| {
        format!(
            "Plan review was replaced but could not be synced. Reopen it before editing: {error}"
        )
    })?;
    Ok(())
}

fn open_directory(path: &Path) -> io::Result<File> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let directory = File::from(open(path, flags, Mode::empty())?);
    require_private(&directory.metadata()?)?;
    Ok(directory)
}

fn require_private(metadata: &Metadata) -> io::Result<()> {
    if metadata.uid() != geteuid().as_raw() || metadata.mode() & 0o077 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Plan review storage must be private and owned by the current user.",
        ));
    }
    Ok(())
}

fn read_notes(directory: &File, filename: &str, markdown: &str) -> io::Result<Vec<ReviewNote>> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = match openat(directory, filename, flags, Mode::empty()) {
        Ok(file) => File::from(file),
        Err(rustix::io::Errno::NOENT) => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let metadata = file.metadata()?;
    require_private(&metadata)?;
    if !metadata.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Plan review is not a regular file.",
        ));
    }
    let stored: StoredReview<Vec<ReviewNote>> = serde_json::from_reader(BufReader::new(file))
        .map_err(|error| io::Error::other(format!("Cannot decode plan review: {error}")))?;
    let plan_digest: [u8; 32] = Sha256::digest(markdown).into();
    if stored.plan_digest != plan_digest {
        return Err(io::Error::other(
            "Plan text has changed; saved notes belong to a different version.",
        ));
    }
    validate_notes(markdown, &stored.notes)?;
    Ok(stored.notes)
}

fn validate_notes(markdown: &str, notes: &[ReviewNote]) -> io::Result<()> {
    let mut ids = HashSet::with_capacity(notes.len());
    for note in notes {
        if !ids.insert(note.id)
            || note.quote.trim().is_empty()
            || note.text.trim().is_empty()
            || markdown.get(note.range.clone()) != Some(note.quote.as_str())
        {
            return Err(io::Error::other(
                "A plan review note is empty, duplicated, or no longer matches its source.",
            ));
        }
    }
    Ok(())
}

pub(crate) fn feedback(markdown: &str, notes: &[ReviewNote]) -> Result<String, String> {
    validate_notes(markdown, notes).map_err(|error| error.to_string())?;
    if notes.is_empty() {
        return Err("Add at least one plan review note.".to_string());
    }

    let line_starts: Vec<_> = std::iter::once(0)
        .chain(markdown.match_indices('\n').map(|(offset, _)| offset + 1))
        .collect();
    let headings: Vec<_> = Parser::new(markdown)
        .into_offset_iter()
        .filter_map(|(event, range)| match event {
            Event::Start(Tag::Heading { .. }) => {
                let heading = markdown[range.clone()].lines().next()?.trim();
                Some((range.start, heading))
            }
            _ => None,
        })
        .collect();

    let mut ordered: Vec<_> = notes.iter().collect();
    ordered.sort_unstable_by_key(|note| (note.range.start, note.range.end, note.id));
    let mut message = String::from(
        "Revise the proposed plan to address these notes. Preserve the wording, headings, and order of unaffected passages. Change other passages only as needed for correctness or consistency. Return the complete revised plan, not a patch.",
    );
    for note in ordered {
        let start = note.range.start;
        let line = line_starts.partition_point(|offset| *offset <= start);
        let column = markdown[line_starts[line - 1]..start].chars().count() + 1;

        write!(
            message,
            "\n\n### Note {} — source line {line}, column {column}",
            note.id
        )
        .map_err(|error| error.to_string())?;
        let heading_count = headings.partition_point(|(offset, _)| *offset <= start);
        if let Some((_, heading)) = heading_count.checked_sub(1).map(|index| headings[index]) {
            write!(message, ", under {heading:?}").map_err(|error| error.to_string())?;
        }
        message.push_str("\n\n");
        for line in note.quote.split('\n') {
            message.push_str("> ");
            message.push_str(line);
            message.push('\n');
        }
        message.push_str("\nFeedback: ");
        message.push_str(&note.text);
    }
    Ok(message)
}

#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;
