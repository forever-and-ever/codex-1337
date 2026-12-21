//! Status tabs, task rows, the rename editor and details share a wide/narrow layout.

use super::commands::Command;
use super::commands::Mode;
use super::hints::footer_lines;
use super::hints::guide_lines;
use super::hints::keys_for;
use super::presentation::render_history_heading;
use super::*;
use crate::bottom_pane::render_filled_tab_bar;
use crate::line_truncation::truncate_line_with_ellipsis_if_overflow;
use crossterm::cursor::SetCursorStyle;
use ratatui::widgets::WidgetRef;
use unicode_segmentation::UnicodeSegmentation;

pub(super) fn center_inset(area: Rect) -> Rect {
    area.inner(Margin::new(if area.width >= 12 { 2 } else { 0 }, 0))
}

pub(super) fn row(area: Rect, offset: u16, height: u16) -> Rect {
    let offset = offset.min(area.height);
    Rect::new(
        area.x,
        area.y + offset,
        area.width,
        height.min(area.height - offset),
    )
}

pub(super) fn line(text: impl Into<Line<'static>>, area: Rect, buf: &mut Buffer) {
    if !area.is_empty() {
        truncate_line_with_ellipsis_if_overflow(text.into(), usize::from(area.width))
            .render(row(area, /*offset*/ 0, /*height*/ 1), buf);
    }
}

fn visible_suffix(input: &str, available: usize) -> &str {
    let mut start = input.len();
    let mut visible_width = 0;
    for (offset, grapheme) in input.grapheme_indices(/*is_extended*/ true).rev() {
        let width = grapheme.width();
        if visible_width + width > available {
            break;
        }
        visible_width += width;
        start = offset;
    }
    &input[start..]
}

struct CenterLayout {
    tasks: TaskList,
    header: Rect,
    list: Rect,
    gap: Rect,
    details: Rect,
    search: Rect,
    notice: Option<(Rect, String)>,
    footer: Rect,
    footer_lines: Vec<Line<'static>>,
    grouping_key: String,
    filter_keys: String,
    guide_lines: Vec<Line<'static>>,
}

impl AgentsOverviewView {
    fn center_layout(&self, area: Rect) -> CenterLayout {
        let tasks = self.selectable_tasks();
        let indices = &tasks.indices;
        let state = self.state();
        let mode = state.command_mode();
        let inset = center_inset(area);
        let width = inset.width;
        let commands = self.resolved_commands(mode, &state, indices);
        let guide_lines = if mode == Mode::Guide {
            guide_lines(
                &self.resolved_commands(state.browse_mode(), &state, indices),
                &state,
                &self.keymap,
                width,
            )
        } else {
            Vec::new()
        };
        let grouping_key = keys_for(&commands, Command::Group);
        let filter_keys = [SectionDirection::Next, SectionDirection::Previous]
            .into_iter()
            .map(|direction| keys_for(&commands, Command::Filter(direction)))
            .filter(|keys| !keys.is_empty())
            .collect::<Vec<_>>()
            .join("/");
        let host_notices = !self.observer_status.is_empty()
            || (self.combined && state.connection_notice.is_some());
        let header_height = if area.height >= 8 && host_notices {
            4
        } else if area.height >= 7 {
            3
        } else {
            0
        };
        let editing = mode != Mode::Guide && state.editing_metadata();
        let after_header = area.height - header_height;
        let reserve_body = if mode == Mode::Guide {
            1
        } else if after_header >= 5 + u16::from(editing) {
            3 + u16::from(editing)
        } else {
            1 + u16::from(editing)
        };
        let below = after_header.saturating_sub(reserve_body);
        let notice = (mode != Mode::Guide)
            .then(|| self.center_notice(&state))
            .flatten();
        let notice_reserve = u16::from(below >= 2 && notice.is_some());
        let footer_lines = footer_lines(mode, &commands, width, below - notice_reserve);
        let footer_height = footer_lines.len() as u16;
        let notice = notice.filter(|_| below > footer_height);
        let notice_height = u16::from(notice.is_some());
        let footer = row(inset, area.height - footer_height, footer_height);
        let notice = notice.map(|text| {
            (
                row(
                    inset,
                    area.height - footer_height - notice_height,
                    notice_height,
                ),
                text,
            )
        });
        let header = row(area, /*offset*/ 0, header_height);
        let body = row(
            inset,
            header_height,
            after_header - footer_height - notice_height,
        );
        let [list, gap, details] = if body.width >= 90 {
            Layout::horizontal([
                Constraint::Min(46),
                Constraint::Length(3),
                Constraint::Length(38),
            ])
            .areas(body)
        } else {
            [body, Rect::default(), Rect::default()]
        };
        let search = row(list, /*offset*/ 0, u16::from(editing));
        let list = row(
            list,
            search.height,
            list.height.saturating_sub(search.height),
        );
        CenterLayout {
            tasks,
            header,
            list,
            gap,
            details,
            search,
            notice,
            footer,
            footer_lines,
            grouping_key,
            filter_keys,
            guide_lines,
        }
    }

