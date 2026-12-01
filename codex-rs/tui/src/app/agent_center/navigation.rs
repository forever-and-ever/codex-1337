//! Section and page navigation share the rendered row layout, including group headings.
//! Navigation clamps at either end of the visible list.

use super::*;

use super::super::browser_grouping::LiveSection;

pub(super) enum CenterRow {
    Status(AgentsOverviewGroup),
    Section(LiveSection, usize),
    Group(usize),
    Task(usize),
    Gap,
    ShowMore,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::app::agents_overview_view) enum SectionDirection {
    Next,
    Previous,
}

impl AgentsOverviewView {
    pub(super) fn center_rows(
        &self,
        indices: &[usize],
        state: &AgentsOverviewViewState,
    ) -> Vec<CenterRow> {
        let grouping = state.grouping;
        let history = state.browsing_history();
        let scoped =
            state.browser.directory.is_some() && grouping == AgentsOverviewGrouping::Project;
        let group = |index: usize| self.rows[index].group;
        let mut entries = Vec::new();
        let mut previous = None;
        for index in indices.iter().copied() {
            if index == usize::MAX {
                entries.push(CenterRow::Gap);
                entries.push(CenterRow::ShowMore);
                continue;
            }
            if !history
                && grouping != AgentsOverviewGrouping::Recent
                && previous.is_none_or(|previous| !self.same_group(state, previous, index))
            {
                if previous.is_some() {
                    entries.push(CenterRow::Gap);
                }
                if scoped {
                    let section = self.live_section(state, index);
                    if previous.is_none_or(|left| self.live_section(state, left) != section) {
                        entries.push(CenterRow::Section(section, index));
                    }
                    if section != LiveSection::Intervention {
                        entries.push(CenterRow::Group(index));
                    }
                } else {
                    if grouping == AgentsOverviewGrouping::Project
                        && previous.is_none_or(|previous| group(previous) != group(index))
                    {
                        entries.push(CenterRow::Status(group(index)));
                    }
                    entries.push(CenterRow::Group(index));
                }
            }
            entries.push(CenterRow::Task(index));
            previous = Some(index);
        }
        entries
    }

    pub(in crate::app::agents_overview_view) fn select_section(
        &mut self,
        direction: SectionDirection,
    ) {
        if self.state().rename_target.is_some() {
            return;
        }
        let indices = self.selectable_indices();
        let entries = self.center_rows(&indices, &self.state());
        let mut sections = Vec::new();
        let mut current = None;
        for row in entries {
            match row {
                CenterRow::Section(_, index) | CenterRow::Group(index)
                    if sections.last() != Some(&index) =>
                {
                    sections.push(index);
                }
                CenterRow::Task(index) if index == self.selected => {
                    current = sections.len().checked_sub(1)
                }
                CenterRow::ShowMore if self.selected == usize::MAX => {
                    current = Some(sections.len())
                }
                CenterRow::Status(_)
                | CenterRow::Section(_, _)
                | CenterRow::Group(_)
                | CenterRow::Task(_)
                | CenterRow::Gap
                | CenterRow::ShowMore => {}
            }
        }
        let target = current.and_then(|current| match direction {
            SectionDirection::Next => current.checked_add(1),
            SectionDirection::Previous => current.checked_sub(1),
        });
        if let Some(index) = target.and_then(|target| sections.get(target)).copied() {
            self.selected = index;
            self.state().show_more_selected = false;
        }
    }

    pub(in crate::app::agents_overview_view) fn page_selection(&mut self, action: ListAction) {
        let indices = self.selectable_indices();
        let mut state = self.state();
        if state.rename_target.is_some() || indices.is_empty() {
            return;
        }
        let forward = action == ListAction::PageDown;
        let entries = self.center_rows(&indices, &state);
        let tasks = entries
            .iter()
            .enumerate()
            .filter_map(|(position, row)| {
                if let CenterRow::Task(index) = row {
                    Some((position, *index))
                } else if matches!(row, CenterRow::ShowMore) {
                    Some((position, usize::MAX))
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        let current = tasks
            .iter()
            .find(|(_, index)| *index == self.selected)
            .map(|(position, _)| *position)
            .unwrap_or(tasks[0].0);
        let height = state.page_height.max(/*other*/ 1);
        let target = if forward {
            current.saturating_add(height)
        } else {
            current.saturating_sub(height)
        };
        let selected = if forward {
            tasks
                .partition_point(|(position, _)| *position < target)
                .min(tasks.len() - 1)
        } else {
            tasks
                .partition_point(|(position, _)| *position <= target)
                .saturating_sub(1)
        };
        let selected = tasks[selected].1;
        let scroll = state.scroll;
        state.scroll = (if forward {
            scroll.saturating_add(height)
        } else {
            scroll.saturating_sub(height)
        })
        .min(entries.len().saturating_sub(height));
        drop(state);
        self.selected = selected;
        self.state().show_more_selected = selected == usize::MAX;
    }
}
