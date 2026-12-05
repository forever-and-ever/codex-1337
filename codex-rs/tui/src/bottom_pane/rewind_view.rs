//! The composer's stand-in while rewinding: one line naming the mode and its keys.
//!
//! App owns the selection and dismisses this view only when the browser closes or a confirmed
//! cutover hands back the composer.

use crossterm::event::KeyCode;
use crossterm::event::KeyEvent;
use crossterm::event::KeyEventKind;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Stylize;
use ratatui::text::Line;
use ratatui::text::Span;
use ratatui::widgets::Widget;

use super::BottomPane;
use super::BottomPaneView;
use super::CancellationEvent;
use super::menu_surface_padding_height;
use super::render_menu_surface;
use crate::app_event::AppEvent;
use crate::app_event_sender::AppEventSender;
use crate::footer_hint::first_fitting_line;
use crate::key_hint;
use crate::render::renderable::Renderable;
use crate::style::accent_color;

const REWIND_VIEW_ID: &str = "rewind";

const HINTS: [(&[KeyCode], &str); 5] = [
    (&[KeyCode::Up, KeyCode::Down], " prompt"),
    (&[KeyCode::Left, KeyCode::Right], " version"),
    (&[KeyCode::Enter], " edit"),
    (&[KeyCode::Esc], " keep"),
    (&[KeyCode::End], " last chat"),
];

/// A rewind key, as `App` receives it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RewindInput {
    /// Select the previous prompt.
    Older,
    /// Select the next prompt.
    Newer,
    /// Browse the sibling immediately to the left.
    Left,
    /// Browse the sibling immediately to the right.
    Right,
    /// Edit the selected prompt.
    Edit,
    /// Keep the displayed history.
    Keep,
    /// Return to the last chat.
    LastChat,
    /// Close the browser without changing history.
    Dismiss,
}

pub(crate) enum RewindStatus {
    Browse,
    Loading,
    Applying,
    Notice(String),
}

struct RewindView {
    app_event_tx: AppEventSender,
    status: RewindStatus,
}

impl RewindView {
    fn line(&self, width: u16) -> Line<'static> {
        let title = || match &self.status {
            RewindStatus::Browse => "Rewind".bold().fg(accent_color()),
            RewindStatus::Loading => "Loading history…".bold().fg(accent_color()),
            RewindStatus::Applying => "Switching history…".bold().fg(accent_color()),
            RewindStatus::Notice(message) => message.clone().bold().fg(accent_color()),
        };
        if !matches!(self.status, RewindStatus::Browse) {
            return Line::from(title());
        }
        let mut spans = vec![title(), "  ".into()];
        for (index, (keys, action)) in HINTS.into_iter().enumerate() {
            if index > 0 {
                spans.push(" · ".dim());
            }
            spans.extend(keys.iter().map(|&key| Span::from(key_hint::plain(key))));
            spans.push(action.dim());
        }
        first_fitting_line([Line::from(spans), Line::from(title())], width)
    }
}

impl Renderable for RewindView {
    fn render(&self, area: Rect, buf: &mut Buffer) {
        let area = render_menu_surface(area, buf);
        self.line(area.width).render(area, buf);
    }

    fn desired_height(&self, _width: u16) -> u16 {
        1 + menu_surface_padding_height()
    }
}

impl BottomPaneView for RewindView {
    fn handle_key_event(&mut self, key: KeyEvent) {
        // Held Enter or Escape must not repeat into the composer the rewind hands back.
        let press = key.kind == KeyEventKind::Press;
        let input = if press && key_hint::ctrl(KeyCode::Char('c')).is_press(key) {
            RewindInput::Dismiss
        } else if press && key_hint::plain(KeyCode::Esc).is_press(key) {
            RewindInput::Keep
        } else if press && key_hint::plain(KeyCode::Enter).is_press(key) {
            RewindInput::Edit
        } else if press && key_hint::plain(KeyCode::End).is_press(key) {
            RewindInput::LastChat
        } else if key_hint::plain(KeyCode::Left).is_press(key) {
            RewindInput::Left
        } else if key_hint::plain(KeyCode::Right).is_press(key) {
            RewindInput::Right
        } else if key_hint::plain(KeyCode::Up).is_press(key) {
            RewindInput::Older
        } else if key_hint::plain(KeyCode::Down).is_press(key) {
            RewindInput::Newer
        } else {
            return;
        };
        self.app_event_tx.send(AppEvent::Rewind(input));
    }

    fn view_id(&self) -> Option<&'static str> {
        Some(REWIND_VIEW_ID)
    }

    fn on_ctrl_c(&mut self) -> CancellationEvent {
        self.app_event_tx
            .send(AppEvent::Rewind(RewindInput::Dismiss));
        CancellationEvent::Handled
    }

    fn prefer_esc_to_handle_key_event(&self) -> bool {
        true
    }
}

impl BottomPane {
    /// Replace the composer with the rewind view.
    pub(crate) fn show_rewind(&mut self) {
        let view = RewindView {
            app_event_tx: self.app_event_tx.clone(),
            status: RewindStatus::Browse,
        };
        self.show_view(Box::new(view));
    }

    pub(crate) fn set_rewind_status(&mut self, status: RewindStatus) {
        self.replace_view_if_present(
            REWIND_VIEW_ID,
            Box::new(RewindView {
                app_event_tx: self.app_event_tx.clone(),
                status,
            }),
        );
    }

    pub(crate) fn rewind_has_focus(&self) -> bool {
        self.active_view().and_then(BottomPaneView::view_id) == Some(REWIND_VIEW_ID)
    }

    pub(crate) fn route_rewind_key(&mut self, key: KeyEvent) {
        if self.consume_view_transition_key_event(key) {
            return;
        }
        if let Some(view) = self
            .view_stack
            .last_mut()
            .filter(|view| view.view_id() == Some(REWIND_VIEW_ID))
        {
            view.handle_key_event(key);
        }
    }

    pub(crate) fn dismiss_rewind(&mut self) {
        self.dismiss_view_by_id(REWIND_VIEW_ID);
    }

    /// Anywhere in the stack: an approval may cover the rewind view without ending the rewind.
    pub(crate) fn shows_rewind(&self) -> bool {
        self.view_stack
            .iter()
            .any(|view| view.view_id() == Some(REWIND_VIEW_ID))
    }
}
