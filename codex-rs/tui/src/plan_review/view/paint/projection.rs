//! Display text in reading order, anchored to the immutable plan.
//! Copied runs map byte-for-byte; a replacement (e.g. an entity) selects its source token.
use std::ops::Range;

use pulldown_cmark::CowStr;
use pulldown_cmark::Event;
use pulldown_cmark::Options;
use pulldown_cmark::Parser;
use pulldown_cmark::Tag;
use ratatui::style::Style;

use crate::warpaint::Figure;

#[derive(Default)]
pub(super) struct Projection {
    pub(super) display: String,
    pub(super) runs: Vec<Run>,
}

pub(super) struct Run {
    pub(super) display: Range<usize>,
    source: Range<usize>,
    copied: bool,
    pub(super) style: Style,
}

impl Run {
    pub(super) fn start(&self, byte: usize) -> usize {
        if self.copied {
            self.source.start + (byte - self.display.start)
        } else {
            self.source.start
        }
    }

    pub(super) fn end(&self, byte: usize) -> usize {
        if self.copied {
            self.source.start + (byte - self.display.start)
        } else {
            self.source.end
        }
    }
}

impl Projection {
    pub(super) fn literal(source: &str) -> Self {
        let mut result = Self::default();
        result.push(source, 0..source.len(), true, Style::default());
        result
    }

    pub(super) fn markdown(source: &str) -> Self {
        let mut builder = Builder {
            source,
            pieces: Vec::new(),
        };
        let mut styles = Vec::new();
        let options = Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
        for (event, span) in Parser::new_ext(source, options).into_offset_iter() {
            let style = styles.last().copied().unwrap_or_else(Style::default);
            match event {
                Event::Start(tag) => {
                    if tag == Tag::Item {
                        builder.list_marker(span.start, style);
                    }
                    let nested = match tag {
                        Tag::Heading { .. } => style.fg(Figure::Label.color()).bold(),
                        Tag::CodeBlock(_) => style.fg(Figure::Code.color()),
                        Tag::Link { .. } | Tag::Image { .. } => {
                            style.fg(Figure::Link.color()).underlined()
                        }
                        Tag::BlockQuote => style.fg(Figure::InkMuted.color()),
                        Tag::Emphasis => style.italic(),
                        Tag::Strong => style.bold(),
                        Tag::Strikethrough => style.crossed_out(),
                        _ => style,
                    };
                    styles.push(nested);
                }
                Event::End(_) => {
                    styles.pop();
                }
                Event::Text(text) | Event::Html(text) | Event::InlineHtml(text) => {
                    builder.emit(text, span, style);
                }
                Event::Code(text) => {
                    let raw = &source[span.clone()];
                    let ticks = raw.bytes().take_while(|b| *b == b'`').count();
                    let body = span.start + ticks..span.end.saturating_sub(ticks);
                    builder.code(text, body, style.fg(Figure::Code.color()));
                }
                Event::Rule => builder.emit("─", span, style.fg(Figure::Rule.color())),
                Event::TaskListMarker(done) => {
                    builder.emit(if done { "☑" } else { "☐" }, span.clone(), style);
                    builder.spacing(span.end, style);
                }
                Event::SoftBreak | Event::HardBreak => {}
                Event::FootnoteReference(_) => unreachable!("footnotes are disabled"),
            }
        }
        builder.render()
    }

    // Suppress lines containing only hidden markup such as fences and link definitions.
    fn gap(&mut self, source: &str, mut at: usize, end: usize) {
        for part in source[at..end].split_inclusive('\n') {
            let next = at + part.len();
            if part.ends_with('\n') {
                let newline = next - if part.ends_with("\r\n") { 2 } else { 1 };
                let painted = !self.display.is_empty() && !self.display.ends_with('\n');
                if painted || part.trim().is_empty() {
                    self.push(
                        &source[newline..next],
                        newline..next,
                        true,
                        Style::default(),
                    );
                }
            }
            at = next;
        }
    }

