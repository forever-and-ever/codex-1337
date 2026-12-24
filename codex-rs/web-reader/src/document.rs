//! Normalize in document order. Presentation, not extraction, suppresses landmarks.
use ego_tree::iter::Edge;
use encoding_rs::Encoding;
use scraper::Html;
use scraper::Node;
use serde_json::Value;
use std::collections::HashMap;
use std::fmt::Write;
use url::Url;

pub const MAX_BODY: usize = 4 << 20;
const MAX_BLOCKS: usize = 40_000;
const MAX_LINKS: usize = 8_000;
const MAX_TEXT: usize = 5 << 20;
const MAX_URL: usize = 2048;

#[derive(Default)]
pub struct Document {
    pub blocks: Vec<Block>,
    pub links: Vec<Url>,
    pub title: String,
    pub truncated: bool,
    pub shell: bool,
    pub lossy: bool,
    anchors: HashMap<String, usize>,
    bytes: usize,
}

pub struct Block {
    pub text: String,
    // Link markers are presentation. Neither literal search nor ranking sees them.
    marks: Vec<(usize, usize)>,
    pub heading: Option<usize>,
    pub columns: Option<usize>,
    pub secondary: bool,
    pub continued: bool,
    pub level: Option<usize>,
}

impl Block {
    pub fn render(&self) -> String {
        let mut out = String::new();
        let mut offset = 0;
        for &(at, number) in &self.marks {
            out.push_str(&self.text[offset..at]);
            let _ = write!(out, "[l{number}]");
            offset = at;
        }
        out.push_str(&self.text[offset..]);
        out
    }
}

// The byte-level prescan only selects a decoder. Never treat it as page content.
fn declared(bytes: &[u8]) -> Option<&'static Encoding> {
    let prefix = String::from_utf8_lossy(&bytes[..bytes.len().min(1024)]);
    let head = Html::parse_document(&prefix);
    for node in head.root_element().descendants() {
        let Some(meta) = node.value().as_element().filter(|e| e.name() == "meta") else {
            continue;
        };
        let content = meta
            .attr("content")
            .unwrap_or_default()
            .to_ascii_lowercase();
        let label = meta.attr("charset").or_else(|| {
            if !meta
                .attr("http-equiv")?
                .eq_ignore_ascii_case("content-type")
            {
                return None;
            }
            let (_, right) = content.split_once("charset")?;
            let value = right.trim_start().strip_prefix('=')?.trim();
            Some(value.trim_matches(['\'', '"']).split(';').next()?.trim())
        });
        if let Some(enc) = label.and_then(|s| Encoding::for_label_no_replacement(s.as_bytes())) {
            return Some(enc);
        }
    }
    None
}

fn clean(s: &str) -> String {
    s.chars()
        .filter(|&c| {
            matches!(c, '\t' | '\n')
                || !(c.is_control()
                    || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{e0000}'..='\u{e007f}'))
        })
        .collect()
}

impl Document {
    pub fn parse(url: &Url, mime: &str, charset: &str, bytes: &[u8]) -> Result<Self, &'static str> {
        if bytes.len() > MAX_BODY {
            return Err("response too large");
        }
        let html = matches!(mime, "text/html" | "application/xhtml+xml");
        let encoding = Encoding::for_bom(bytes)
            .map(|(e, _)| e)
            .or_else(|| Encoding::for_label_no_replacement(charset.as_bytes()))
            .or_else(|| if html { declared(bytes) } else { None })
            .unwrap_or(encoding_rs::UTF_8);
        let (text, _, lossy) = encoding.decode(bytes);
        let mut builder = Builder::default();
        builder.doc.lossy = lossy;
        match mime {
            "text/html" | "application/xhtml+xml" => builder.html(url, &text),
            "text/plain" | "text/markdown" | "application/json" => {
                let pretty = if mime == "application/json" {
                    serde_json::from_str::<Value>(&text)
                        .ok()
                        .and_then(|v| serde_json::to_string_pretty(&v).ok())
                        .filter(|s| s.len() <= MAX_TEXT)
                } else {
                    None
                };
                builder.pre = 1;
                builder.pending = clean(pretty.as_deref().unwrap_or(&text));
                builder.flush();
            }
            _ => return Err("unsupported media type"),
        }
        Ok(builder.doc)
    }

    pub fn retained_bytes(&self) -> usize {
        self.bytes
            + self.blocks.len() * size_of::<Block>()
            + self.links.len() * size_of::<Url>()
            + self.anchors.len() * 192
            + self.links.len() * size_of::<(usize, usize)>()
            + self.title.len()
    }

    pub fn anchor(&self, name: &str) -> Option<usize> {
        self.anchors
            .get(name)
            .copied()
            .filter(|&i| i < self.blocks.len())
    }
}

