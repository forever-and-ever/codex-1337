//! A pin is an array of physical lines, not a reflowed Markdown document. Preserve block
//! markers and whitespace outside supported inline constructs, including blank lines.
use pulldown_cmark::Event;
use pulldown_cmark::Parser;
use pulldown_cmark::Tag;
use pulldown_cmark::TagEnd;
use std::sync::Arc;

#[derive(Clone, Default)]
pub struct Face {
    pub strong: bool,
    pub emphasis: bool,
    pub code: bool,
    pub destination: Option<Arc<str>>,
}

pub struct Run {
    pub text: String,
    pub face: Face,
}

/// Width and visible content of the same projection used for painting.
pub struct PinLine {
    pub runs: Vec<Run>,
    pub(super) columns: usize,
    pub(super) visible: bool,
}

impl PinLine {
    pub fn parse(source: &str) -> Result<Self, String> {
        // Validate hidden destinations too. A formerly valid plaintext note must remain
        // readable even if entity decoding would introduce a control or erase all ink.
        let (raw_width, raw_ink) = super::measure(source)?;
        let plain = || Self {
            runs: vec![Run {
                text: source.to_owned(),
                face: Face::default(),
            }],
            columns: raw_width,
            visible: raw_ink,
        };
        if !source.contains(['*', '_', '`', '[', '<']) {
            return Ok(plain());
        }
        let runs = parse_runs(source);
        let mut columns = 0;
        let mut visible = false;
        for run in &runs {
            let Ok((width, ink)) = super::measure(&run.text) else {
                return Ok(plain());
            };
            columns += width;
            visible |= ink;
        }
        if !visible && raw_ink {
            return Ok(plain());
        }
        Ok(Self {
            runs,
            columns,
            visible,
        })
    }
}

fn parse_runs(line: &str) -> Vec<Run> {
    let mut runs = Vec::new();
    let mut stack = Vec::<Face>::new();
    let plain = Face::default();
    let mut cursor = 0;
    let mut events = Parser::new(line).into_offset_iter();
    let mut push = |s: &str, face: &Face| {
        if !s.is_empty() {
            runs.push(Run {
                text: s.to_owned(),
                face: face.clone(),
            });
        }
    };
    while let Some((event, range)) = events.next() {
        let face = stack.last().unwrap_or(&plain);
        match event {
            Event::Start(Tag::Image { .. }) => {
                // Images stay literal; never treat alt text as another clickable link.
                events.find(|(event, r)| *event == Event::End(TagEnd::Image) && *r == range);
                if !stack.is_empty() {
                    push(&line[range], face);
                }
            }
            Event::Start(tag @ (Tag::Strong | Tag::Emphasis | Tag::Link { .. })) => {
                if stack.is_empty() {
                    push(&line[cursor..range.start], &plain);
                }
                let mut nested = face.clone();
                match tag {
                    Tag::Strong => nested.strong = true,
                    Tag::Emphasis => nested.emphasis = true,
                    Tag::Link { dest_url, .. } => {
                        nested.destination = Some(Arc::from(dest_url.as_ref()));
                    }
                    _ => continue,
                }
                stack.push(nested);
            }
            Event::End(TagEnd::Strong | TagEnd::Emphasis | TagEnd::Link) => {
                stack.pop();
                cursor = range.end;
            }
            Event::Code(code) => {
                if stack.is_empty() {
                    push(&line[cursor..range.start], &plain);
                }
                push(
                    &code,
                    &Face {
                        code: true,
                        ..face.clone()
                    },
                );
                cursor = range.end;
            }
            Event::Text(text) | Event::InlineHtml(text) if !stack.is_empty() => push(&text, face),
            _ => {}
        }
    }
    push(&line[cursor..], &plain);
    runs
}
