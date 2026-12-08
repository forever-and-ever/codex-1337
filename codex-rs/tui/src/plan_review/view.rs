mod changes;
mod chrome;
mod interaction;
mod paint;

#[cfg(test)]
mod tests;

use std::io;
use std::mem;
use std::ops::Range;

use crossterm::event::KeyCode;
use crossterm::event::KeyEventKind;
use crossterm::event::MouseEventKind;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use crate::app_event::AppEvent;
use crate::app_event_sender::AppEventSender;
use crate::keymap::PagerKeymap;
use crate::plan_diff::PlanDiff;
use crate::tui::Tui;
use crate::tui::TuiEvent;

use super::Event;
use super::ReviewKey;
use super::ReviewNote;
use changes::Changes;
use changes::Comparison;
use changes::Surface;
use interaction::Browse;
use interaction::Editor;
use interaction::NoteList;
use interaction::Target;
use paint::Document;
use paint::Geometry;
use paint::PaintState;

pub(crate) struct ReviewView {
    key: ReviewKey,
    markdown: String,
    notes: Vec<ReviewNote>,
    tx: AppEventSender,
    document: Document,
    geometry: Geometry,
    pointer_ready: bool,
    browse: Browse,
    phase: Phase,
    notice: Option<String>,
    comparison: Comparison,
}

enum Phase {
    Ready(Focus),
    Saving {
        focus: Focus,
        after: Vec<ReviewNote>,
    },
    Sending,
    Closed,
}

enum Focus {
    Plan,
    Notes(NoteList),
    Editor(Box<Editor>),
}

enum Action {
    Stay,
    Browse,
    TogglePresentation,
    ToggleComparison,
    JumpToChange(usize),
    Focus(Focus),
    OpenAt(Range<usize>),
    Add(Range<usize>),
    Edit(u64),
    Jump(u64),
    Delete(u64),
    Save,
    Send,
    Close,
}

impl ReviewView {
    pub(crate) fn new(
        key: ReviewKey,
        markdown: String,
        notes: Vec<ReviewNote>,
        tx: AppEventSender,
    ) -> Self {
        let document = Document::new(&markdown);
        Self {
            key,
            markdown,
            notes,
            tx,
            document,
            geometry: Geometry::default(),
            pointer_ready: false,
            browse: Browse::default(),
            phase: Phase::Ready(Focus::Plan),
            notice: None,
            comparison: Comparison::default(),
        }
    }

    pub(crate) fn key(&self) -> &ReviewKey {
        &self.key
    }

    pub(crate) fn markdown(&self) -> &str {
        &self.markdown
    }

    pub(crate) fn set_comparison(
        &mut self,
        result: Result<Option<PlanDiff>, String>,
        keymap: PagerKeymap,
    ) {
        self.comparison = match result {
            Ok(Some(diff)) => {
                let surface = if diff.fits_full_plan(self.markdown())
                    && matches!(self.comparison, Comparison::Pending)
                    && matches!(self.phase, Phase::Ready(Focus::Plan))
                {
                    self.pointer_ready = false;
                    Surface::Changes
                } else {
                    Surface::Plan
                };
                Comparison::Available {
                    changes: Box::new(Changes::new(diff, keymap)),
                    surface,
                }
            }
            Ok(None) => Comparison::FirstPlan,
            Err(reason) => Comparison::Unavailable(format!("Changes unavailable: {reason}")),
        };
    }

    pub(crate) fn is_done(&self) -> bool {
        matches!(self.phase, Phase::Closed)
    }

    pub(crate) fn saved(&mut self, result: Result<(), String>) {
        let Phase::Saving { focus, after } = &mut self.phase else {
            return;
        };
        match result {
            Ok(()) => {
                self.notes = mem::take(after);
                let edited = match focus {
                    Focus::Editor(editor) => match editor.target() {
                        Target::New(_) => self.notes.last(),
                        Target::Existing(id) => self.notes.iter().find(|note| note.id == *id),
                    },
                    Focus::Notes(_) | Focus::Plan => None,
                };
                if let Some(note) = edited {
                    self.browse.focus_note(note);
                } else {
                    self.browse.clear_selection();
                    self.browse.active_note = self
                        .browse
                        .active_note
                        .filter(|id| self.notes.iter().any(|note| note.id == *id));
                }
                self.notice = Some("Draft saved".to_owned());
                self.phase = Phase::Ready(Focus::Plan);
            }
            Err(reason) => {
                self.notice = Some(format!("Could not save draft: {reason}"));
                self.phase = Phase::Ready(mem::replace(focus, Focus::Plan));
            }
        }
    }

    pub(crate) fn send_failed(&mut self, mut reason: String) {
        if matches!(self.phase, Phase::Sending) {
            reason.insert_str(0, "Could not send notes: ");
            self.notice = Some(reason);
            self.phase = Phase::Ready(Focus::Plan);
        }
    }

