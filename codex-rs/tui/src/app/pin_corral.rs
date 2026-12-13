use crate::bottom_pane::QuestionCard;
use crate::custom_terminal::output::FrameRecords;
use crate::render::renderable::Renderable;
use codex_protocol::ThreadId;
use std::sync::Arc;

use std::iter::once;

use crate::app::pins::pin_body;
use crate::terminal_hyperlinks::HyperlinkLine;
use crate::terminal_hyperlinks::adaptive_wrap_hyperlink_lines;
use crate::wrapping::RtOptions;
use codex_protocol::pins::Pin;
use crossterm::event::MouseButton;
use crossterm::event::MouseEvent;
use crossterm::event::MouseEventKind;
use ratatui::buffer::Buffer;
use ratatui::layout::Position;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::widgets::Block;
use ratatui::widgets::Widget;

use super::App;
use crate::tui::Tui;
use crate::warpaint::Figure;
use crate::warpaint::Ground;

impl App {
    fn card_targets(&self) -> Option<&CardTargets> {
        self.conversation_frame
            .pins
            .targets
            .presented()?
            .as_ref()
            .filter(|targets| Some(targets.thread) == self.current_displayed_thread_id())
    }

    pub(in crate::app) fn displayed_question(&self) -> Option<Rect> {
        self.card_targets()?.question
    }

    pub(in crate::app) fn pin_card_at(&self, point: Position) -> bool {
        self.card_targets()
            .and_then(|targets| targets.layout.as_ref())
            .is_some_and(|layout| layout.contains_card(point))
    }

    pub(super) fn prepare_pin_corral(&mut self, width: u16) -> u16 {
        let mut corral = std::mem::take(&mut self.conversation_frame.pins);
        corral.replace(
            self.visible_pin_board()
                .map_or(&[], |board| board.pins.as_slice()),
        );
        let width = corral.conversation_width(width, self.chat_widget.question_card().is_some());
        self.conversation_frame.pins = corral;
        width
    }

    pub(crate) fn handle_pin_click(&mut self, tui: &Tui, mouse: MouseEvent) -> bool {
        if mouse.kind != MouseEventKind::Down(MouseButton::Left)
            || !mouse.modifiers.is_empty()
            || tui.shortcut_hud_contains(mouse)
        {
            return false;
        }
        let point = (mouse.column, mouse.row).into();
        match &self.overlay {
            Some(crate::pager_overlay::Overlay::Pins(view)) if view.has_painted_content() => {}
            None if self.chat_widget.no_modal_or_popup_active()
                || self.chat_widget.question_card_is_focused() =>
            {
                let Some(layout) = self
                    .card_targets()
                    .and_then(|targets| targets.layout.as_ref())
                else {
                    return false;
                };
                if layout
                    .overflow
                    .as_ref()
                    .is_some_and(|(bounds, _)| bounds.contains(point))
                {
                    self.open_pins_view();
                    tui.frame_requester().schedule_frame();
                    return true;
                }
                if !layout.contains_card(point) {
                    return false;
                }
            }
            _ => return false,
        }
        if !crate::custom_terminal::output::latest_frame_presented() {
            return true;
        }
        let Some(url) = super::link_hover::painted_web_link(tui.terminal.previous_buffer(), point)
        else {
            return false;
        };
        self.app_event_tx
            .send(crate::app_event::AppEvent::OpenUrlInBrowser { url });
        true
    }

    pub(super) fn handle_question_card_focus_mouse(
        &mut self,
        tui: &Tui,
        mouse: MouseEvent,
    ) -> bool {
        if mouse.kind != MouseEventKind::Down(MouseButton::Left)
            || !mouse.modifiers.is_empty()
            || tui.shortcut_hud_contains(mouse)
        {
            return false;
        }
        let Some(&CardTargets {
            question: Some(area),
            prompt,
            ..
        }) = self.card_targets()
        else {
            return false;
        };
        let point = (mouse.column, mouse.row).into();
        if area.contains(point) && self.chat_widget.set_question_card_focus(true) {
            self.live_work.blur();
            self.transcript_view.end_selection(&self.transcript_cells);
            self.transcript_view.end_select_mode();
            self.transcript_view.cancel_search();
            self.transcript_view.clear_activity_focus();
            self.cancel_pending_key_chord();
            tui.frame_requester().schedule_frame();
            return true;
        }
        if prompt.contains(point) && self.chat_widget.set_question_card_focus(false) {
            tui.frame_requester().schedule_frame();
        }
        false
    }
}

fn question_rail_width(width: u16, has_question: bool) -> u16 {
    if has_question && width >= MIN_TRANSCRIPT_WIDTH + 66 {
        (width / 2).min(82).min(width - MIN_TRANSCRIPT_WIDTH)
    } else {
        0
    }
}

const MIN_TRANSCRIPT_WIDTH: u16 = 80;
const MIN_RAIL_WIDTH: u16 = 32;
const MAX_BOX_WIDTH: u16 = 50;
const OUTLINE: u16 = 2;
const OVERFLOW_WIDTH: u16 = 7;

