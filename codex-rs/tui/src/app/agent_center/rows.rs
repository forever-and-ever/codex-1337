//! Grouped live tasks with shared identity colors and stable title, status and age columns.
//! Full titles use the flexible column; metadata drops at narrow widths.
//! The final cell stays blank inside the full-width selection highlight.

use super::navigation::CenterRow;
use super::presentation::HistoryDisplay;
use super::presentation::browser_action_label;
use super::render::line;
use super::render::row;
use super::*;
use crate::bottom_pane::selection_style;
use crate::line_truncation::truncate_line_with_ellipsis_if_overflow;
use crate::resume_picker::format_relative_time;
use crate::status::format_directory_display;

use super::super::browser_grouping::LiveSection;

fn columns(area: Rect) -> (Rect, Rect, Rect) {
    let metadata = if area.width >= 56 { 24 } else { 0 };
    let gutter = area.width.min(/*other*/ 4);
    let title = Rect::new(
        area.x + gutter,
        area.y,
        area.width - gutter - metadata,
        area.height,
    );
    let updated = Rect::new(
        area.right() - metadata.min(/*other*/ 9),
        area.y,
        metadata.min(/*other*/ 9),
        area.height,
    );
    let status = Rect::new(
        title.right() + metadata.min(/*other*/ 2),
        area.y,
        if metadata == 24 { 11 } else { 0 },
        area.height,
    );
    (title, status, updated)
}