    pub(crate) fn handle_event(&mut self, tui: &mut Tui, event: TuiEvent) -> io::Result<()> {
        if matches!(
            event,
            TuiEvent::Draw | TuiEvent::Resize(_) | TuiEvent::Resume | TuiEvent::FocusGained
        ) {
            tui.draw(u16::MAX, |frame| {
                if let Some(cursor) = self.paint(frame.area(), frame.buffer_mut()) {
                    frame.set_cursor_position(cursor);
                }
            })
        } else if matches!(&event, TuiEvent::Mouse(mouse) if mouse.kind == MouseEventKind::Moved) {
            Ok(())
        } else {
            self.input(event);
            tui.frame_requester().schedule_interactive_frame();
            Ok(())
        }
    }

    fn input(&mut self, event: TuiEvent) {
        let Phase::Ready(focus) = &mut self.phase else {
            return;
        };
        let previous_focus = mem::discriminant(focus);
        let action = match (&mut *focus, event) {
            (_, TuiEvent::Mouse(_)) if !self.pointer_ready => Action::Stay,
            (_, TuiEvent::Key(key)) if key.kind == KeyEventKind::Release => Action::Stay,
            (Focus::Plan, TuiEvent::Key(key)) => {
                if matches!(self.comparison, Comparison::Available { .. })
                    && changes::plain_press(key, KeyCode::Char('d'))
                {
                    Action::ToggleComparison
                } else if let Some(changes) = self.comparison.shown_mut() {
                    changes.key(key)
                } else {
                    self.browse
                        .key(key, &self.document, &self.geometry, &self.notes)
                }
            }
            (Focus::Plan, TuiEvent::Mouse(mouse)) => {
                if let Some(changes) = self.comparison.shown_mut() {
                    changes.mouse(mouse)
                } else {
                    self.browse.mouse(mouse, &self.geometry)
                }
            }
            (Focus::Notes(list), TuiEvent::Key(key)) => list.key(key),
            (Focus::Notes(list), TuiEvent::Mouse(mouse)) => list.mouse(mouse),
            (Focus::Editor(editor), TuiEvent::Key(key)) => editor.key(key),
            (Focus::Editor(editor), TuiEvent::Paste(text)) => {
                editor.paste(&text);
                Action::Stay
            }
            (Focus::Editor(editor), TuiEvent::Mouse(mouse)) => {
                editor.mouse(mouse);
                Action::Stay
            }
            (focus, TuiEvent::FocusLost) => {
                self.browse.cancel_gesture();
                if let Focus::Editor(editor) = focus {
                    editor.field.end_mouse_drag();
                }
                Action::Stay
            }
            _ => Action::Stay,
        };
        self.apply(action);
        // Pointer coordinates address the last painted surface, not the keyboard focus.
        if !matches!(&self.phase, Phase::Ready(focus) if mem::discriminant(focus) == previous_focus)
        {
            self.pointer_ready = false;
        }
    }

    fn apply(&mut self, action: Action) {
        if !matches!(action, Action::Stay) {
            self.comparison.keep_plan();
        }
        if matches!(action, Action::Stay | Action::Browse) {
            return;
        }
        self.notice = None;
        self.browse.cancel_gesture();
        match action {
            Action::Stay | Action::Browse => {}
            Action::ToggleComparison | Action::JumpToChange(_) => {
                self.comparison.toggle();
                if let Action::JumpToChange(offset) = action {
                    self.browse.jump(offset);
                }
                self.pointer_ready = false;
                self.geometry = Geometry::default();
            }
            Action::TogglePresentation => {
                self.browse.source_top = self
                    .document
                    .toggle_presentation(&self.markdown, self.browse.source_top);
                self.pointer_ready = false;
                self.geometry = Geometry::default();
            }
            Action::Close => self.phase = Phase::Closed,
            Action::Focus(focus) => self.phase = Phase::Ready(focus),
            Action::OpenAt(range) => {
                let ids: Vec<_> = self
                    .notes
                    .iter()
                    .filter(|note| note.range.start < range.end && range.start < note.range.end)
                    .map(|note| note.id)
                    .collect();
                match ids.as_slice() {
                    [] => {}
                    [id] => self.apply(Action::Edit(*id)),
                    _ => self.phase = Phase::Ready(Focus::Notes(NoteList::new(ids))),
                }
            }
            Action::Add(range) => {
                let Some(range) = self.document.visible_selection(range) else {
                    return;
                };
                if self
                    .markdown
                    .get(range.clone())
                    .is_none_or(|quote| quote.trim().is_empty())
                {
                    self.notice = Some("Select some plan text to add a note".to_owned());
                } else {
                    self.phase =
                        Phase::Ready(Focus::Editor(Box::new(Editor::new(Target::New(range), ""))));
                }
            }
            Action::Edit(id) => {
                if let Some(note) = self.notes.iter().find(|note| note.id == id) {
                    self.browse.focus_note(note);
                    self.phase = Phase::Ready(Focus::Editor(Box::new(Editor::new(
                        Target::Existing(id),
                        &note.text,
                    ))));
                }
            }
            Action::Jump(id) => {
                if let Some(note) = self.notes.iter().find(|note| note.id == id) {
                    self.browse.focus_note(note);
                    self.phase = Phase::Ready(Focus::Plan);
                }
            }
            Action::Delete(id) => {
                let mut after = self.notes.clone();
                after.retain(|note| note.id != id);
                self.request_save(after);
            }
            Action::Save => self.save_editor(),
            Action::Send if self.notes.is_empty() => {
                self.notice = Some("Add a note before sending".to_owned());
            }
            Action::Send => {
                self.phase = Phase::Sending;
                self.tx.send(AppEvent::PlanReview(Event::Send {
                    key: self.key.clone(),
                    markdown: self.markdown.clone(),
                    notes: self.notes.clone(),
                }));
            }
        }
    }

