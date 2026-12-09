//! One live board for the focused thread. A snapshot and a notification can arrive in either order.
use super::App;
use super::thread_events::ConnectionEpoch;
use crate::app_event::AppEvent;
use crate::app_server_session::AppServerSession;
use crate::backend_id::BackendId;
use crate::pager_overlay::{Overlay, StaticOverlay};
use crate::tui::Tui;
use codex_app_server_protocol::{
    ClientRequest, RequestId, ThreadPinsReadParams, ThreadPinsReadResponse,
    ThreadPinsUpdatedNotification,
};
use codex_protocol::ThreadId;
use codex_protocol::pins::PinBoard;
use ratatui::style::Stylize;
use ratatui::text::Line;
use std::time::Duration;
use tokio_util::task::AbortOnDropHandle;
use uuid::Uuid;

pub(crate) enum Event {
    Open,
    Snapshot(Uuid, Result<PinBoard, String>),
}

// App-event diagnostics are not another store for pin text.
impl std::fmt::Debug for Event {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Open => f.write_str("Open"),
            Self::Snapshot(id, _) => f.debug_tuple("Snapshot").field(id).finish(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Focus {
    backend: BackendId,
    thread: ThreadId,
    epoch: ConnectionEpoch,
    offline: bool,
}

enum Read {
    Pending {
        id: Uuid,
        _task: AbortOnDropHandle<()>,
    },
    Finished,
    Failed(String),
}

pub(super) struct FocusedPins {
    focus: Focus,
    board: Option<PinBoard>,
    read: Read,
}

fn accept(board: &mut Option<PinBoard>, incoming: PinBoard) -> Result<bool, String> {
    if board
        .as_ref()
        .is_some_and(|old| old.revision >= incoming.revision)
    {
        return Ok(false);
    }
    incoming.validate()?;
    *board = Some(incoming);
    Ok(true)
}

impl App {
    fn pin_focus(&self, backend: BackendId) -> Option<Focus> {
        let thread = self.chat_widget.thread_id()?;
        (self.current_displayed_thread_id() == Some(thread)).then_some(Focus {
            backend,
            thread,
            epoch: self.reconnect.connection_epoch,
            offline: self.reconnect.offline,
        })
    }

    pub(super) fn visible_pin_board(&self) -> Option<&PinBoard> {
        let feed = self.pins.as_ref()?;
        (self.pin_focus(self.agents_overview_owner()) == Some(feed.focus))
            .then_some(feed.board.as_ref())
            .flatten()
    }

    pub(super) fn sync_pin_focus(&mut self, server: &AppServerSession, tui: &mut Tui) {
        let focus = self.pin_focus(server.backend_id());
        if self.pins.as_ref().map(|feed| feed.focus) == focus {
            return;
        }
        let same_thread = self.pins.as_ref().zip(focus).is_some_and(|(old, new)| {
            old.focus.backend == new.backend && old.focus.thread == new.thread
        });
        let previous = self
            .pins
            .take()
            .filter(|_| same_thread)
            .and_then(|feed| feed.board);
        if !same_thread && matches!(self.overlay, Some(Overlay::Pins(_))) {
            self.close_transcript_overlay(tui);
        }
        if let Some(focus) = focus {
            self.pins = Some(FocusedPins {
                focus,
                board: previous,
                read: Read::Finished,
            });
            self.refresh_pin_snapshot(server);
        }
        self.pins_changed();
    }

    pub(super) fn refresh_pin_snapshot(&mut self, server: &AppServerSession) {
        let Some(feed) = self.pins.as_mut() else {
            return;
        };
        if self.reconnect.offline || feed.focus.backend != server.backend_id() {
            feed.read = Read::Failed("Reconnect to read pins.".into());
            return;
        }
        let id = Uuid::new_v4();
        let thread_id = feed.focus.thread.to_string();
        let handle = server.request_handle();
        let tx = self.app_event_tx.clone();
        feed.read = Read::Pending {
            id,
            _task: AbortOnDropHandle::new(tokio::spawn(async move {
                let request = ClientRequest::ThreadPinsRead {
                    request_id: RequestId::String(id.to_string()),
                    params: ThreadPinsReadParams { thread_id },
                };
                let result = match tokio::time::timeout(
                    Duration::from_secs(15),
                    handle.request_typed::<ThreadPinsReadResponse>(request),
                )
                .await
                {
                    Ok(Ok(response)) => Ok(response.board),
                    Ok(Err(error)) => Err(error.to_string()),
                    Err(_) => Err("Pin lookup timed out.".into()),
                };
                tx.send(AppEvent::Pins(Event::Snapshot(id, result)));
            })),
        };
    }

    pub(super) fn receive_pin_update(
        &mut self,
        server: &AppServerSession,
        update: &ThreadPinsUpdatedNotification,
    ) {
        let Some(focus) = self.pin_focus(server.backend_id()) else {
            return;
        };
        if let Some(feed) = &mut self.pins
            && feed.focus == focus
            && ThreadId::from_string(&update.thread_id).ok() == Some(focus.thread)
        {
            match accept(&mut feed.board, update.board.clone()) {
                Ok(true) => {
                    // A complete live board also recovers a failed snapshot. Keep any
                    // in-flight read: it may already have observed a later revision.
                    if matches!(feed.read, Read::Failed(_)) {
                        feed.read = Read::Finished;
                    }
                    self.pins_changed();
                }
                Err(reason) => tracing::warn!(%reason, "invalid pin notification"),
                Ok(false) => {}
            }
        }
    }

    pub(super) fn open_pins_view(&mut self) {
        self.app_event_tx.send(AppEvent::Pins(Event::Open));
    }

    pub(super) fn handle_pin_event(
        &mut self,
        tui: &mut Tui,
        server: &AppServerSession,
        event: Event,
    ) -> color_eyre::Result<()> {
        self.sync_pin_focus(server, tui);
        match event {
            Event::Open if self.overlay.is_none() => {
                if self
                    .pins
                    .as_ref()
                    .is_some_and(|feed| matches!(feed.read, Read::Failed(_)))
                {
                    self.refresh_pin_snapshot(server);
                }
                tui.enter_alt_screen()?;
                self.cancel_pending_key_chord();
                self.overlay = Some(Overlay::Pins(StaticOverlay::with_title(
                    self.pin_lines(),
                    "Pins".into(),
                    self.keymap.pager.clone(),
                )));
                tui.frame_requester().schedule_frame();
            }
            Event::Open => {}
            Event::Snapshot(id, result) => {
                if let Some(feed) = &mut self.pins
                    && matches!(feed.read, Read::Pending { id: expected, .. } if expected == id)
                {
                    feed.read = match result.and_then(|board| accept(&mut feed.board, board)) {
                        Ok(_) => Read::Finished,
                        Err(error) => Read::Failed(error),
                    };
                    self.pins_changed();
                }
            }
        }
        Ok(())
    }

    fn pins_changed(&mut self) {
        if matches!(self.overlay, Some(Overlay::Pins(_))) {
            let lines = self.pin_lines();
            if let Some(Overlay::Pins(view)) = &mut self.overlay {
                view.replace_lines(lines);
            }
        }
        self.chat_widget.request_redraw();
    }

    fn pin_lines(&self) -> Vec<Line<'static>> {
        let Some(feed) = &self.pins else {
            return vec!["No chat selected.".into()];
        };
        let mut lines = Vec::new();
        if let Read::Failed(error) = &feed.read {
            lines.push(format!("Could not refresh pins: {error}").into());
        }
        if let Some(board) = &feed.board {
            if board.pins.is_empty() {
                lines.push("No pins.".into());
            }
            for pin in &board.pins {
                if !lines.is_empty() {
                    lines.push(Line::default());
                }
                lines.push(Line::from(pin.key.clone().dim()));
                lines.extend(pin.text.split('\n').map(|line| Line::from(line.to_owned())));
            }
        } else if lines.is_empty() {
            lines.push("Loading pins…".into());
        }
        lines
    }
}

#[cfg(test)]
#[path = "pins_tests.rs"]
mod tests;
