use std::cell::OnceCell;
use std::collections::BTreeSet;
use std::ops::Range;
use std::path::Path;

use codex_protocol::user_input::TextElement;
use codex_skills::extract_tool_mentions;
use codex_skills::normalize_skill_path;
use codex_skills_extension::trusted_tool_gate_skill;
use codex_user_input::ResolvedUserInput;
use codex_utils_absolute_path::AbsolutePathBuf;
use codex_utils_path_uri::LegacyAppPathString;
use pulldown_cmark::Event;
use pulldown_cmark::Parser;
use pulldown_cmark::Tag;
use tracing::warn;

use crate::session::session::Session;
use crate::session::skill_tool_gates::discover_tool_gate_skills_for_config;
use crate::session::skill_tool_gates::same_skill_settings;
use crate::session::turn_context::TurnContext;

pub(crate) async fn activate(session: &Session, turn: &TurnContext, input: &[ResolvedUserInput]) {
    let Some(config) = session.services.live_tool_gates.config() else {
        return;
    };
    let candidates: BTreeSet<_> = config
        .tool_gates
        .skill_names()
        .filter(|name| {
            input.iter().any(|item| match item {
                ResolvedUserInput::Text { text, .. } => token_offsets(text, name).next().is_some(),
                ResolvedUserInput::Skill { name: selected, .. } => selected == *name,
                _ => false,
            })
        })
        .collect();
    if candidates.is_empty() {
        return;
    }

    // Keep the host-discovery and persistence futures out of every turn-input frame.
    let activation: futures::future::BoxFuture<'_, ()> = Box::pin(async {
        // Resolve against the same selected environments and turn-scoped filesystem grants as a step.
        let environments = session.services.turn_environments.snapshot().await;
        let snapshot = session.host_skills_for_step(turn, &environments).await;
        let registrations: Vec<_> = candidates
            .into_iter()
            .filter_map(|name| {
                trusted_tool_gate_skill(snapshot.outcome(), &turn.config.codex_home, name)
                    .map(|registration| (name, registration))
            })
            .collect();
        if registrations.is_empty() {
            return;
        }
        let live = if same_skill_settings(&turn.config, &config) {
            None
        } else {
            let Some(snapshot) = discover_tool_gate_skills_for_config(session, &config).await
            else {
                return;
            };
            Some(snapshot)
        };

        let invocation = Invocation::new(input);
        let names: BTreeSet<_> = registrations
            .into_iter()
            .filter_map(|(name, registration)| {
                let current = live.as_ref().is_none_or(|snapshot| {
                    trusted_tool_gate_skill(snapshot.outcome(), &config.codex_home, name).as_ref()
                        == Some(&registration)
                });
                (current && invocation.accepts(name, |path| registration.matches_path(path)))
                    .then(|| name.to_owned())
            })
            .collect();
        if !names.is_empty()
            && let Err(error) = session.activate_tool_gate_skills(&names).await
        {
            warn!(%error, ?names, "could not activate tool-gate skills");
        }
    });
    activation.await;
}

struct Invocation<'a> {
    input: &'a [ResolvedUserInput],
    texts: Vec<InvocationText<'a>>,
}

impl<'a> Invocation<'a> {
    fn new(input: &'a [ResolvedUserInput]) -> Self {
        let texts = input
            .iter()
            .filter_map(|item| match item {
                ResolvedUserInput::Text {
                    text,
                    text_elements,
                } => Some(InvocationText::new(text, text_elements)),
                _ => None,
            })
            .collect();
        Self { input, texts }
    }

    fn accepts(&self, name: &str, trusted_selector: impl Fn(&Path) -> bool) -> bool {
        let mut selected = false;
        for item in self.input {
            if let ResolvedUserInput::Skill {
                name: selected_name,
                path,
            } = item
                && selected_name == name
            {
                if !trusted_selector(path) {
                    return false;
                }
                selected = true;
            }
        }
        self.texts.iter().any(|text| text.mentions(name))
            // The TUI attaches selectors inferred from text, including aliases linked to a
            // skill path. Those selectors must not bypass verification of the source text.
            || (selected && !self.texts.iter().any(|text| text.refers_to(name, &trusted_selector)))
    }
}

struct InvocationText<'a> {
    text: &'a str,
    elements: &'a [TextElement],
    prose: OnceCell<Prose>,
    links: OnceCell<Vec<AbsolutePathBuf>>,
}

impl<'a> InvocationText<'a> {
    fn new(text: &'a str, elements: &'a [TextElement]) -> Self {
        Self {
            text,
            elements,
            prose: OnceCell::new(),
            links: OnceCell::new(),
        }
    }

    fn mentions(&self, name: &str) -> bool {
        let mut tokens = token_offsets(self.text, name).peekable();
        if tokens.peek().is_none() {
            return false;
        }
        let prose = self.prose.get_or_init(|| prose(self.text, self.elements));
        tokens.any(|range| {
            !self.text[..range.start]
                .chars()
                .next_back()
                .is_some_and(|ch| is_name_char(ch) || ch == '$')
                && !is_escaped(self.text, range.start)
                && overlaps(&prose.visible, range.start..range.start + 1)
                && !overlaps(&prose.excluded, range)
        })
    }

