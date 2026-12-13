use std::collections::VecDeque;

use color_eyre::eyre::Result;
use crossterm::event::MouseButton;
use crossterm::event::MouseEvent;
use crossterm::event::MouseEventKind;
use ratatui::buffer::Buffer;
use ratatui::layout::Position;
use ratatui::layout::Rect;
use ratatui::style::Stylize;
use ratatui::text::Line;
use ratatui::text::Span;
use ratatui::widgets::Clear;
use ratatui::widgets::Widget;

use super::App;
use super::agents_overview_backends::AgentsOverviewThread;
use crate::app_server_session::AppServerSession;
use crate::history_cell::sanitize_user_text;
use crate::line_truncation::line_width;
use crate::line_truncation::truncate_line_with_ellipsis_if_overflow;
use crate::tui::Tui;
use crate::tui::TuiEvent;

#[derive(Clone, Copy, PartialEq, Eq)]
struct VisitTarget {
    index: usize,
    key: AgentsOverviewThread,
}

pub(super) enum VisitPress {
    Armed { hit: VisitHit, viewport: Rect },
    Canceled,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct VisitHit {
    origin: VisitTarget,
    destination: VisitTarget,
    control: Rect,
}

pub(super) struct VisitHistoryBar {
    pub(super) area: Rect,
    viewport: Rect,
    origin: VisitTarget,
    controls: Vec<(Rect, VisitTarget)>,
}

const COMPACT_LABEL_WIDTH: u16 = 16;

struct VisitLabel {
    title: Line<'static>,
    alias: Option<Line<'static>>,
    natural: u16,
    width: u16,
}

impl VisitLabel {
    fn new(title: String, alias: Option<&str>) -> Self {
        let title = Line::from(title);
        let alias = alias.map(|alias| Line::from(Span::raw(format!("@{alias}")).dim()));
        let natural =
            line_width(&title).max(1) + alias.as_ref().map_or(0, |alias| line_width(alias) + 1);
        Self {
            title,
            alias,
            natural: u16::try_from(natural).unwrap_or(u16::MAX),
            width: 0,
        }
    }

    fn grow(&mut self, limit: u16, space: &mut u16) {
        let extra = self
            .natural
            .min(limit)
            .saturating_sub(self.width)
            .min(*space);
        self.width += extra;
        *space -= extra;
    }

    fn line(self) -> Line<'static> {
        let width = usize::from(self.width);
        let alias = self.alias.filter(|_| width >= 5);
        let Some(alias) = alias else {
            return truncate_line_with_ellipsis_if_overflow(self.title, width);
        };
        let title_minimum = line_width(&self.title).min(width / 2);
        let alias = truncate_line_with_ellipsis_if_overflow(alias, width - title_minimum - 1);
        let title_width = width - line_width(&alias) - 1;
        let mut spans = alias.spans;
        spans.push(Span::raw(" "));
        spans.extend(truncate_line_with_ellipsis_if_overflow(self.title, title_width).spans);
        Line::from(spans)
    }
}