    fn push(&mut self, value: &str, source: Range<usize>, copied: bool, style: Style) {
        if value.is_empty() {
            return;
        }
        let start = self.display.len();
        self.display.push_str(value);
        self.runs.push(Run {
            display: start..self.display.len(),
            source,
            copied,
            style,
        });
    }
}

struct Builder<'a> {
    source: &'a str,
    pieces: Vec<(Range<usize>, CowStr<'a>, Style)>,
}

impl<'a> Builder<'a> {
    fn emit(&mut self, value: impl Into<CowStr<'a>>, bytes: Range<usize>, style: Style) {
        if !bytes.is_empty() {
            self.pieces.push((bytes, value.into(), style));
        }
    }

    fn render(mut self) -> Projection {
        // Task markers can arrive after the heading or code block following them.
        self.pieces.sort_by_key(|(bytes, _, _)| bytes.start);
        let mut projection = Projection::default();
        let mut cursor = 0;
        for (bytes, value, style) in self.pieces {
            if bytes.start < cursor {
                // A parser expansion with overlapping source cannot be anchored exactly.
                return Projection::literal(self.source);
            }
            projection.gap(self.source, cursor, bytes.start);
            cursor = bytes.end;
            let copied = self.source[bytes.clone()] == *value;
            projection.push(&value, bytes, copied, style);
        }
        projection.gap(self.source, cursor, self.source.len());
        projection
    }

    fn code(&mut self, value: CowStr<'a>, bytes: Range<usize>, style: Style) {
        let raw = &self.source[bytes.clone()];
        // CommonMark may trim a space at each end or normalize embedded newlines.
        if let Some(offset) = raw.find(value.as_ref()) {
            let start = bytes.start + offset;
            let end = start + value.len();
            self.emit(value, start..end, style);
            return;
        }
        // Preserve individual words even inside multiline code. Partition by the
        // original lines so a newline displayed as one space retains its CRLF anchor.
        let normalized = raw.replace("\r\n", " ").replace(['\r', '\n'], " ");
        if let Some(skip) = normalized.find(value.as_ref()) {
            let visible = skip..skip + value.len();
            let mut at = bytes.start;
            let mut normalized_at = 0;
            for part in raw.split_inclusive(['\r', '\n']) {
                let end = at + part.len();
                let body = part.trim_end_matches(['\r', '\n']);
                let lo = visible.start.saturating_sub(normalized_at).min(body.len());
                let hi = visible.end.saturating_sub(normalized_at).min(body.len());
                if lo < hi {
                    self.emit(&self.source[at + lo..at + hi], at + lo..at + hi, style);
                }
                normalized_at += body.len();
                let crlf_tail =
                    part == "\n" && at > bytes.start && self.source.as_bytes()[at - 1] == b'\r';
                if body.len() < part.len() && !crlf_tail {
                    let nl = at + body.len();
                    let len = if self.source[nl..bytes.end].starts_with("\r\n") {
                        2
                    } else {
                        1
                    };
                    if visible.contains(&normalized_at) {
                        self.emit(" ", nl..nl + len, style);
                    }
                    normalized_at += 1;
                }
                at = end;
            }
        } else {
            // For container-dependent rewrites, select the code token as a unit.
            self.emit(value, bytes, style);
        }
    }

    fn spacing(&mut self, start: usize, style: Style) {
        if self.source[start..].starts_with([' ', '\t']) {
            self.emit(" ", start..start + 1, style);
        }
    }

    fn list_marker(&mut self, start: usize, style: Style) {
        let tail = &self.source[start..];
        let digits = tail.bytes().take_while(u8::is_ascii_digit).count();
        let unordered = tail.starts_with(['-', '*', '+']);
        if !unordered && (digits == 0 || !tail[digits..].starts_with(['.', ')'])) {
            return;
        }
        let before = &self.source[..start];
        let line = before.trim_end_matches([' ', '\t']);
        if line.len() < start && (line.is_empty() || line.ends_with('\n')) {
            self.emit(&before[line.len()..], line.len()..start, style);
        }
        let end = start + digits + 1;
        self.emit(
            if unordered {
                "•"
            } else {
                &self.source[start..end]
            },
            start..end,
            style,
        );
        self.spacing(end, style);
    }
}