    fn center_notice(&self, state: &AgentsOverviewViewState) -> Option<String> {
        self.browser_busy_notice(state)
            .or_else(|| {
                state.opening.map(|key| {
                    let host = self
                        .rows
                        .iter()
                        .find(|row| row.key == key)
                        .and_then(|row| row.badge.as_deref())
                        .unwrap_or("Local");
                    format!("Opening task on {host}…")
                })
            })
            .or_else(|| {
                state
                    .connection_notice
                    .filter(|_| !self.combined)
                    .map(str::to_owned)
            })
            .or_else(|| state.removal.map(|removal| removal.notice().to_owned()))
            .or_else(|| {
                let failed =
                    state.refresh_failed || state.history.as_ref().is_some_and(|s| s.failed);
                (failed && !state.loading).then(|| "Error loading tasks".to_owned())
            })
            .or_else(|| self.directory_loading_notice(state))
            .or_else(|| state.server_version_notice.clone())
    }
}

impl Renderable for AgentsOverviewView {
    fn desired_height(&self, _width: u16) -> u16 {
        24
    }

    fn cursor_style(&self, _area: Rect) -> SetCursorStyle {
        let state = self.state();
        if state.rename_target.is_some() && state.input.uses_vim_insert_cursor() {
            SetCursorStyle::SteadyBar
        } else {
            SetCursorStyle::DefaultUserShape
        }
    }

    fn cursor_pos(&self, area: Rect) -> Option<(u16, u16)> {
        let layout = self.center_layout(area);
        let state = self.state();
        if state.editing_metadata() && !layout.search.is_empty() {
            if state.rename_target.is_some() {
                let mut area = layout.search;
                let prefix_width = 9.min(area.width);
                area.x += prefix_width;
                area.width -= prefix_width;
                return state.input.cursor_pos(area);
            }
            let input = &state.search;
            let prefix = "Search › ";
            let available = usize::from(layout.search.width).saturating_sub(prefix.width() + 1);
            return Some((
                layout.search.x
                    + (prefix.width() + visible_suffix(input, available).width())
                        .min(usize::from(layout.search.width.saturating_sub(/*rhs*/ 1)))
                        as u16,
                layout.search.y,
            ));
        }
        None
    }

