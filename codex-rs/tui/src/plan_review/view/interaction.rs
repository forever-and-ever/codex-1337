use std::ops::Range;

use crossterm::event::KeyCode;
use crossterm::event::KeyEvent;
use crossterm::event::KeyEventKind;
use crossterm::event::KeyModifiers;
use crossterm::event::MouseButton;
use crossterm::event::MouseEvent;
use crossterm::event::MouseEventKind;
use ratatui::layout::Position;
use ratatui::layout::Rect;

use crate::bottom_pane::TextArea;
use crate::bottom_pane::TextAreaState;
use crate::history_cell::sanitize_user_text;

use super::Action;
use super::Document;
use super::Focus;
use super::Geometry;
use super::ReviewNote;

#[derive(Default)]
pub(super) struct Browse {
    pub(super) caret: usize,
    pub(super) active_note: Option<u64>,
    anchor: usize,
    preferred_column: Option<u16>,
    follow_caret: bool,
    gesture: Option<Gesture>,
    pub(super) source_top: usize,
    pub(super) ledger_top: usize,
}

enum Gesture {
    Press {
        origin: Position,
        span: Range<usize>,
    },
    Drag {
        span: Range<usize>,
    },
}

impl Browse {
    pub(super) fn selection(&self) -> Option<Range<usize>> {
        (self.anchor != self.caret)
            .then(|| self.anchor.min(self.caret)..self.anchor.max(self.caret))
    }

    pub(super) fn clear_selection(&mut self) {
        self.anchor = self.caret;
    }

    pub(super) fn cancel_gesture(&mut self) {
        self.gesture = None;
    }

    pub(super) fn jump(&mut self, caret: usize) {
        self.caret = caret;
        self.active_note = None;
        self.clear_selection();
        self.follow_caret = true;
        self.preferred_column = None;
    }

    pub(super) fn focus_note(&mut self, note: &ReviewNote) {
        self.jump(note.range.start);
        self.active_note = Some(note.id);
    }

    pub(super) fn reconcile(
        &mut self,
        geometry: &Geometry,
        focused_note: Option<&ReviewNote>,
    ) -> (usize, usize) {
        self.source_top = geometry.source_top;
        self.ledger_top = geometry.ledger_top;
        if let Some(note) = focused_note {
            return (
                reveal(
                    self.source_top,
                    geometry.source.height,
                    geometry.source_row(note.range.start),
                ),
                reveal(
                    self.ledger_top,
                    geometry.ledger.height,
                    geometry.note_row(note.id),
                ),
            );
        }
        if self.follow_caret && geometry.source.height != 0 {
            self.follow_caret = false;
            self.source_top = reveal(
                self.source_top,
                geometry.source.height,
                geometry.source_row(self.caret),
            );
            self.ledger_top = reveal(
                self.ledger_top,
                geometry.ledger.height,
                self.active_note.and_then(|id| geometry.note_row(id)),
            );
        }
        (self.source_top, self.ledger_top)
    }

    pub(super) fn key(
        &mut self,
        key: KeyEvent,
        document: &Document,
        geometry: &Geometry,
        notes: &[ReviewNote],
    ) -> Action {
        let KeyEvent {
            code,
            modifiers,
            kind,
            ..
        } = key;
        if kind == KeyEventKind::Press {
            match (code, modifiers) {
                (KeyCode::Esc, KeyModifiers::NONE) => return Action::Close,
                (KeyCode::Char('v'), KeyModifiers::NONE) => return Action::TogglePresentation,
                (KeyCode::Tab, KeyModifiers::NONE) => {
                    return Action::Focus(Focus::Notes(NoteList::new(
                        notes.iter().map(|note| note.id).collect(),
                    )));
                }
                (KeyCode::Char('s'), KeyModifiers::CONTROL) => return Action::Send,
                (KeyCode::Enter, KeyModifiers::NONE) => {
                    if let Some(range) = self.selection() {
                        return Action::Add(range);
                    }
                    return document
                        .adjacent(self.caret, /*forward*/ true)
                        .map_or(Action::Stay, Action::OpenAt);
                }
                _ => {}
            }
        }

        if !matches!(modifiers, KeyModifiers::NONE | KeyModifiers::SHIFT) {
            return Action::Stay;
        }
        if !matches!(
            code,
            KeyCode::Up
                | KeyCode::Down
                | KeyCode::PageUp
                | KeyCode::PageDown
                | KeyCode::Left
                | KeyCode::Right
                | KeyCode::Home
                | KeyCode::End
        ) {
            return Action::Stay;
        }
        let (row, column) = geometry.source_position(self.caret).unwrap_or_default();
        let page = usize::from(geometry.source.height).max(1);
        let column = self.preferred_column.unwrap_or(column);
        let vertical_row = match code {
            KeyCode::Up => Some(row.saturating_sub(1)),
            KeyCode::Down => Some(row.saturating_add(1)),
            KeyCode::PageUp => Some(row.saturating_sub(page)),
            KeyCode::PageDown => Some(row.saturating_add(page)),
            _ => None,
        };
        let next = if let Some(row) = vertical_row {
            self.preferred_column = Some(column);
            geometry.source_offset(row.min(geometry.source_rows.saturating_sub(1)), column)
        } else {
            self.preferred_column = None;
            match code {
                KeyCode::Left => document
                    .adjacent(self.caret, /*forward*/ false)
                    .map(|r| r.start),
                KeyCode::Right => document
                    .adjacent(self.caret, /*forward*/ true)
                    .map(|r| r.end),
                KeyCode::Home => geometry.source_offset(row, 0),
                KeyCode::End => geometry.source_offset(row, u16::MAX),
                _ => None,
            }
        };
        if let Some(next) = next {
            self.cancel_gesture();
            self.caret = next;
            self.active_note = None;
            self.follow_caret = true;
            if modifiers != KeyModifiers::SHIFT {
                self.clear_selection();
            }
        }
        Action::Browse
    }

