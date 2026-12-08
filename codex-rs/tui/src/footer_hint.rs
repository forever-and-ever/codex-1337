//! Packs footer hints into rows without separating a shortcut from its label.
//! Resolve focus before measuring. Only visible buttons get mouse targets.

use crate::style::secondary_text_style;
use ratatui::style::Styled;
use ratatui::style::Stylize;
use ratatui::text::Line;
use std::borrow::Cow;

/// Show the configured scroll keys for directions with rows beyond the viewport.
pub(crate) fn scroll_keys(
    offset: usize,
    max_offset: usize,
    up: Option<String>,
    down: Option<String>,
) -> Option<String> {
    match (
        up.filter(|_| offset > 0),
        down.filter(|_| offset < max_offset),
    ) {
        (Some(up), Some(down)) => Some(format!("{up}/{down}")),
        (up, down) => up.or(down),
    }
}

/// A complete hint uses the same styled content for measurement and rendering.
pub(crate) fn shortcut(keys: &str, label: &str) -> Line<'static> {
    let mut spans = crate::key_hint::key_label_spans(keys);
    spans.push(format!(" {label}").set_style(secondary_text_style()));
    Line::from(spans)
}

/// Omit unavailable actions entirely. An available button still works without a binding.
pub(crate) enum Hint<A = ()> {
    Key(String, Cow<'static, str>),
    Button {
        key: Option<String>,
        label: &'static str,
        action: A,
    },
}

impl Hint {
    pub(crate) fn key(keys: impl Into<String>, label: impl Into<Cow<'static, str>>) -> Self {
        Self::Key(keys.into(), label.into())
    }
}

/// Paint only complete hints and expose click targets for the resulting visible buttons.
pub(crate) fn render_row<A>(hints: impl IntoIterator<Item = Hint<A>>, width: u16) -> HintLine<A> {
    HintLine::new(
        hints.into_iter().map(|hint| match hint {
            Hint::Key(keys, label) => (shortcut(&keys, &label), None),
            Hint::Button { key, label, action } => {
                let line = key.map_or_else(|| label.bold().into(), |key| shortcut(&key, label));
                (line, Some(action))
            }
        }),
        width,
    )
}

pub(crate) struct HintLine<A> {
    pub(crate) line: Line<'static>,
    pub(crate) targets: Vec<(std::ops::Range<u16>, A)>,
}

impl<A> HintLine<A> {
    fn new(hints: impl IntoIterator<Item = (Line<'static>, Option<A>)>, width: u16) -> Self {
        let mut hints = hints.into_iter().peekable();
        let mut line = Line::default();
        let mut targets = Vec::new();
        let mut end = 0;
        while let Some((hint, action)) = hints.next() {
            let start = end + if line.spans.is_empty() { 0 } else { 3 };
            let next = start + hint.width();
            let overflow_space = if hints.peek().is_some() { 2 } else { 0 };
            if next + overflow_space > usize::from(width) {
                if width > 0 {
                    let marker = if line.spans.is_empty() { "…" } else { " …" };
                    line.push_span(marker.set_style(secondary_text_style()));
                }
                break;
            }
            if !line.spans.is_empty() {
                line.push_span(" · ".set_style(secondary_text_style()));
            }
            line.extend(hint.spans);
            if let Some(action) = action {
                targets.push((start as u16..next as u16, action));
            }
            end = next;
        }
        Self { line, targets }
    }
}

/// Choose a complete hint variant so narrow surfaces never display half a shortcut.
pub(crate) fn first_fitting_line(
    candidates: impl IntoIterator<Item = Line<'static>>,
    width: u16,
) -> Line<'static> {
    candidates
        .into_iter()
        .find(|line| line.width() <= usize::from(width))
        .unwrap_or_default()
}

pub(crate) fn wrap_hint_rows<T>(
    hints: impl IntoIterator<Item = T>,
    width: u16,
    separator_width: usize,
    hint_width: impl Fn(&T) -> usize,
) -> Vec<Vec<T>> {
    let width = usize::from(width.max(1));
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut used = 0usize;
    for hint in hints {
        let hint_width = hint_width(&hint).min(width);
        let extra = if row.is_empty() {
            hint_width
        } else {
            separator_width.saturating_add(hint_width)
        };
        if !row.is_empty() && used.saturating_add(extra) > width {
            rows.push(std::mem::take(&mut row));
            used = 0;
        }
        if row.is_empty() {
            used = hint_width;
        } else {
            used = used
                .saturating_add(separator_width)
                .saturating_add(hint_width);
        }
        row.push(hint);
    }
    rows.push(row);
    rows
}

#[cfg(test)]
#[path = "footer_hint_tests.rs"]
mod tests;