impl VisitHistoryBar {
    fn paint(
        area: Rect,
        buf: &mut Buffer,
        origin: VisitTarget,
        len: usize,
        thread_at: impl Fn(usize) -> Option<AgentsOverviewThread>,
        mut label: impl FnMut(usize) -> VisitLabel,
    ) -> Self {
        let cursor = origin.index;
        let target = |index| thread_at(index).map(|key| VisitTarget { index, key });
        let mut bar = Self {
            area,
            viewport: buf.area,
            origin,
            controls: Vec::new(),
        };
        Clear.render(area, buf);
        let mut column = area.x;
        for (symbol, destination) in [
            (" ← ", cursor.checked_sub(1).and_then(target)),
            (" → ", target(cursor + 1)),
        ] {
            let line = if destination.is_some() {
                Line::from(symbol).bold()
            } else {
                Line::from(symbol).dim()
            };
            let arrow = Rect::new(column, area.y, 3, 1);
            line.render(arrow, buf);
            if let Some(destination) = destination {
                bar.controls.push((arrow, destination));
            }
            column = arrow.right();
        }

        let mut space = area.right() - column;
        let mut left = cursor;
        let mut right = cursor + 1;
        let mut labels = VecDeque::from([label(cursor)]);
        labels[0].grow(1, &mut space);
        // Give the current visit and its immediate neighbors room before adding more visits.
        if left > 0 && space >= 2 {
            left -= 1;
            space -= 1;
            let mut previous = label(left);
            previous.grow(1, &mut space);
            labels.push_front(previous);
        }
        if right < len && space >= 2 {
            space -= 1;
            let mut next = label(right);
            next.grow(1, &mut space);
            labels.push_back(next);
            right += 1;
        }
        for limit in 2..=COMPACT_LABEL_WIDTH {
            for label in &mut labels {
                label.grow(limit, &mut space);
            }
        }
        while space >= 2 {
            let mut expanded = false;
            if left > 0 {
                let mut previous = label(left - 1);
                if space > previous.natural.min(COMPACT_LABEL_WIDTH) {
                    space -= 1;
                    previous.grow(COMPACT_LABEL_WIDTH, &mut space);
                    labels.push_front(previous);
                    left -= 1;
                    expanded = true;
                }
            }
            if right < len {
                let mut next = label(right);
                if space > next.natural.min(COMPACT_LABEL_WIDTH) {
                    space -= 1;
                    next.grow(COMPACT_LABEL_WIDTH, &mut space);
                    labels.push_back(next);
                    right += 1;
                    expanded = true;
                }
            }
            if !expanded {
                break;
            }
        }
        labels[cursor - left].grow(u16::MAX, &mut space);
        for (index, label) in (left..right).zip(labels) {
            if index != left {
                let separator = Rect::new(column, area.y, 1, 1);
                Line::from("│").dim().render(separator, buf);
                column = separator.right();
            }
            let extent = Rect::new(column, area.y, label.width, 1);
            let line = label.line();
            if index == cursor {
                line.bold().underlined().render(extent, buf);
            } else if let Some(destination) = target(index) {
                bar.controls.push((extent, destination));
                line.render(extent, buf);
            }
            column = extent.right();
        }
        bar
    }

    fn hit(&self, point: Position) -> Option<VisitHit> {
        if !self.area.contains(point) {
            return None;
        }
        let &(control, destination) = self
            .controls
            .iter()
            .find(|(control, _)| control.contains(point))?;
        Some(VisitHit {
            origin: self.origin,
            destination,
            control,
        })
    }
}

fn single_line(label: &str) -> Option<String> {
    // A task without a name may use a prompt as its preview. Never scan the whole
    // prompt just to paint one cell of chrome.
    const MAX_LABEL_BYTES: usize = 512;
    let label = &label[..label.floor_char_boundary(MAX_LABEL_BYTES)];
    let safe = sanitize_user_text(label.into());
    let first = safe.trim().lines().next()?;
    let label = first.split_whitespace().collect::<Vec<_>>().join(" ");
    (!label.is_empty()).then_some(label)
}

impl App {
    fn cached_visit_label(&self, key: AgentsOverviewThread) -> Option<String> {
        if key.backend != self.agents_overview_owner() {
            return None;
        }
        if self.chat_widget.thread_id() == Some(key.thread_id)
            && let Some(name) = self.chat_widget.thread_display_name().and_then(single_line)
        {
            return Some(name);
        }
        let thread = self
            .agents_overview
            .threads
            .get(&key.thread_id)
            .and_then(Option::as_ref)
            .or_else(|| self.agents_overview.search_matches.get(&key.thread_id));
        thread
            .and_then(|thread| {
                [
                    thread.name.as_deref(),
                    thread.agent_nickname.as_deref(),
                    Some(thread.preview.as_str()),
                ]
                .into_iter()
                .flatten()
                .find_map(single_line)
            })
            .or_else(|| {
                self.agent_navigation
                    .get(&key.thread_id)
                    .and_then(|_| single_line(&self.thread_label(key.thread_id)))
            })
    }

    pub(super) fn visit_label(&self, key: AgentsOverviewThread) -> String {
        self.cached_visit_label(key).unwrap_or_else(|| {
            let id = key.thread_id.to_string();
            let suffix = id.rsplit('-').next().unwrap_or(&id);
            format!("Agent ({suffix})")
        })
    }