    pub(super) fn mouse(&mut self, mouse: MouseEvent, geometry: &Geometry) -> Action {
        let point = Position::new(mouse.column, mouse.row);
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) if mouse.modifiers.is_empty() => {
                self.gesture = geometry
                    .source_hit(point.x, point.y)
                    .map(|span| Gesture::Press {
                        origin: point,
                        span,
                    });
                if let Some(id) = geometry.note_hit(point.x, point.y) {
                    return Action::Edit(id);
                }
                if self.gesture.is_some() {
                    return Action::Browse;
                }
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                if let Some(gesture) = self.gesture.take() {
                    let (Gesture::Press { span, .. } | Gesture::Drag { span }) = gesture;
                    self.drag(geometry, point, &span);
                    self.gesture = Some(Gesture::Drag { span });
                }
            }
            MouseEventKind::Up(MouseButton::Left) => match self.gesture.take() {
                Some(Gesture::Press { origin, span }) if origin == point => {
                    self.jump(span.start);
                    return Action::OpenAt(span);
                }
                Some(Gesture::Press { span, .. } | Gesture::Drag { span }) => {
                    self.drag(geometry, point, &span);
                }
                None => {}
            },
            MouseEventKind::Down(MouseButton::Right) => {
                if let (Some(range), Some(hit)) =
                    (self.selection(), geometry.source_hit(point.x, point.y))
                    && range.start < hit.end
                    && hit.start < range.end
                {
                    return Action::Add(range);
                }
            }
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                let delta = if matches!(mouse.kind, MouseEventKind::ScrollUp) {
                    -3
                } else {
                    3
                };
                if geometry.source.contains(point) {
                    self.follow_caret = false;
                    self.source_top = self.source_top.saturating_add_signed(delta).min(
                        geometry
                            .source_rows
                            .saturating_sub(usize::from(geometry.source.height)),
                    );
                    return Action::Browse;
                } else if geometry.ledger.contains(point) {
                    self.ledger_top = self.ledger_top.saturating_add_signed(delta).min(
                        geometry
                            .ledger_rows
                            .saturating_sub(usize::from(geometry.ledger.height)),
                    );
                    return Action::Browse;
                }
            }
            _ => {}
        }
        Action::Stay
    }

    fn drag(&mut self, geometry: &Geometry, point: Position, origin: &Range<usize>) {
        if geometry.source.is_empty() {
            return;
        }
        let row = point
            .y
            .clamp(geometry.source.y, geometry.source.bottom() - 1);
        let col = point
            .x
            .clamp(geometry.source.x, geometry.source.right() - 1);
        let hit = geometry
            .source_hit(col, row)
            .or_else(|| {
                (geometry.source.x..col)
                    .rev()
                    .chain(col.saturating_add(1)..geometry.source.right())
                    .find_map(|col| geometry.source_hit(col, row))
            })
            .or_else(|| {
                let row = geometry.source_top + usize::from(row - geometry.source.y);
                geometry.source_offset(row, 0).map(|offset| offset..offset)
            });
        if let Some(hit) = hit {
            (self.anchor, self.caret) = if hit.start < origin.start {
                (origin.end, hit.start)
            } else {
                (origin.start, hit.end)
            };
            self.preferred_column = None;
            self.active_note = None;
        }
    }
}