    fn render(&self, area: Rect, buf: &mut Buffer) {
        Clear.render(area, buf);
        let layout = self.center_layout(area);
        let inset = center_inset;
        let state = self.state();
        if !render_history_heading(&state, layout.header, buf) {
            let grouping = match state.grouping {
                AgentsOverviewGrouping::Recent => "Recent",
                AgentsOverviewGrouping::Project => "Group: Project",
                AgentsOverviewGrouping::Status => "Group: Status",
                AgentsOverviewGrouping::Model => "Group: Model",
            };
            let heading = if state.browser.intent == crate::app::thread_browser::HistoryAction::Fork
            {
                "Fork a conversation"
            } else {
                "Agent command center"
            };
            let mut title = vec![heading.bold(), format!("  {grouping}").dim()];
            if state.browser.directory_only {
                title.push("  ·  This directory".dim());
            }
            if !layout.grouping_key.is_empty() {
                title.push("  ".into());
                title.extend(crate::key_hint::key_label_spans(&layout.grouping_key));
            }
            line(title, inset(layout.header), buf);
            let labels = TASK_FILTERS
                .iter()
                .map(|group| {
                    let label = group.map_or("All", AgentsOverviewGroup::label);
                    let count = self
                        .rows
                        .iter()
                        .filter(|row| state.in_scope(row))
                        .filter(|row| group.is_none_or(|group| group == row.group))
                        .count();
                    format!("{label} {count}")
                })
                .collect::<Vec<_>>();
            let mut tabs = inset(row(layout.header, /*offset*/ 1, /*height*/ 1));
            if tabs.width >= 80 && !layout.filter_keys.is_empty() {
                let filter_hint = crate::footer_hint::shortcut(&layout.filter_keys, "filter");
                let hint_width = filter_hint.width() as u16;
                filter_hint.render(
                    Rect::new(tabs.right() - hint_width, tabs.y, hint_width, tabs.height),
                    buf,
                );
                tabs.width = tabs.width.saturating_sub(hint_width + 2);
            }
            render_filled_tab_bar(
                &labels.iter().map(String::as_str).collect::<Vec<_>>(),
                state.status_filter,
                tabs,
                buf,
            );
        }
        let notice_row = layout.header.height == 4;
        if notice_row {
            let mut notices = self.observer_status.clone();
            if self.combined && state.connection_notice.is_some() {
                let label = self
                    .active_backend
                    .and_then(|backend| self.rows.iter().find(|row| row.key.backend == backend))
                    .and_then(|row| row.badge.as_deref())
                    .unwrap_or("Local");
                notices.insert(0, format!("{label} disconnected"));
            }
            line(
                notices.join("   ").dim(),
                inset(row(layout.header, /*offset*/ 2, /*height*/ 1)),
                buf,
            );
        }
        line(
            "─".repeat(usize::from(inset(layout.header).width)).dim(),
            inset(row(
                layout.header,
                2 + u16::from(notice_row),
                /*height*/ 1,
            )),
            buf,
        );
        if !layout.search.is_empty() {
            buf.set_style(layout.search, crate::bottom_pane::active_tab_style());
            if state.rename_target.is_some() {
                line("Rename › ".cyan().bold(), layout.search, buf);
                let mut area = layout.search;
                let prefix_width = 9.min(area.width);
                area.x += prefix_width;
                area.width -= prefix_width;
                WidgetRef::render_ref(&&state.input, area, buf);
            } else {
                let label = "Search › ";
                let available = usize::from(layout.search.width).saturating_sub(label.width() + 1);
                line(
                    vec![
                        label.cyan().bold(),
                        visible_suffix(&state.search, available).to_owned().into(),
                    ],
                    layout.search,
                    buf,
                );
            }
        }
        drop(state);
        if let Some((area, notice)) = layout.notice {
            line(notice.dim(), area, buf);
        }
        for (offset, hint) in layout.footer_lines.into_iter().enumerate() {
            line(hint, row(layout.footer, offset as u16, 1), buf);
        }
        if !layout.guide_lines.is_empty() {
            let body = row(
                inset(area),
                layout.header.height,
                layout.footer.y - layout.header.bottom(),
            );
            let height = usize::from(body.height);
            if let Some(guide) = self.state().help.as_mut() {
                let offset = guide.resize(layout.guide_lines.len(), height);
                Paragraph::new(
                    layout
                        .guide_lines
                        .into_iter()
                        .skip(offset)
                        .take(height)
                        .collect::<Vec<_>>(),
                )
                .render(body, buf);
            }
            return;
        }
        for y in layout.gap.y..layout.gap.bottom() {
            if layout.gap.width > 1 {
                buf[(layout.gap.x + 1, y)]
                    .set_symbol("│")
                    .set_style(Style::default().dim());
            }
        }
        self.render_center_rows(layout.list, buf, &layout.tasks);
        if !layout.details.is_empty() {
            self.render_details(layout.details, buf, &layout.tasks.indices);
        }
    }
}
