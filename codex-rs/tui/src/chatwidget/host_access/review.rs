//! One diff, one decision. Keep the display separate from the bytes being
//! installed. Only a new file's mode can be changed on this page.
use std::cell::RefCell;
use std::time::Duration;
use std::time::Instant;

use codex_host_access::CreationMode;
use codex_host_access::Draft;
use similar::TextDiff;
use unicode_width::UnicodeWidthChar;

pub(super) struct Review {
    pub files: Vec<File>,
    pub offset: usize,
    layout: RefCell<Layout>,
}

pub(super) struct File {
    path: String,
    pub mode: Option<CreationMode>,
    heading: String,
    diff: String,
}

#[derive(Default)]
pub(super) struct Layout {
    width: u16,
    pub starts: Vec<usize>,
    pub rows: Vec<Row>,
}

pub(super) enum Row {
    Path(usize, std::ops::Range<usize>),
    Mode(usize),
    Diff(usize, std::ops::Range<usize>),
}

impl Review {
    pub fn new(draft: &Draft) -> Self {
        Self::from_changes(draft.changes())
    }

    pub fn from_changes<'a>(
        changes: impl Iterator<Item = (&'a str, &'a str, &'a str, Option<CreationMode>)>,
    ) -> Self {
        let mut config = TextDiff::configure();
        config.deadline(Instant::now() + Duration::from_millis(100));
        let files = changes
            .map(|(path, before, after, mode)| {
                let diff = if mode.is_some() && after.is_empty() {
                    "Empty file".into()
                } else {
                    config
                        .diff_lines(&visible(before), &visible(after))
                        .unified_diff()
                        .context_radius(2)
                        .to_string()
                };
                File {
                    path: path.into(),
                    heading: visible(path),
                    mode,
                    diff,
                }
            })
            .collect();
        Self {
            files,
            offset: 0,
            layout: RefCell::default(),
        }
    }

    pub fn prepare(&self, draft: &mut Draft) {
        for file in &self.files {
            if let Some(mode) = file.mode {
                draft.creation_mode(&file.path, mode);
            }
        }
    }

    pub fn next(&mut self) {
        let layout = self.layout.get_mut();
        self.offset = layout
            .starts
            .iter()
            .copied()
            .find(|&i| i > self.offset)
            .unwrap_or_default();
    }

    pub fn layout(&self, width: u16) -> std::cell::Ref<'_, Layout> {
        if self.layout.borrow().width != width {
            let mut layout = Layout {
                width,
                ..Layout::default()
            };
            for (i, file) in self.files.iter().enumerate() {
                layout.starts.push(layout.rows.len());
                wrap(&file.heading, width, |r| layout.rows.push(Row::Path(i, r)));
                if file.mode.is_some() {
                    layout.rows.push(Row::Mode(i));
                }
                wrap(&file.diff, width, |r| layout.rows.push(Row::Diff(i, r)));
            }
            self.layout.replace(layout);
        }
        self.layout.borrow()
    }

    pub fn text<'a>(&'a self, row: &Row) -> &'a str {
        match row {
            Row::Path(i, r) => &self.files[*i].heading[r.clone()],
            Row::Diff(i, r) => &self.files[*i].diff[r.clone()],
            Row::Mode(_) => "",
        }
    }
}

// Escape before diffing. In particular, a CR, terminal control, backslash,
// trailing space or missing final newline must not be visually elided.
fn visible(text: &str) -> String {
    let mut out = String::new();
    for line in text.split_inclusive('\n') {
        let content = line.strip_suffix('\n').unwrap_or(line);
        let trimmed = content.trim_end_matches(' ');
        for ch in trimmed.chars() {
            match ch {
                '"' | '\'' => out.push(ch),
                _ => out.extend(ch.escape_debug()),
            }
        }
        for _ in trimmed.len()..content.len() {
            out.push_str("\\x20");
        }
        if line.ends_with('\n') {
            out.push('\n');
        }
    }
    out
}

fn wrap(text: &str, width: u16, mut line: impl FnMut(std::ops::Range<usize>)) {
    let mut start = 0;
    let mut cells = 0;
    for (i, ch) in text.char_indices() {
        if ch == '\n' {
            line(start..i);
            start = i + 1;
            cells = 0;
            continue;
        }
        let count = ch.width().unwrap_or_default();
        if cells + count > usize::from(width) {
            line(start..i);
            start = i;
            cells = 0;
        }
        cells += count;
    }
    if start < text.len() {
        line(start..text.len());
    }
}