#[derive(Default)]
struct Builder {
    doc: Document,
    pending: String,
    pre: usize,
    suppressed: usize,
    level: Option<usize>,
    headings: Vec<(usize, usize)>,
    columns: Option<usize>,
    header: bool,
    cell: bool,
    tables: Vec<Option<usize>>,
    anchor: Option<(usize, usize, usize)>,
    marks: Vec<(usize, usize)>,
    lists: Vec<Option<(i64, i64)>>,
    rows: usize,
}

impl Builder {
    fn append(&mut self, text: &str) {
        if self.pre > 0 {
            self.pending.push_str(text);
            return;
        }
        for c in text.chars() {
            if c.is_whitespace() {
                if !self.pending.is_empty() && !self.pending.ends_with(' ') {
                    self.pending.push(' ');
                }
            } else {
                if self.rows > 0 && c == '|' {
                    self.pending.push('\\');
                }
                self.pending.push(c);
            }
        }
    }

    fn flush(&mut self) {
        let raw = std::mem::take(&mut self.pending);
        let marks = std::mem::take(&mut self.marks);
        let mut marks = marks.iter().copied().peekable();
        let mut text = if self.pre > 0 {
            raw.trim_end_matches('\n')
        } else {
            raw.trim_end()
        };
        let mut level = self.level;
        let mut start = 0;
        while !text.is_empty() {
            if self.doc.blocks.len() >= MAX_BLOCKS || self.doc.bytes >= MAX_TEXT {
                self.doc.truncated = true;
                break;
            }
            let mut end = text.floor_char_boundary(512);
            // Reserve room for JSON escaping, link labels and reference metadata
            // in the minimum batch slot, even for a run of quotes or newlines.
            if text[..end]
                .bytes()
                .filter(|b| matches!(b, b'"' | b'\\' | b'\n' | b'\t'))
                .count()
                > 128
            {
                end = text.floor_char_boundary(320);
            }
            if end < text.len() {
                let prefix = &text[..end];
                end = ["\n\n", "\n", ". ", " "]
                    .into_iter()
                    .find_map(|sep| {
                        prefix
                            .rfind(sep)
                            .filter(|&i| i >= 216)
                            .map(|i| i + sep.len())
                    })
                    .unwrap_or(end);
            }
            // Budget the annotations too. A dense row of single-letter links can
            // otherwise turn a half-kilobyte paragraph into several thousand tokens.
            if let Some((at, _)) = marks.clone().nth(19)
                && at > start
            {
                end = end.min(at - start);
            }
            let mut annotations = Vec::new();
            while let Some((at, id)) =
                marks.next_if(|&(at, _)| at <= start + end || end == text.len())
            {
                annotations.push((at.saturating_sub(start).min(end), id));
            }
            let index = self.doc.blocks.len();
            let heading = self.headings.last().map(|&(_, i)| i);
            if let Some(depth) = level {
                self.headings.push((depth, index));
            }
            self.doc.blocks.push(Block {
                text: text[..end].to_owned(),
                marks: annotations,
                heading,
                level,
                continued: start > 0,
                columns: if self.header { None } else { self.columns },
                secondary: self.suppressed > 0,
            });
            if self.header && start == 0 {
                self.columns = Some(index);
            }
            self.doc.bytes += end;
            text = &text[end..];
            start += end;
            level = None;
        }
    }

    fn finish_link(&mut self) {
        let Some((number, start, block)) = self.anchor.take() else {
            return;
        };
        let end = self.pending.trim_end().len();
        if block == self.doc.blocks.len() {
            if end <= start {
                return;
            }
            if matches!(self.pending[start..end].trim(), "¶" | "§" | "#")
                && self.doc.links[number - 1].fragment().is_some()
            {
                self.pending.truncate(start);
                return;
            }
        }
        if end != 0 {
            self.marks.push((end, number));
        } else if let Some(last) = self.doc.blocks.last_mut() {
            last.marks.push((last.text.len(), number));
        }
    }

