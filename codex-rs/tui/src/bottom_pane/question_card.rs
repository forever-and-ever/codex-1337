use super::AsyncQuestions;
use super::BottomPane;
use super::BottomPaneView;
use super::ChatComposer;
use super::ClipboardPasteTarget;
use super::RequestUserInputOverlay;
use super::UserInputRequest;
use crate::clipboard_copy::SelectionTarget;
use crate::key_hint;
use crate::render::renderable::Renderable;
use crate::terminal_hyperlinks::HyperlinkLine;
use crossterm::cursor::SetCursorStyle;
use crossterm::event::KeyCode;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Stylize;
use ratatui::text::Line;
use ratatui::widgets::Block;
use ratatui::widgets::Widget;
use std::time::Instant;

#[derive(Clone, Copy)]
enum QuestionSource<'a> {
    Async(&'a AsyncQuestions),
    Server(&'a RequestUserInputOverlay),
}

pub(crate) struct QuestionCard<'a> {
    source: QuestionSource<'a>,
    binding: Option<key_hint::ShortcutHint>,
    escape_back: bool,
}

impl BottomPane {
    pub(crate) fn focused_sync_question(&self) -> Option<&RequestUserInputOverlay> {
        self.sync_questions
            .as_deref()
            .filter(|questions| questions.card_focused)
    }

    pub(super) fn focused_sync_question_mut(&mut self) -> Option<&mut RequestUserInputOverlay> {
        self.sync_questions
            .as_deref_mut()
            .filter(|questions| questions.card_focused)
    }

    pub(super) fn handle_sync_question_key(
        &mut self,
        key_event: crossterm::event::KeyEvent,
        routed_key: key_hint::KeyBinding,
    ) -> bool {
        if self.has_active_view() {
            return false;
        }
        let Some(question) = self.focused_sync_question_mut() else {
            return false;
        };
        if !question.queued_prompt_needs_draw() {
            if key_hint::ctrl(KeyCode::Char('c')).is_press(key_event) {
                question.on_ctrl_c();
            } else {
                question.handle_key_event(key_event);
            }
            if question.queued_prompt_needs_draw() || question.is_complete() {
                self.guard_question_key(routed_key);
            }
            self.retain_sync_questions();
            self.request_redraw();
            self.schedule_active_view_frame();
        }
        true
    }

    pub(crate) fn guard_question_key(&mut self, key: key_hint::KeyBinding) {
        self.suppress_current_view_key_until_release(
            key,
            Instant::now(),
            super::ActivationKeySuppression::ViewTransition,
        );
    }

    pub(super) fn active_composer_selection_mut(&mut self) -> Option<&mut ChatComposer> {
        if self.has_active_view() {
            return None;
        }
        if self.focused_sync_question().is_some() {
            return self.focused_sync_question_mut()?.card_composer_mut();
        }
        if let Some(questions) = self.questions.as_deref_mut().filter(|q| q.expanded) {
            return questions
                .focus_is_notes()
                .then_some(&mut questions.composer);
        }
        Some(&mut self.composer)
    }

    pub(super) fn tick_sync_questions_at(&mut self, now: Instant) {
        if let Some(question) = &mut self.sync_questions {
            if question.pre_draw_tick(now) {
                self.request_redraw();
            }
            self.retain_sync_questions();
        }
    }

    pub(super) fn retain_sync_questions(&mut self) {
        if self
            .sync_questions
            .as_deref()
            .is_some_and(BottomPaneView::is_complete)
        {
            self.sync_questions = None;
            self.request_redraw();
        }
    }

    pub fn push_user_input_request(&mut self, request: UserInputRequest) {
        if let Some(questions) = &mut self.sync_questions {
            questions.try_consume_user_input_request(request);
        } else {
            self.sync_questions = Some(Box::new(RequestUserInputOverlay::new_with_keymap(
                request,
                self.app_event_tx.clone(),
                self.has_input_focus,
                self.enhanced_keys_supported,
                self.disable_paste_burst,
                self.keymap.clone(),
            )));
        }
        self.schedule_active_view_frame();
        self.request_redraw();
    }

    pub(crate) fn clipboard_paste_target(
        &self,
        source: SelectionTarget,
        shortcut: Option<KeyCode>,
    ) -> Option<ClipboardPasteTarget> {
        if self.has_active_view() {
            return None;
        }
        if let Some(question) = self.focused_sync_question() {
            let (request, index) = question.draft_id();
            let target = question
                .card_composer()?
                .clipboard_paste_target(source, shortcut)?;
            return Some(ClipboardPasteTarget::ServerAnswer(
                request,
                index,
                Box::new(target),
            ));
        }
        if let Some(question) = self.questions.as_deref().filter(|q| q.expanded) {
            if !question.focus_is_notes() {
                return None;
            }
            let target = question.composer.clipboard_paste_target(source, shortcut)?;
            return Some(ClipboardPasteTarget::AsyncAnswer(
                question.draft_id()?.to_string(),
                Box::new(target),
            ));
        }
        if shortcut.is_none() && !self.no_modal_or_popup_active() {
            return None;
        }
        self.composer.clipboard_paste_target(source, shortcut)
    }

    pub(crate) fn finish_composer_copy(
        &mut self,
        completion: &(u64, crate::clipboard_copy::worker::CopyResult),
        visible: bool,
    ) -> Option<usize> {
        let main_active = visible
            && !self.has_active_view()
            && !self.question_card().is_some_and(|card| card.focused());
        let main = self.composer.finish_copy(completion, main_active);
        let asynchronous = self.questions.as_deref_mut().and_then(|question| {
            question
                .composer
                .finish_copy(completion, visible && question.expanded)
        });
        let server = self.sync_questions.as_deref_mut().and_then(|question| {
            let focused = question.card_focused;
            question
                .card_composer_mut()?
                .finish_copy(completion, visible && focused)
        });
        main.or(asynchronous).or(server)
    }
}