    fn displayed_visit(&self) -> Option<VisitTarget> {
        let index = self.visit_history.cursor()?;
        let key = self.visit_history.thread_at(index)?;
        (key.backend == self.agents_overview_owner()
            && Some(key.thread_id) == self.current_displayed_thread_id())
        .then_some(VisitTarget { index, key })
    }

    pub(super) fn paint_visit_history_bar(
        &self,
        area: Rect,
        buf: &mut Buffer,
    ) -> Option<VisitHistoryBar> {
        let len = self.visit_history.len();
        if len < 2
            || area.height < 3
            || area.width < 9
            || self.overlay.is_some()
            || self.chat_widget.has_active_view()
            || self.conversation_frame.chooser_covers_transcript()
        {
            return None;
        }
        let origin = self.displayed_visit()?;
        let row = Rect::new(area.x, area.y, area.width, 1);
        Some(VisitHistoryBar::paint(
            row,
            buf,
            origin,
            len,
            |index| self.visit_history.thread_at(index),
            |index| {
                let key = self.visit_history.thread_at(index);
                let title = key
                    .and_then(|key| self.cached_visit_label(key))
                    .or_else(|| self.visit_history.label_at(index).map(str::to_owned))
                    .or_else(|| key.map(|key| self.visit_label(key)))
                    .unwrap_or_default();
                let alias = key.and_then(|key| self.ssh_backends.name(key.backend));
                VisitLabel::new(title, alias)
            },
        ))
    }

    fn visit_input_available(&self, tui: &Tui, mouse: MouseEvent) -> bool {
        tui.is_owned_screen()
            && self.overlay.is_none()
            && self.jira.is_none()
            && self.chat_widget.no_modal_or_popup_active()
            && !self.chat_widget.shortcut_overlay_visible()
            && !self.chat_widget.quick_dial_menu_open()
            && !self.backtrack.overlay_preview_active
            && self.initial_history_replay_buffer.is_none()
            && self.divider_drag.is_none()
            && self.pane_resize.is_none()
            && self.sidebar().is_none_or(|pane| pane.close.is_none())
            && !self.conversation_frame.chooser_covers_transcript()
            && !self.agents_overview.rendered_full_screen
            && !tui.shortcut_hud_contains(mouse)
            && mouse.modifiers.is_empty()
    }

    pub(super) fn observe_visit_press(&mut self, event: &TuiEvent) {
        match event {
            TuiEvent::Mouse(mouse) if mouse.kind == MouseEventKind::Down(MouseButton::Left) => {
                self.conversation_frame.visit_press = None;
            }
            TuiEvent::FocusLost | TuiEvent::Resume | TuiEvent::Resize(_)
                if self.conversation_frame.visit_press.is_some() =>
            {
                self.conversation_frame.visit_press = Some(VisitPress::Canceled);
            }
            _ => {}
        }
    }