    fn url(&mut self, base: &Url, href: &str) -> Option<usize> {
        if href.is_empty() || href.len() > MAX_URL {
            return None;
        }
        let url = base.join(href).ok()?;
        if !matches!(url.scheme(), "http" | "https")
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return None;
        }
        if self.doc.links.len() >= MAX_LINKS
            || url.as_str().len() > MAX_URL
            || self.doc.bytes >= MAX_TEXT
        {
            self.doc.truncated = true;
            return None;
        }
        self.doc.bytes += url.as_str().len();
        self.doc.links.push(url);
        Some(self.doc.links.len())
    }

    fn html(&mut self, url: &Url, text: &str) {
        let html = Html::parse_document(text);
        let root = html.root_element();
        let base = root
            .descendants()
            .filter_map(|n| n.value().as_element())
            .find(|el| el.name() == "base" && el.attr("href").is_some())
            .and_then(|el| url.join(el.attr("href")?).ok());
        let mut skip = 0;
        let mut scripted = false;
        for edge in root.traverse() {
            if self.doc.bytes >= MAX_TEXT || self.doc.blocks.len() >= MAX_BLOCKS {
                self.doc.truncated = true;
                break;
            }
            let (node, enter) = match edge {
                Edge::Open(node) => (node, true),
                Edge::Close(node) => (node, false),
            };
            if let Node::Text(t) = node.value() {
                if enter && skip == 0 {
                    self.append(&clean(t));
                }
                continue;
            }
            let Some(el) = node.value().as_element() else {
                continue;
            };
            let name = el.name();
            if name == "title"
                && enter
                && self.doc.title.is_empty()
                && let Some(title) = node.first_child().and_then(|n| n.value().as_text())
            {
                self.doc.title = clean(title)
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .chars()
                    .take(140)
                    .collect();
            }
            scripted |= name == "script";
            if matches!(
                name,
                "head" | "script" | "style" | "template" | "svg" | "canvas" | "iframe"
            ) {
                if enter {
                    skip += 1;
                } else {
                    skip -= 1;
                }
                continue;
            }
            if skip != 0 {
                continue;
            }
            let secondary = matches!(name, "nav" | "header" | "footer" | "aside")
                || el.attr("role") == Some("navigation")
                || el.attr("hidden").is_some()
                || el.attr("aria-hidden") == Some("true");
            let heading = matches!(name, "h1" | "h2" | "h3" | "h4" | "h5" | "h6");
            if heading
                || secondary
                || matches!(
                    name,
                    "div"
                        | "p"
                        | "section"
                        | "blockquote"
                        | "li"
                        | "dt"
                        | "dd"
                        | "pre"
                        | "main"
                        | "article"
                        | "table"
                        | "tr"
                        | "br"
                        | "hr"
                        | "summary"
                        | "figcaption"
                        | "address"
                )
            {
                if self.rows == 0 || matches!(name, "table" | "tr") {
                    self.flush();
                } else {
                    self.append(" ");
                }
            }
            if enter {
                if let Some(id) = el
                    .id()
                    .or_else(|| el.attr("name"))
                    .filter(|id| id.len() <= 128)
                    && self.doc.anchors.len() < MAX_BLOCKS
                {
                    self.doc
                        .anchors
                        .entry(id.to_owned())
                        .or_insert(self.doc.blocks.len());
                }
                self.suppressed += usize::from(secondary);
                if heading && self.rows == 0 {
                    let depth = usize::from(name.as_bytes()[1] - b'0');
                    self.headings.retain(|&(d, _)| d < depth);
                    self.level = Some(depth);
                }
                match name {
                    "a" => {
                        self.anchor = el
                            .attr("href")
                            .and_then(|href| self.url(base.as_ref().unwrap_or(url), href))
                            .map(|i| (i, self.pending.len(), self.doc.blocks.len()));
                    }
                    "img" => {
                        if let Some(alt) = el.attr("alt") {
                            self.append(&format!(" {} ", clean(alt)));
                        }
                    }
                    "pre" => self.pre += 1,
                    "sup" => self.pending.push_str("^{"),
                    "sub" => self.pending.push_str("_{"),
                    "ul" => self.lists.push(None),
                    "ol" => {
                        let reversed = el.attr("reversed").is_some();
                        let number = el
                            .attr("start")
                            .and_then(|s| s.parse().ok())
                            .unwrap_or_else(|| {
                                if reversed {
                                    node.children()
                                        .filter(|c| {
                                            c.value().as_element().is_some_and(|e| e.name() == "li")
                                        })
                                        .count()
                                        .try_into()
                                        .unwrap_or(1)
                                } else {
                                    1
                                }
                            });
                        self.lists
                            .push(Some((number, if reversed { -1 } else { 1 })));
                    }
                    "li" => {
                        if let Some(Some((number, step))) = self.lists.last_mut() {
                            *number = el
                                .attr("value")
                                .and_then(|s| s.parse().ok())
                                .unwrap_or(*number);
                            let _ = write!(self.pending, "{number}. ");
                            *number = number.saturating_add(*step);
                        }
                    }
                    "table" => self.tables.push(self.columns.take()),
                    "tr" => {
                        self.rows += 1;
                        self.header = true;
                        self.cell = false;
                    }
                    "td" | "th" => {
                        if self.cell {
                            if !self.pending.ends_with(' ') {
                                self.pending.push(' ');
                            }
                            self.pending.push_str("| ");
                        }
                        self.cell = true;
                        self.header &= name == "th" && el.attr("scope") != Some("row");
                    }
                    _ => {}
                }
            } else {
                self.suppressed -= usize::from(secondary);
                if heading {
                    self.level = None;
                }
                match name {
                    "a" => self.finish_link(),
                    "sup" | "sub" => self.pending.push('}'),
                    "ol" | "ul" => {
                        self.lists.pop();
                    }
                    "pre" => self.pre -= 1,
                    "table" => self.columns = self.tables.pop().flatten(),
                    "tr" => {
                        self.rows -= 1;
                        self.header = false;
                    }
                    _ => {}
                }
            }
        }
        self.flush();
        self.doc.shell =
            scripted && self.doc.blocks.iter().map(|b| b.text.len()).sum::<usize>() < 180;
    }
}