    fn refers_to(&self, name: &str, trusted_selector: impl Fn(&Path) -> bool) -> bool {
        token_offsets(self.text, name).next().is_some()
            || self
                .links
                .get_or_init(|| {
                    extract_tool_mentions(self.text)
                        .paths()
                        .filter_map(|path| {
                            LegacyAppPathString::from_string(normalize_skill_path(path))
                                .to_inferred_path_uri()
                                .and_then(|uri| uri.to_abs_path().ok())
                        })
                        .collect()
                })
                .iter()
                .any(|path| trusted_selector(path.as_path()))
    }
}

struct Prose {
    visible: Vec<Range<usize>>,
    excluded: Vec<Range<usize>>,
}

fn token_offsets<'a>(text: &'a str, name: &'a str) -> impl Iterator<Item = Range<usize>> + 'a {
    text.match_indices('$').filter_map(move |(start, _)| {
        let end = start + 1 + name.len();
        (text.get(start + 1..end) == Some(name) && !extends_name(&text[end..]))
            .then_some(start..end)
    })
}

fn prose(text: &str, elements: &[TextElement]) -> Prose {
    let mut excluded = Vec::new();
    let mut prose = Vec::new();
    for (event, range) in Parser::new(text).into_offset_iter() {
        match event {
            Event::Start(
                Tag::BlockQuote
                | Tag::CodeBlock(_)
                | Tag::HtmlBlock
                | Tag::Link { .. }
                | Tag::Image { .. },
            )
            | Event::Code(_)
            | Event::Html(_)
            | Event::InlineHtml(_) => excluded.push(range),
            Event::Text(_) => prose.push(range),
            _ => {}
        }
    }
    excluded.extend(
        elements
            .iter()
            .filter(|element| element.is_verbatim())
            .map(|element| element.byte_range.start..element.byte_range.end),
    );
    let mut excluded = disjoint_ranges(excluded);
    excluded.extend(quoted_spans(text, &excluded));
    let excluded = disjoint_ranges(excluded);
    Prose {
        excluded,
        visible: disjoint_ranges(prose),
    }
}

fn disjoint_ranges(mut ranges: Vec<Range<usize>>) -> Vec<Range<usize>> {
    ranges.sort_unstable_by_key(|range| range.start);
    let mut end = 0;
    ranges
        .into_iter()
        .filter_map(|range| {
            let start = range.start.max(end);
            end = end.max(range.end);
            (start < end).then_some(start..end)
        })
        .collect()
}

fn overlaps(disjoint_ranges: &[Range<usize>], target: Range<usize>) -> bool {
    let next = disjoint_ranges.partition_point(|range| range.end <= target.start);
    disjoint_ranges
        .get(next)
        .is_some_and(|range| range.start < target.end)
}

fn is_name_char(ch: char) -> bool {
    ch.is_alphanumeric() || matches!(ch, '_' | '-')
}

fn extends_name(suffix: &str) -> bool {
    suffix.starts_with(is_name_char)
        || suffix
            .strip_prefix([':', '.'])
            .is_some_and(|rest| rest.starts_with(is_name_char))
}

fn is_escaped(text: &str, offset: usize) -> bool {
    text.as_bytes()[..offset]
        .iter()
        .rev()
        .take_while(|byte| **byte == b'\\')
        .count()
        % 2
        != 0
}

fn quoted_spans(text: &str, excluded: &[Range<usize>]) -> Vec<Range<usize>> {
    let mut spans = Vec::new();
    let mut quote = None;
    let mut prev = None;
    for (offset, ch) in text.char_indices() {
        let end = offset + ch.len_utf8();
        if !matches!(ch, '"' | '\'' | '“' | '”' | '‘' | '’' | '«' | '»')
            || overlaps(excluded, offset..end)
        {
            prev = Some(ch);
            continue;
        }
        if let Some((start, closer)) = quote {
            let inside_word = matches!(ch, '\'' | '’')
                && prev.is_some_and(char::is_alphanumeric)
                && text[end..].starts_with(char::is_alphanumeric);
            if ch == closer && !inside_word && !is_escaped(text, offset) {
                spans.push(start..end);
                quote = None;
            }
        } else if let Some(closer) = match ch {
            '"' | '\'' if prev.is_none_or(|c: char| !c.is_alphanumeric()) => Some(ch),
            '“' => Some('”'),
            '‘' => Some('’'),
            '«' => Some('»'),
            _ => None,
        } && !is_escaped(text, offset)
        {
            quote = Some((offset, closer));
        }
        prev = Some(ch);
    }
    if let Some((start, _)) = quote {
        spans.push(start..text.len());
    }
    spans
}

#[cfg(test)]
#[path = "tool_gate_invocation_tests.rs"]
mod tests;