    pub(super) async fn handle_visit_history_mouse(
        &mut self,
        tui: &mut Tui,
        server: &mut AppServerSession,
        event: &TuiEvent,
    ) -> Result<bool> {
        use MouseButton::Back;
        use MouseButton::Forward;
        use MouseButton::Left;
        use MouseEventKind::Down;
        use MouseEventKind::Drag;
        use MouseEventKind::Up;

        let TuiEvent::Mouse(mouse) = event else {
            return Ok(false);
        };
        let position = Position::new(mouse.column, mouse.row);
        let index = match mouse.kind {
            Up(Back | Forward) | Drag(Back | Forward) => return Ok(true),
            Down(Back | Forward) => {
                if !self.visit_input_available(tui, *mouse) {
                    return Ok(true);
                }
                if self.chat_widget.is_subagent() && matches!(mouse.kind, Down(Back)) {
                    self.visit_history.cursor()
                } else {
                    self.displayed_visit().and_then(|visit| match mouse.kind {
                        Down(Back) => visit.index.checked_sub(1),
                        _ => {
                            (visit.index + 1 < self.visit_history.len()).then_some(visit.index + 1)
                        }
                    })
                }
            }
            Down(Left) => {
                if !self.visit_input_available(tui, *mouse) {
                    return Ok(false);
                }
                let Some(bar) = self
                    .conversation_frame
                    .visit_bar
                    .presented()
                    .and_then(Option::as_ref)
                else {
                    return Ok(false);
                };
                let Some(hit) = bar.hit(position) else {
                    return Ok(false);
                };
                let viewport = tui.prepare_draw_size()?.into();
                self.conversation_frame.visit_press = Some(
                    if bar.viewport == viewport && self.displayed_visit() == Some(hit.origin) {
                        VisitPress::Armed { hit, viewport }
                    } else {
                        tui.frame_requester().schedule_frame();
                        VisitPress::Canceled
                    },
                );
                return Ok(true);
            }
            Drag(Left) if self.conversation_frame.visit_press.is_some() => {
                self.conversation_frame.visit_press = Some(VisitPress::Canceled);
                return Ok(true);
            }
            Up(Left) => {
                let Some(press) = self.conversation_frame.visit_press.take() else {
                    return Ok(false);
                };
                if let VisitPress::Armed { hit, viewport } = press
                    && self.visit_input_available(tui, *mouse)
                    && self.displayed_visit() == Some(hit.origin)
                    && self.visit_history.thread_at(hit.destination.index)
                        == Some(hit.destination.key)
                    && self
                        .conversation_frame
                        .visit_bar
                        .presented()
                        .and_then(Option::as_ref)
                        .is_some_and(|bar| {
                            bar.viewport == viewport && bar.hit(position) == Some(hit)
                        })
                    && Rect::from(tui.prepare_draw_size()?) == viewport
                {
                    Some(hit.destination.index)
                } else {
                    None
                }
            }
            _ => return Ok(false),
        };
        if let Some(index) = index {
            self.cancel_pending_key_chord();
            if let Err(error) = self.request_visit(tui, server, index).await {
                self.chat_widget.add_error_message(error.to_string());
            }
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend_id::BackendId;
    use codex_protocol::ThreadId;
    use ratatui::style::Modifier;

    #[test]
    fn visit_hit_regions_stay_with_the_painted_controls_as_the_header_narrows() {
        let local = BackendId::new();
        let remote = BackendId::new();
        let thread_id = ThreadId::new();
        let visits = [
            AgentsOverviewThread {
                backend: local,
                thread_id,
            },
            AgentsOverviewThread {
                backend: remote,
                thread_id,
            },
            AgentsOverviewThread {
                backend: local,
                thread_id,
            },
        ];
        for width in [9, 18, 70] {
            let area = Rect::new(5, 2, width, 1);
            let mut buf = Buffer::empty(Rect::new(0, 0, 80, 4));
            let bar = VisitHistoryBar::paint(
                area,
                &mut buf,
                VisitTarget {
                    index: 1,
                    key: visits[1],
                },
                visits.len(),
                |index| visits.get(index).copied(),
                |index| {
                    VisitLabel::new(
                        ["Previous", "Current 研究 project", "Next"][index].to_owned(),
                        (index == 1).then_some("desk"),
                    )
                },
            );
            assert_eq!(
                bar.hit(Position::new(area.x + 1, area.y))
                    .map(|hit| hit.destination.index),
                Some(0),
            );
            assert_eq!(
                bar.hit(Position::new(area.x + 4, area.y))
                    .map(|hit| hit.destination.index),
                Some(2),
            );
            assert!(bar.hit(Position::new(area.x + 1, area.y + 1)).is_none());

            let mut current = String::new();
            for position in area.positions() {
                let cell = &buf[position];
                if cell.modifier.contains(Modifier::UNDERLINED) {
                    assert!(bar.hit(position).is_none());
                    current.push_str(cell.symbol());
                }
                if cell.symbol() == "│" {
                    assert!(bar.hit(position).is_none());
                }
            }
            assert_ne!(current, "");
            if width == 70 {
                assert_eq!(current.trim(), "@desk Current 研究 project");
                let back = bar
                    .hit(Position::new(area.x + 1, area.y))
                    .map(|hit| hit.control);
                for index in [0, 2] {
                    assert!(
                        area.positions()
                            .any(|position| bar.hit(position).is_some_and(|hit| hit
                                .destination
                                .index
                                == index
                                && hit.control.x >= area.x + 6))
                    );
                }
                assert!(back.is_some_and(|arrow| arrow.x < area.x + 6));
            }
        }
    }
}
