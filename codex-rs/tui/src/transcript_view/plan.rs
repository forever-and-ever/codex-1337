//! The owned transcript's plan views; neither view replaces the retained source.

use super::EntryKey;
use super::text::HeaderControl;
use super::text::HeaderRows;
use crate::history_cell::HistoryCell;
use crate::history_cell::ProposedPlanCell;
use crate::history_cell::activity_parts::FoldTarget;
use crate::history_cell::render_plan_rows;
use crate::plan_diff::PlanDiff;
use crate::terminal_hyperlinks::HyperlinkLine;
use crate::transcript_geometry::TITLE_COLUMN;
use ratatui::style::Stylize;
use ratatui::text::Line;
use ratatui::text::Span;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Weak;

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum PlanView {
    Raw,
    Diff,
}

const TABS: [(PlanView, &str); 2] = [(PlanView::Raw, "[raw]"), (PlanView::Diff, "[diff]")];
const TAB_COLUMNS: usize = TABS[0].1.len() + 1 + TABS[1].1.len();

impl PlanView {
    pub(super) fn controls_fit(width: u16) -> bool {
        usize::from(width.saturating_sub(TITLE_COLUMN)) >= TAB_COLUMNS
    }

    pub(super) fn header(
        self,
        title: Line<'static>,
        title_width: usize,
        width: u16,
    ) -> (Vec<HyperlinkLine>, Vec<HeaderControl>) {
        let label_end = title.width();
        let wrapped = label_end + 1 + TAB_COLUMNS > title_width;
        let (mut rows, mut strip) = if wrapped {
            (
                vec![HeaderRows::label(
                    crate::line_truncation::truncate_line_with_ellipsis_if_overflow(
                        title,
                        usize::from(width.saturating_sub(TITLE_COLUMN)),
                    ),
                    0..label_end,
                )],
                Line::default(),
            )
        } else {
            (Vec::new(), title)
        };
        let mut controls = Vec::with_capacity(TABS.len());
        for (view, label) in TABS {
            if !strip.spans.is_empty() {
                strip.push_span(" ");
            }
            let start = strip.width();
            strip.push_span(if view == self {
                Span::styled(label, crate::render::disclosure::tab_style())
            } else {
                label.dim()
            });
            if let (Ok(start), Ok(end)) = (u16::try_from(start), u16::try_from(strip.width())) {
                controls.push(HeaderControl {
                    row: rows.len(),
                    columns: start..end,
                    target: FoldTarget::PlanView(view),
                });
            }
        }
        rows.push(HeaderRows::label(
            strip,
            0..if wrapped { 0 } else { label_end },
        ));
        (rows, controls)
    }
}

#[derive(Default)]
pub(super) struct PlanOverrides(HashMap<EntryKey, (Weak<dyn HistoryCell>, PlanView)>);

impl PlanOverrides {
    pub(super) fn view(&self, cell: &Arc<dyn HistoryCell>) -> Option<PlanView> {
        self.0.get(&EntryKey::cell(cell)).map(|(_, view)| *view)
    }

    pub(super) fn set(&mut self, cell: &Arc<dyn HistoryCell>, mode: PlanView) {
        self.0
            .insert(EntryKey::cell(cell), (Arc::downgrade(cell), mode));
    }

    pub(super) fn reap(&mut self) {
        self.0.retain(|_, (cell, _)| cell.strong_count() != 0);
    }
}

pub(super) fn completed_source(cell: &dyn HistoryCell) -> Option<&str> {
    cell.as_any()
        .downcast_ref::<ProposedPlanCell>()?
        .completed_source()
        .filter(|source| !source.trim().is_empty())
}

pub(super) fn diff_body(
    previous: &str,
    current: &str,
    selected: Option<PlanView>,
) -> Option<Vec<HyperlinkLine>> {
    if selected == Some(PlanView::Raw) {
        return None;
    }
    let diff = PlanDiff::between(previous, current);
    (selected == Some(PlanView::Diff) || diff.fits_full_plan(current)).then(|| {
        render_plan_rows(
            diff.lines().cloned().map(HyperlinkLine::new).collect(),
            /*first*/ false,
            /*top*/ true,
            /*bottom*/ true,
        )
    })
}

#[cfg(test)]
#[path = "plan_tests.rs"]
mod tests;