    fn save_editor(&mut self) {
        let Phase::Ready(Focus::Editor(editor)) = &self.phase else {
            return;
        };
        let text = editor.text();
        if text.trim().is_empty() {
            self.notice = Some("Write a note before saving".to_owned());
            return;
        }

        let mut after = self.notes.clone();
        match editor.target() {
            Target::New(range) => {
                let Some(id) = after
                    .iter()
                    .map(|note| note.id)
                    .max()
                    .unwrap_or(0)
                    .checked_add(1)
                else {
                    self.notice = Some("No more notes can be added to this plan".to_owned());
                    return;
                };
                let Some(quote) = self.markdown.get(range.clone()) else {
                    self.notice = Some("This selection is no longer available".to_owned());
                    return;
                };
                after.push(ReviewNote {
                    id,
                    range: range.clone(),
                    quote: quote.to_owned(),
                    text: text.to_owned(),
                });
            }
            Target::Existing(id) => {
                let Some(note) = after.iter_mut().find(|note| note.id == *id) else {
                    self.notice = Some("This note is no longer available".to_owned());
                    return;
                };
                text.clone_into(&mut note.text);
            }
        }
        self.request_save(after);
    }

    fn request_save(&mut self, after: Vec<ReviewNote>) {
        let Phase::Ready(focus) = &mut self.phase else {
            return;
        };
        self.tx.send(AppEvent::PlanReview(Event::Save {
            key: self.key.clone(),
            before: self.notes.clone(),
            after: after.clone(),
        }));
        self.phase = Phase::Saving {
            focus: mem::replace(focus, Focus::Plan),
            after,
        };
    }

    fn paint(&mut self, area: Rect, buf: &mut Buffer) -> Option<(u16, u16)> {
        let ready = matches!(self.phase, Phase::Ready(_));
        self.pointer_ready = ready && !area.is_empty();
        let (focus, notice) = match &mut self.phase {
            Phase::Ready(focus) => (Some(focus), self.notice.as_deref()),
            Phase::Saving { focus, .. } => (Some(focus), Some("Saving draft…")),
            Phase::Sending => (None, Some("Sending notes…")),
            Phase::Closed => return None,
        };
        let hints = if ready && let Some(focus) = focus.as_deref() {
            Some(match focus {
                Focus::Plan => self.comparison.shown().map_or(
                    chrome::Hints::Plan {
                        presentation: self.document.presentation,
                        has_changes: matches!(self.comparison, Comparison::Available { .. }),
                    },
                    chrome::Hints::Changes,
                ),
                Focus::Notes(_) => chrome::Hints::Notes,
                Focus::Editor(_) => chrome::Hints::Editor,
            })
        } else {
            None
        };
        let body = chrome::surround(
            area,
            buf,
            self.notes.len(),
            notice.or_else(|| self.comparison.notice()),
            hints,
        );
        if matches!(focus.as_deref(), Some(Focus::Plan) | None)
            && let Some(changes) = self.comparison.shown_mut()
        {
            changes.paint(body, buf);
            return None;
        }
        let modal_note = match focus.as_deref() {
            Some(Focus::Notes(list)) => list.selected(),
            Some(Focus::Editor(editor)) => editor.target().id(),
            Some(Focus::Plan) | None => None,
        };
        let active = if matches!(focus.as_deref(), Some(Focus::Plan) | None) {
            self.browse.active_note
        } else {
            modal_note
        };
        self.geometry = self.document.paint(
            body,
            buf,
            PaintState {
                notes: &self.notes,
                source_top: self.browse.source_top,
                selection: self.browse.selection(),
                active,
                ledger_top: self.browse.ledger_top,
            },
        );
        let focused_note = modal_note.and_then(|id| self.notes.iter().find(|note| note.id == id));
        let (source_top, ledger_top) = self.browse.reconcile(&self.geometry, focused_note);
        if source_top != self.geometry.source_top || ledger_top != self.geometry.ledger_top {
            self.geometry = self.document.paint(
                body,
                buf,
                PaintState {
                    notes: &self.notes,
                    source_top,
                    selection: self.browse.selection(),
                    active,
                    ledger_top,
                },
            );
        }

        let cursor = match focus {
            Some(Focus::Notes(list)) => {
                chrome::notes(body, buf, list, &self.notes, &self.document);
                None
            }
            Some(Focus::Editor(editor)) => chrome::editor(
                body,
                buf,
                editor,
                &self.markdown,
                &self.document,
                &self.notes,
            ),
            Some(Focus::Plan) => self.geometry.source_cursor(self.browse.caret),
            None => None,
        };
        cursor.filter(|_| ready)
    }
}
