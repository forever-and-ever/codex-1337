//! A presentation of two complete plan items. Never use its output as the next baseline.
use std::time::Duration;
use std::time::Instant;

use ratatui::style::Style;
use ratatui::style::Stylize;
use ratatui::text::Line;
use ratatui::text::Span;
use similar::ChangeTag;
use similar::DiffTag;
use similar::TextDiff;

use crate::history_cell::sanitize_user_text;
use crate::warpaint::Figure;

#[derive(Clone, Debug)]
pub(crate) enum PlanDiff {
    Unchanged(Line<'static>),
    Changed(Vec<PlanHunk>),
}

#[derive(Clone, Debug)]
pub(crate) struct PlanHunk {
    pub(crate) lines: Vec<Line<'static>>,
    /// First added or replaced passage; pure deletions have no current-side target.
    pub(crate) current_offset: Option<usize>,
}

impl PlanDiff {
    pub(crate) fn between(previous: &str, current: &str) -> Self {
        let deadline = Instant::now() + Duration::from_millis(50);
        let mut config = TextDiff::configure();
        config.deadline(deadline);
        let diff = config.diff_lines(previous, current);
        let starts: Vec<_> = diff
            .new_slices()
            .iter()
            .scan(0, |offset, line| {
                let start = *offset;
                *offset += line.len();
                Some(start)
            })
            .collect();
        let hunks: Vec<_> = diff
            .grouped_ops(2)
            .into_iter()
            .filter_map(|group| {
                let first = group.first()?;
                let current_offset = group
                    .iter()
                    .find(|op| matches!(op.tag(), DiffTag::Insert | DiffTag::Replace))
                    .and_then(|op| starts.get(op.new_range().start).copied());
                let mut lines = vec![
                    Line::from(format!(
                        "@@ −{} +{} @@",
                        first.old_range().start + 1,
                        first.new_range().start + 1
                    ))
                    .dim(),
                ];
                for op in group {
                    // A local edit to a long sentence shouldn't require comparing two entire lines.
                    if op.tag() == DiffTag::Replace
                        && op.old_range().len() == 1
                        && op.new_range().len() == 1
                        && Instant::now() < deadline
                    {
                        let old = line_text(diff.old_slices()[op.old_range().start]);
                        let new = line_text(diff.new_slices()[op.new_range().start]);
                        let mut removed = vec![Span::raw("− ")];
                        let mut added = vec![Span::raw("+ ")];
                        for edit in config.diff_words(&*old, &*new).iter_all_changes() {
                            let text = edit.value().to_owned();
                            match edit.tag() {
                                ChangeTag::Equal => {
                                    removed.push(Span::raw(text.clone()));
                                    added.push(Span::raw(text));
                                }
                                ChangeTag::Delete => removed.push(text.underlined().bold()),
                                ChangeTag::Insert => added.push(text.underlined().bold()),
                            }
                        }
                        lines.push(Line::from(removed).fg(Figure::Removed.color()));
                        lines.push(Line::from(added).fg(Figure::Added.color()));
                    } else {
                        lines.extend(diff.iter_changes(&op).map(|edit| {
                            let (prefix, style) = match edit.tag() {
                                ChangeTag::Equal => ("  ", Style::default()),
                                ChangeTag::Delete => {
                                    ("− ", Style::default().fg(Figure::Removed.color()))
                                }
                                ChangeTag::Insert => {
                                    ("+ ", Style::default().fg(Figure::Added.color()))
                                }
                            };
                            Line::from(format!("{prefix}{}", line_text(edit.value()))).style(style)
                        }));
                    }
                }
                Some(PlanHunk {
                    lines,
                    current_offset,
                })
            })
            .collect();
        if hunks.is_empty() {
            Self::Unchanged(Line::from("No textual changes from the previous plan.").dim())
        } else {
            Self::Changed(hunks)
        }
    }

    /// Compare logical lines, including diff headings and context. Terminal wrapping
    /// does not change an automatic selection during resize.
    pub(crate) fn fits_full_plan(&self, current: &str) -> bool {
        self.lines().count() <= current.lines().count()
    }

    pub(crate) fn hunks(&self) -> &[PlanHunk] {
        match self {
            Self::Changed(hunks) => hunks,
            Self::Unchanged(_) => &[],
        }
    }

    pub(crate) fn lines(&self) -> impl Iterator<Item = &Line<'static>> {
        let unchanged = match self {
            Self::Unchanged(line) => Some(line),
            Self::Changed(_) => None,
        };
        unchanged
            .into_iter()
            .chain(self.hunks().iter().flat_map(|hunk| &hunk.lines))
    }
}

fn line_text(text: &str) -> std::borrow::Cow<'_, str> {
    sanitize_user_text(text.trim_end_matches(['\r', '\n']).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_hunks_target_current_text_and_never_offer_deleted_text_to_annotate() {
        let old = "setup\nretire this\none\ntwo\nthree\nfour\nnot shown\nsix\nseven\neight\nnine\nship red here\n";
        let new =
            "setup\none\ntwo\nthree\nfour\nnot shown\nsix\nseven\neight\nnine\nship blue here\n";
        let diff = PlanDiff::between(old, new);
        let [removed, edited] = diff.hunks() else {
            panic!("two independent changes")
        };
        assert!(removed.current_offset.is_none());
        assert_eq!(edited.current_offset, new.find("ship blue"));
        let visible: Vec<_> = diff.lines().map(ToString::to_string).collect();
        assert!(!visible.iter().any(|line| line.contains("not shown")));
        assert!(visible.iter().any(|line| line == "− retire this"));
        assert!(visible.iter().any(|line| line == "+ ship blue here"));
        assert!(PlanDiff::between(new, new).hunks().is_empty());
    }
}