#[derive(Default)]
pub(super) struct PinCorral {
    bodies: Vec<String>,
    // The composer separator can change the transcript's height within a single frame.
    layouts: [Option<Arc<Layout>>; 2],
    targets: FrameRecords<Option<CardTargets>>,
}

struct CardTargets {
    thread: ThreadId,
    prompt: Rect,
    question: Option<Rect>,
    layout: Option<Arc<Layout>>,
}

impl PinCorral {
    pub(super) fn replace(&mut self, pins: &[Pin]) {
        let bodies = pins.iter().map(|pin| pin.text.as_str());
        if !self.bodies.iter().map(String::as_str).eq(bodies.clone()) {
            self.bodies = bodies.map(str::to_owned).collect();
            self.layouts = Default::default();
        }
    }

    pub(super) fn record_targets(
        &mut self,
        thread: Option<ThreadId>,
        question: Option<Rect>,
        prompt: Rect,
    ) {
        self.targets.record(thread.map(|thread| CardTargets {
            thread,
            prompt,
            question,
            layout: self.layouts[0].clone(),
        }));
    }

    fn rail_width(&self, width: u16) -> u16 {
        if self.bodies.is_empty() || width < MIN_TRANSCRIPT_WIDTH + MIN_RAIL_WIDTH {
            return 0;
        }
        (width / 3)
            .min(width - MIN_TRANSCRIPT_WIDTH)
            .min(MAX_BOX_WIDTH)
    }

    pub(super) fn transcript_width(&self, width: u16) -> u16 {
        width - self.rail_width(width)
    }

    pub(super) fn conversation_width(&self, width: u16, has_question: bool) -> u16 {
        let rail = question_rail_width(width, has_question);
        if rail > 0 {
            width - rail
        } else {
            self.transcript_width(width)
        }
    }

    pub(super) fn paint_with_question(
        &mut self,
        area: Rect,
        buffer: &mut Buffer,
        question: Option<&QuestionCard<'_>>,
    ) -> (Rect, Option<Rect>) {
        let Some(question) = question else {
            return (self.paint(area, buffer).0, None);
        };
        let area = area.intersection(buffer.area);
        let rail = question_rail_width(area.width, true);
        let width = if rail > 0 { rail } else { area.width.min(82) };
        let height_limit = if rail > 0 || question.focused() {
            area.height
        } else {
            (area.height / 3).max(3).min(area.height)
        };
        let height = question.desired_height(width).min(height_limit);
        let x = if rail > 0 {
            area.right() - width
        } else {
            area.x
        };
        let card = Rect::new(x, area.y, width, height);
        question.render(card, buffer);

        let transcript = if rail > 0 {
            let width = rail.min(MAX_BOX_WIDTH);
            let top = card.bottom().saturating_add(1).min(area.bottom());
            let pins = Rect::new(area.right() - width, top, width, area.bottom() - top);
            self.paint_notes(pins, width, buffer);
            Rect {
                width: area.width - rail,
                ..area
            }
        } else {
            let top = card.bottom();
            self.paint(
                Rect::new(area.x, top, area.width, area.bottom() - top),
                buffer,
            )
            .0
        };
        (transcript, (!card.is_empty()).then_some(card))
    }

    pub(super) fn paint(&mut self, area: Rect, buffer: &mut Buffer) -> (Rect, Option<Rect>) {
        let area = area.intersection(buffer.area);
        self.paint_notes(area, self.rail_width(area.width), buffer)
    }

    fn paint_notes(
        &mut self,
        area: Rect,
        rail_width: u16,
        buffer: &mut Buffer,
    ) -> (Rect, Option<Rect>) {
        if self.bodies.is_empty() {
            return (area, None);
        }
        if area.is_empty() {
            self.layouts[0] = None;
            return (
                Rect {
                    width: area.width - rail_width,
                    ..area
                },
                None,
            );
        }
        if let Some(index) = self.layouts.iter().position(|layout| {
            layout.as_ref().is_some_and(|layout| {
                layout.area == area && layout.transcript.width == area.width - rail_width
            })
        }) {
            self.layouts.swap(0, index);
        } else {
            self.layouts.swap(0, 1);
            self.layouts[0] = Some(Arc::new(Layout::pack(&self.bodies, area, rail_width)));
        }
        self.layouts[0]
            .as_ref()
            .map_or((area, None), |layout| layout.paint(buffer))
    }
}

struct Card {
    bounds: Rect,
    rows: Vec<HyperlinkLine>,
}

struct Layout {
    area: Rect,
    transcript: Rect,
    cards: Vec<Card>,
    overflow: Option<(Rect, String)>,
}