impl AgentsOverviewView {
    pub(super) fn render_center_rows(&self, area: Rect, buf: &mut Buffer, tasks: &TaskList) {
        let row_width = area.width;
        let area = Rect {
            width: row_width.saturating_sub(/*rhs*/ 1),
            ..area
        };
        if area.is_empty() {
            return;
        }
        let indices = &tasks.indices;
        let mut state = self.state();
        let history = self.history_display(&state);
        if indices.is_empty() {
            line(
                if history.is_some() {
                    self.empty_history_message(&state)
                } else if state.connection_notice.is_some() && !self.combined {
                    "Reconnecting…"
                } else if state.history.is_some() {
                    "No matching tasks"
                } else if state.loading && self.rows.is_empty() {
                    "Loading tasks…"
                } else if state.refresh_failed {
                    "Could not load tasks"
                } else if self.rows.is_empty() {
                    "No tasks yet"
                } else {
                    "No matching tasks"
                }
                .dim(),
                area,
                buf,
            );
            return;
        }
        let entries = self.center_rows(indices, &state);
        let selected = entries
            .iter()
            .position(|row| match row {
                CenterRow::Task(index) => *index == self.selected,
                CenterRow::ShowMore => self.selected == usize::MAX,
                _ => false,
            })
            .unwrap_or_default();
        let padding = u16::from(area.height >= 3);
        let sectioned = matches!(entries.first(), Some(CenterRow::Section(..)));
        let header = if sectioned { 0 } else { padding };
        let viewport = row(area, header, area.height - header - padding);
        if header > 0 {
            let (title, status, updated) = columns(row(area, /*offset*/ 0, /*height*/ 1));
            let (label, time) = history.map_or(("Tasks", "Updated"), HistoryDisplay::labels);
            line(label.dim(), title, buf);
            line("Status".dim(), status, buf);
            Line::from(time.dim()).right_aligned().render(updated, buf);
        }
        let reference = chrono::Utc::now();
        let height = usize::from(viewport.height);
        state.page_height = height;
        let mut start = state.scroll.min(entries.len().saturating_sub(height));
        if selected < start {
            start = if height > 1
                && selected > 0
                && matches!(
                    entries[selected - 1],
                    CenterRow::Group(_) | CenterRow::Section(_, _)
                ) {
                selected - 1
            } else {
                selected
            };
        }
        if selected >= start + height {
            start = selected.saturating_add(/*rhs*/ 1).saturating_sub(height);
        }
        state.scroll = start;
        for (offset, entry) in entries.iter().skip(start).take(height).enumerate() {
            let index = match entry {
                CenterRow::Group(index) | CenterRow::Task(index) => *index,
                CenterRow::Status(group) => {
                    line(
                        group.label().bold(),
                        row(viewport, offset as u16, /*height*/ 1),
                        buf,
                    );
                    continue;
                }
                CenterRow::Section(section, _) => {
                    line(
                        section.label().bold(),
                        row(viewport, offset as u16, /*height*/ 1),
                        buf,
                    );
                    continue;
                }
                CenterRow::Gap => continue,
                CenterRow::ShowMore => {
                    let rect = row(viewport, offset as u16, /*height*/ 1);
                    let selected = self.selected == usize::MAX;
                    let style = if selected {
                        selection_style()
                    } else {
                        Style::default()
                    };
                    buf.set_style(
                        Rect {
                            width: row_width,
                            ..rect
                        },
                        style,
                    );
                    let label = if history.is_some() {
                        self.history_more_message()
                    } else if let Some(search) = &state.history {
                        if search.loading {
                            "Searching history…"
                        } else if search.failed {
                            "Show more (retry)"
                        } else {
                            "Show more matches"
                        }
                    } else if state.loading {
                        "Loading more…"
                    } else if state.refresh_failed {
                        "Show more (retry)"
                    } else {
                        "Show more"
                    };
                    let marker = if selected { "›" } else { " " };
                    line(
                        Line::from(format!("{marker}   {label}")).style(style),
                        rect,
                        buf,
                    );
                    continue;
                }
            };
            let task = &self.rows[index];
            let rect = row(viewport, offset as u16, /*height*/ 1);
            if matches!(entry, CenterRow::Group(_)) {
                let in_directory = state.browser.directory.is_some()
                    && self.live_section(&state, index) == LiveSection::Directory;
                let project_label =
                    state.grouping == AgentsOverviewGrouping::Project && !in_directory;
                let group = match state.grouping {
                    AgentsOverviewGrouping::Recent => continue,
                    AgentsOverviewGrouping::Status => task.group.label().to_owned(),
                    AgentsOverviewGrouping::Project if in_directory => {
                        task.group.label().to_owned()
                    }
                    AgentsOverviewGrouping::Project => {
                        format_directory_display(task.thread.cwd.as_path(), /*max_width*/ None)
                    }
                    AgentsOverviewGrouping::Model if self.is_pinned(index) => "Pinned".to_owned(),
                    AgentsOverviewGrouping::Model => model_name(&task.thread).to_owned(),
                };
                let count = indices
                    .iter()
                    .filter(|&&candidate| {
                        candidate != usize::MAX && self.same_group(&state, candidate, index)
                    })
                    .count();
                let total = (0..self.rows.len())
                    .filter(|&i| tasks.includes_row(&state, &self.rows[i]))
                    .filter(|&candidate| self.same_group(&state, candidate, index))
                    .count();
                let count = if count == total {
                    count.to_string()
                } else {
                    format!("{count} of {total}")
                };
                let group = if project_label {
                    let badge = task.badge.as_deref().unwrap_or_default();
                    let path = crate::text_formatting::center_truncate_path(
                        &group,
                        usize::from(rect.width)
                            .saturating_sub(count.width() + badge.width() + 3)
                            .min(/*other*/ 64),
                    );
                    if badge.is_empty() {
                        path
                    } else {
                        format!("{path} {badge}")
                    }
                } else {
                    group
                };
                line(format!("{group}  {count}").dim(), rect, buf);
                continue;
            }
            let style = if index == self.selected {
                selection_style()
            } else {
                Style::default()
            };
            buf.set_style(
                Rect {
                    width: row_width,
                    ..rect
                },
                style,
            );
            let (mut status, mut dot) = Self::status(task);
            let busy = browser_action_label(&state, task.key);
            if task.stop == StopAvailability::Pending {
                status = "Stopping…";
            }
            let status = busy
                .or_else(|| history.and_then(HistoryDisplay::status))
                .unwrap_or(status);
            if index == self.selected {
                dot.style = style;
            }
            line(
                Line::from(if index == self.selected { "›" } else { " " }).style(style),
                rect,
                buf,
            );
            line(
                Line::from(dot),
                Rect::new(
                    rect.x + rect.width.min(/*other*/ 2),
                    rect.y,
                    rect.width.saturating_sub(/*rhs*/ 2).min(/*other*/ 1),
                    /*height*/ 1,
                ),
                buf,
            );
            let (mut title, status_area, updated) = columns(rect);
            if task.has_voice && title.width >= 8 {
                let badge = Rect::new(
                    title.right() - 8,
                    title.y,
                    /*width*/ 8,
                    /*height*/ 1,
                );
                title.width -= 8;
                line(Line::from("  voice").style(style), badge, buf);
            }
            let title_style = if index == self.selected {
                style
            } else {
                self.title_style(task.key.thread_id)
            };
            let title_style = if task.unread {
                title_style.add_modifier(ratatui::style::Modifier::BOLD)
            } else {
                title_style.remove_modifier(ratatui::style::Modifier::BOLD)
            };
            let task_title = display_title(&task.thread);
            let task_title = if (history.is_some()
                || state.grouping != AgentsOverviewGrouping::Model)
                && self.is_pinned(index)
            {
                format!("📌 {task_title}")
            } else {
                task_title.to_owned()
            };
            let mut title_parts = Vec::new();
            if let Some(badge) = &task.badge {
                title_parts.extend([Span::styled(badge.clone(), style.dim()), " ".into()]);
            }
            if task.stale {
                title_parts.push(Span::styled("stale · ", style.dim()));
            } else if let Some(label) = busy
                && status_area.is_empty()
            {
                title_parts.push(Span::styled(format!("{label} · "), style.dim()));
            } else if task.stop == StopAvailability::Pending && status_area.is_empty() {
                title_parts.push(Span::styled("stopping · ", style.dim()));
            }
            if let Some(section) = task.thread.section.as_ref()
                && !self.is_pinned(index)
            {
                title_parts.push(Span::styled(format!("{} · ", section.name), style.dim()));
            }
            title_parts.push(Span::styled(task_title, title_style));
            let mut task_line = Line::from(title_parts);
            let show_cwd = history.map_or(
                state.grouping == AgentsOverviewGrouping::Recent,
                HistoryDisplay::show_directory,
            );
            if show_cwd {
                let width = usize::from(title.width);
                let separator = "  ";
                let directory_width = width
                    .saturating_sub(task_line.width() + separator.len())
                    .max(if width >= 24 { width / 3 } else { 0 });
                if directory_width >= 5 {
                    let directory =
                        format_directory_display(task.thread.cwd.as_path(), Some(directory_width));
                    if !directory.is_empty() {
                        task_line = truncate_line_with_ellipsis_if_overflow(
                            task_line,
                            width - directory.width() - separator.len(),
                        );
                        task_line
                            .spans
                            .push(Span::styled(format!("{separator}{directory}"), style.dim()));
                    }
                }
            }
            line(task_line, title, buf);
            line(Line::from(status).style(style), status_area, buf);
            if !updated.is_empty() {
                let timestamp = history.map_or(task.thread.updated_at, |display| {
                    display.timestamp(&task.thread)
                });
                let age = format_relative_time(
                    reference,
                    chrono::DateTime::from_timestamp(timestamp, /*nsecs*/ 0),
                );
                Line::from(age)
                    .style(if index == self.selected {
                        style
                    } else {
                        style.dim()
                    })
                    .right_aligned()
                    .render(updated, buf);
            }
        }
        if padding > 0 && start > 0 {
            let x = if sectioned { area.right() } else { area.x };
            line("↑".dim(), Rect::new(x, area.y, 1, 1), buf);
        }
        if padding > 0 && start + height < entries.len() {
            line(
                "↓".dim(),
                row(
                    area,
                    area.height.saturating_sub(/*rhs*/ 1),
                    /*height*/ 1,
                ),
                buf,
            );
        }
    }
}