impl BottomPane {
    pub(crate) fn has_pending_questions(&self) -> bool {
        self.sync_questions.is_some() || self.questions.as_deref().is_some_and(|q| !q.is_complete())
    }

    pub(crate) fn question_card(&self) -> Option<QuestionCard<'_>> {
        if self.has_active_view() {
            return None;
        }
        let asynchronous = self.questions.as_deref().filter(|q| !q.is_complete());
        let server = self.sync_questions.as_deref().filter(|q| !q.is_complete());
        let source = if let Some(question) = asynchronous.filter(|q| q.expanded) {
            QuestionSource::Async(question)
        } else if let Some(question) = server {
            QuestionSource::Server(question)
        } else {
            QuestionSource::Async(asynchronous?)
        };
        Some(QuestionCard {
            source,
            binding: self.pending_input_preview.edit_binding,
            escape_back: true,
        })
    }

    pub(crate) fn set_question_card_focus(&mut self, focused: bool) -> bool {
        let Some(card) = self
            .question_card()
            .filter(|card| card.focused() != focused)
        else {
            return false;
        };
        match card.source {
            QuestionSource::Async(_) => {
                if let Some(question) = &mut self.questions {
                    question.set_expanded(focused);
                    if !focused {
                        question.composer.end_mouse_drag();
                    }
                }
            }
            QuestionSource::Server(_) => {
                if let Some(question) = &mut self.sync_questions {
                    question.set_card_focus(focused);
                }
            }
        }
        self.composer.end_mouse_drag();
        self.request_redraw();
        true
    }
}

impl QuestionCard<'_> {
    pub(crate) fn with_async_escape(mut self, escape: bool) -> Self {
        if matches!(self.source, QuestionSource::Async(_)) {
            self.escape_back = escape;
        }
        self
    }

    pub(crate) fn focused(&self) -> bool {
        match self.source {
            QuestionSource::Async(question) => question.expanded,
            QuestionSource::Server(question) => question.card_focused,
        }
    }

    fn editor(&self) -> Option<&dyn Renderable> {
        self.focused().then_some(match self.source {
            QuestionSource::Async(question) => question as &dyn Renderable,
            QuestionSource::Server(question) => question as &dyn Renderable,
        })
    }

    fn preview(&self, width: u16) -> Vec<HyperlinkLine> {
        match self.source {
            QuestionSource::Async(question) => question.wrapped_question_lines(width),
            QuestionSource::Server(question) => question.card_preview(width),
        }
    }

    fn editor_area(&self, area: Rect) -> Rect {
        if area.height < 5 {
            area
        } else {
            self.frame().inner(area)
        }
    }

    fn frame(&self) -> Block<'static> {
        let label = match self.source {
            QuestionSource::Server(question) if question.card_is_blocking() => "Waiting for you",
            _ => "Question",
        };
        let title = if self.focused() {
            if self.escape_back {
                format!(" {label} · Esc back to prompt ")
            } else {
                format!(" {label} ")
            }
        } else {
            let progress = match self.source {
                QuestionSource::Async(question) => Some(question.progress_prefix_text()),
                QuestionSource::Server(question) => question.card_progress(),
            };
            progress.map_or_else(
                || format!(" {label} "),
                |progress| format!(" {label} · {progress} "),
            )
        };
        let style = if self.focused() {
            crate::style::accent_style()
        } else {
            ratatui::style::Style::default().fg(crate::warpaint::Figure::Ink.color())
        };
        let block = Block::bordered().border_style(style).title(title);
        if self.focused() {
            block
        } else {
            let mut hint = Line::from(" Click");
            if let Some(binding) = self.binding {
                hint.spans.push(" or ".into());
                hint.spans.extend(binding.spans());
            }
            hint.spans.push(" to answer ".into());
            block.title_bottom(hint.dim())
        }
    }
}

impl Renderable for QuestionCard<'_> {
    fn desired_height(&self, width: u16) -> u16 {
        let width = width.saturating_sub(2);
        let content = self.editor().map_or_else(
            || {
                u16::try_from(self.preview(width).len())
                    .unwrap_or(u16::MAX)
                    .clamp(1, 4)
            },
            |editor| editor.desired_height(width),
        );
        content.saturating_add(2)
    }

    fn render(&self, area: Rect, buf: &mut Buffer) {
        if area.is_empty() {
            return;
        }
        let block = self.frame();
        let rows = block.inner(area);
        if let Some(editor) = self.editor() {
            if area.height >= 5 {
                block.render(area, buf);
            }
            editor.render(self.editor_area(area), buf);
            return;
        }
        block.render(area, buf);
        if rows.width > 0 {
            let lines = self.preview(rows.width);
            for (y, line) in (rows.top()..rows.bottom()).zip(&lines) {
                let truncated = y + 1 == rows.bottom() && lines.len() > usize::from(rows.height);
                let width = rows.width - u16::from(truncated);
                line.render_fitted(Rect::new(rows.x, y, width, 1), buf);
                if truncated {
                    buf.set_string(rows.right() - 1, y, "…", ratatui::style::Style::default());
                }
            }
        }
    }

    fn cursor_pos(&self, area: Rect) -> Option<(u16, u16)> {
        self.editor()?.cursor_pos(self.editor_area(area))
    }

    fn cursor_style(&self, area: Rect) -> SetCursorStyle {
        self.editor()
            .map_or(SetCursorStyle::DefaultUserShape, |editor| {
                editor.cursor_style(self.editor_area(area))
            })
    }
}