fn reveal(top: usize, height: u16, row: Option<usize>) -> usize {
    if let Some(row) = row
        && height != 0
    {
        top.clamp((row + 1).saturating_sub(usize::from(height)), row)
    } else {
        top
    }
}

pub(super) struct NoteList {
    pub(super) ids: Vec<u64>,
    pub(super) index: usize,
    pub(super) top: usize,
    pub(super) rows: Rect,
}

impl NoteList {
    pub(super) fn new(ids: Vec<u64>) -> Self {
        Self {
            ids,
            index: 0,
            top: 0,
            rows: Rect::default(),
        }
    }

    pub(super) fn selected(&self) -> Option<u64> {
        self.ids.get(self.index).copied()
    }

    pub(super) fn key(&mut self, key: KeyEvent) -> Action {
        if !key.modifiers.is_empty() {
            return Action::Stay;
        }
        match key.code {
            KeyCode::Up => self.index = self.index.saturating_sub(1),
            KeyCode::Down => self.index = (self.index + 1).min(self.ids.len().saturating_sub(1)),
            _ if key.kind != KeyEventKind::Press => {}
            KeyCode::Esc | KeyCode::Tab => return Action::Focus(Focus::Plan),
            KeyCode::Enter => return self.selected().map_or(Action::Stay, Action::Edit),
            KeyCode::Delete => return self.selected().map_or(Action::Stay, Action::Delete),
            KeyCode::Right => return self.selected().map_or(Action::Stay, Action::Jump),
            _ => {}
        }
        Action::Stay
    }

    pub(super) fn mouse(&mut self, mouse: MouseEvent) -> Action {
        if !self.rows.contains(Position::new(mouse.column, mouse.row)) {
            return Action::Stay;
        }
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                let row = self.top + usize::from(mouse.row - self.rows.y);
                self.ids
                    .get(row)
                    .copied()
                    .map_or(Action::Stay, Action::Edit)
            }
            MouseEventKind::ScrollUp => {
                self.index = self.index.saturating_sub(3);
                Action::Stay
            }
            MouseEventKind::ScrollDown => {
                self.index = (self.index + 3).min(self.ids.len().saturating_sub(1));
                Action::Stay
            }
            _ => Action::Stay,
        }
    }
}

pub(super) enum Target {
    New(Range<usize>),
    Existing(u64),
}

impl Target {
    pub(super) fn id(&self) -> Option<u64> {
        match self {
            Self::New(_) => None,
            Self::Existing(id) => Some(*id),
        }
    }
}

pub(super) struct Editor {
    target: Target,
    pub(super) field: TextArea,
    pub(super) state: TextAreaState,
}

impl Editor {
    pub(super) fn new(target: Target, text: &str) -> Self {
        let mut field = TextArea::new();
        let text = sanitize_user_text(text.into());
        field.set_text_clearing_elements(&text);
        field.set_cursor(text.len());
        Self {
            target,
            field,
            state: TextAreaState::default(),
        }
    }

    pub(super) fn target(&self) -> &Target {
        &self.target
    }

    pub(super) fn text(&self) -> &str {
        self.field.text()
    }

    pub(super) fn key(&mut self, key: KeyEvent) -> Action {
        match (key.code, key.modifiers) {
            (KeyCode::Esc, KeyModifiers::NONE) if key.kind == KeyEventKind::Press => {
                return Action::Focus(Focus::Plan);
            }
            (KeyCode::Enter, KeyModifiers::NONE) => {
                return if key.kind == KeyEventKind::Press {
                    Action::Save
                } else {
                    Action::Stay
                };
            }
            (KeyCode::Enter, KeyModifiers::SHIFT) => self.field.insert_str("\n"),
            (KeyCode::Char('s'), KeyModifiers::CONTROL) => {}
            _ => self.field.input(key),
        }
        Action::Stay
    }

    pub(super) fn paste(&mut self, text: &str) {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        self.field.insert_str(&sanitize_user_text(text.into()));
    }

    pub(super) fn mouse(&mut self, mouse: MouseEvent) {
        if !self.field.scroll_mouse(mouse, &mut self.state) {
            self.field.handle_mouse(mouse, self.state);
        }
    }
}