impl Layout {
    fn pack(bodies: &[String], area: Rect, rail_width: u16) -> Self {
        let limits = if rail_width == 0 {
            Rect::new(area.x, area.y, area.width, area.height / 3)
        } else {
            Rect::new(area.right() - rail_width, area.y, rail_width, area.height)
        };
        let mut cards = Vec::new();
        for body in bodies {
            let lines = pin_body(body);
            let natural_width = lines
                .iter()
                .map(HyperlinkLine::source_width)
                .max()
                .unwrap_or(0);
            let width = if rail_width == 0 {
                u16::try_from(natural_width)
                    .unwrap_or(u16::MAX)
                    .saturating_add(OUTLINE)
                    .min(limits.width)
            } else {
                rail_width
            };
            let Some(rows) = width
                .checked_sub(OUTLINE)
                .and_then(|width| wrap(lines, width))
            else {
                continue;
            };
            let height = u16::try_from(rows.len())
                .unwrap_or(u16::MAX)
                .saturating_add(OUTLINE);
            if let Some(bounds) = first_fit(limits, width, height, &cards, /*gap*/ 1) {
                cards.push(Card { bounds, rows });
            }
        }
        let overflow = if cards.len() == bodies.len() {
            None
        } else if limits.width < OVERFLOW_WIDTH || limits.height == 0 {
            // There is no room for the whole control, so leave navigation to /pins.
            cards.clear();
            None
        } else {
            loop {
                if let Some(bounds) = first_fit(limits, OVERFLOW_WIDTH, 1, &cards, /*gap*/ 1)
                    .or_else(|| first_fit(limits, OVERFLOW_WIDTH, 1, &cards, /*gap*/ 0))
                {
                    break Some((bounds, format!("+{} pins", bodies.len() - cards.len())));
                }
                cards.pop();
            }
        };
        let transcript = if rail_width == 0 {
            let top = cards
                .iter()
                .map(|card| card.bounds.bottom())
                .chain(overflow.iter().map(|(bounds, _)| bounds.bottom()))
                .max()
                .unwrap_or(area.y);
            Rect::new(area.x, top, area.width, area.bottom() - top)
        } else {
            Rect {
                width: area.width - rail_width,
                ..area
            }
        };
        Self {
            area,
            transcript,
            cards,
            overflow,
        }
    }

    fn contains_card(&self, point: Position) -> bool {
        self.cards.iter().any(|card| card.bounds.contains(point))
    }

    fn paint(&self, buffer: &mut Buffer) -> (Rect, Option<Rect>) {
        let ink = Style::default()
            .fg(Figure::Ink.color())
            .bg(Ground::Dais.color());
        for Card { bounds, rows } in &self.cards {
            let frame = Block::bordered().style(ink);
            let content = frame.inner(*bounds);
            frame.render(*bounds, buffer);
            for (y, row) in (content.y..content.bottom()).zip(rows) {
                row.render_fitted(Rect::new(content.x, y, content.width, 1), buffer);
            }
        }
        let overflow = self.overflow.as_ref().map(|(bounds, label)| {
            buffer.set_stringn(
                bounds.x,
                bounds.y,
                label,
                usize::from(bounds.width),
                ink.underlined(),
            );
            *bounds
        });
        (self.transcript, overflow)
    }
}

fn first_fit(limits: Rect, width: u16, height: u16, cards: &[Card], gap: u16) -> Option<Rect> {
    let xs = once(limits.x).chain(
        cards
            .iter()
            .map(|card| card.bounds.right().saturating_add(gap)),
    );
    let ys = once(limits.y).chain(
        cards
            .iter()
            .map(|card| card.bounds.bottom().saturating_add(gap)),
    );
    ys.flat_map(|y| xs.clone().map(move |x| Rect::new(x, y, width, height)))
        .filter(|rect| {
            rect.width == width
                && rect.height == height
                && rect.right() <= limits.right()
                && rect.bottom() <= limits.bottom()
                && cards.iter().all(|card| separated(*rect, card.bounds, gap))
        })
        .min_by_key(|rect| (rect.y, rect.x))
}

fn separated(a: Rect, b: Rect, gap: u16) -> bool {
    a.right().checked_add(gap).is_some_and(|edge| edge <= b.x)
        || b.right().checked_add(gap).is_some_and(|edge| edge <= a.x)
        || a.bottom().checked_add(gap).is_some_and(|edge| edge <= b.y)
        || b.bottom().checked_add(gap).is_some_and(|edge| edge <= a.y)
}

fn wrap(lines: Vec<HyperlinkLine>, width: u16) -> Option<Vec<HyperlinkLine>> {
    if width == 0 {
        return None;
    }
    let width = usize::from(width);
    let mut rows = Vec::new();
    for line in lines {
        if line.source_width() <= width {
            rows.push(line);
        } else {
            for row in adaptive_wrap_hyperlink_lines(&[line], RtOptions::new(width)) {
                if row.source_width() > width {
                    return None;
                }
                rows.push(row);
            }
        }
    }
    Some(rows)
}

#[cfg(test)]
#[path = "pin_corral_tests.rs"]
mod tests;
