//! The rewind viewport never owns the live transcript. A guarded checkout or edit is the only
//! way out of the browser into a different conversation prefix.

use std::collections::HashMap;
use std::sync::Arc;

use codex_app_server_protocol::RequestId;
use codex_app_server_protocol::SortDirection;
use codex_app_server_protocol::ThreadBranchesPageParams;
use codex_app_server_protocol::ThreadBranchesPageResponse;
use codex_app_server_protocol::ThreadBranchesReadParams;
use codex_app_server_protocol::ThreadBranchesReadResponse;
use codex_app_server_protocol::ThreadTurnsListResponse;
use codex_protocol::ThreadId;
use codex_protocol::models::local_image_label_text;
use crossterm::event::KeyCode;
use crossterm::event::KeyEventKind;
use crossterm::event::MouseEventKind;
use uuid::Uuid;

use super::App;
use super::AppServerSession;
use super::TypedRequestError;
use super::tui;
use super::turn_submissions::ui_requests::UiRequestHandle;
use super::turn_submissions::ui_requests::UiRequestKind;
use super::turn_submissions::ui_requests::UiRequestScope;
use crate::app_backtrack::SIDE_EDIT_PREVIOUS_UNAVAILABLE_MESSAGE;
use crate::app_event::AppEvent;
use crate::app_server_session::typed_requests::SessionRpc;
use crate::bottom_pane::LocalImageAttachment;
use crate::bottom_pane::RewindInput;
use crate::bottom_pane::RewindStatus;
use crate::chatwidget::UserMessage;
use crate::history_cell::HistoryCell;
use crate::history_cell::UserHistoryCell;
use crate::key_hint::KeyBindingListExt;
use crate::prompt_order::PromptAnchor;
use crate::transcript_view::TranscriptView;
use crate::tui::TuiEvent;

#[path = "rewind_checkout.rs"]
mod checkout;

pub(crate) use checkout::CheckoutFinished;

const NO_EARLIER_PROMPT: &str = "No earlier prompt to rewind to.";
const PAGE_TURNS: u32 = 8;

pub(super) struct Rewind {
    thread_id: ThreadId,
    epoch: u64,
    frames: tui::FrameRequester,
    phase: Phase,
    read: Option<Read>,
    metadata: Metadata,
    preview: Option<Preview>,
    /// Remember the user's choice within each sibling subtree for this browser visit.
    routes: HashMap<PromptAnchor, String>,
}

enum Metadata {
    Pending,
    Legacy,
    Branches(Box<ThreadBranchesReadResponse>),
}

impl Metadata {
    fn branches(&self) -> Option<&ThreadBranchesReadResponse> {
        match self {
            Self::Branches(metadata) => Some(metadata),
            Self::Pending | Self::Legacy => None,
        }
    }
}

enum Phase {
    Browsing(Option<Arc<dyn HistoryCell>>),
    CheckingOut(Box<checkout::Checkout>),
    Unconfirmed,
    /// The preview and live runtime now refer to the same branch. Keep the viewport until the
    /// next live interaction instead of loading everything between this prompt and the live tail.
    Settled,
}

struct Read {
    id: Uuid,
    handle: UiRequestHandle,
    destination: Destination,
}

enum Destination {
    Live(Option<String>),
    Latest,
    Sibling {
        leaf_id: String,
        anchor: PromptAnchor,
    },
    More {
        direction: SortDirection,
        demand: PageDemand,
    },
}

#[derive(Clone, Copy)]
enum PageDemand {
    Viewport,
    Prompt,
}

struct BranchWindow {
    metadata: ThreadBranchesReadResponse,
    page: ThreadBranchesPageResponse,
    order: SortDirection,
}

pub(super) struct Preview {
    pub(super) view: TranscriptView,
    cells: Vec<Arc<dyn HistoryCell>>,
    picker: Vec<Arc<dyn HistoryCell>>,
    live: bool,
    older: Option<String>,
    newer: Option<String>,
}

enum ReadResult {
    Legacy(Vec<codex_app_server_protocol::Turn>),
    Refresh(ThreadBranchesReadResponse),
    Window(Box<BranchWindow>),
    More(ThreadBranchesPageResponse),
}

impl Drop for Rewind {
    fn drop(&mut self) {
        self.cancel_read();
    }
}

impl Rewind {
    fn cancel_read(&mut self) {
        if let Some(read) = self.read.take() {
            read.handle.cancel();
        }
    }

    fn selection_pending(&self) -> bool {
        self.read.as_ref().is_some_and(|read| {
            !matches!(
                read.destination,
                Destination::More {
                    demand: PageDemand::Viewport,
                    ..
                }
            )
        })
    }

    fn choices(&self) -> &[Arc<dyn HistoryCell>] {
        self.preview.as_ref().map_or(&[], |preview| &preview.picker)
    }

    fn index(&self, cells: &[Arc<dyn HistoryCell>]) -> Option<usize> {
        let Phase::Browsing(Some(prompt)) = &self.phase else {
            return None;
        };
        cells.iter().position(|cell| Arc::ptr_eq(cell, prompt))
    }

    fn viewport<'a>(
        &'a mut self,
        view: &'a mut TranscriptView,
    ) -> (&'a mut TranscriptView, &'a [Arc<dyn HistoryCell>]) {
        let Some(preview) = &mut self.preview else {
            return (view, &[]);
        };
        let cells = if matches!(self.phase, Phase::Settled) {
            &preview.cells
        } else {
            &preview.picker
        };
        (&mut preview.view, cells)
    }
}

impl App {
    pub(super) fn begin_rewind(&mut self, tui: &mut tui::Tui, server: &mut AppServerSession) {
        if self
            .rewind
            .as_ref()
            .is_some_and(|rewind| !matches!(rewind.phase, Phase::Settled))
        {
            return;
        }
        if self.rewind.is_none() {
            let thread_id = match self.rewindable_thread(tui) {
                Ok(thread_id) => thread_id,
                Err(refusal) => {
                    self.chat_widget.add_info_message(refusal.into(), None);
                    return;
                }
            };
            self.rewind = Some(Rewind {
                thread_id,
                epoch: self.server_operations.epoch(),
                frames: tui.frame_requester(),
                phase: Phase::Browsing(None),
                read: None,
                metadata: Metadata::Pending,
                preview: None,
                routes: HashMap::new(),
            });
        }
        if self.chat_widget.raw_output_mode() {
            self.chat_widget.set_raw_output_mode(false);
        }
        self.transcript_view
            .set_prompt_selection(&self.transcript_cells, true);
        self.chat_widget.show_rewind();
        if let Some(rewind) = &mut self.rewind
            && matches!(rewind.phase, Phase::Settled)
        {
            if let Some(preview) = &mut rewind.preview {
                preview.view.set_prompt_selection(&preview.picker, true);
            }
            let leaf_id = rewind
                .metadata
                .branches()
                .map(|metadata| metadata.leaf_id.clone());
            rewind.phase = Phase::Browsing(None);
            self.sync_rewind();
            self.request_rewind(server, Destination::Live(leaf_id));
            tui.frame_requester().schedule_frame();
            return;
        }
        self.request_rewind(server, Destination::Live(None));
        tui.frame_requester().schedule_frame();
    }

    pub(super) fn handle_rewind_input(
        &mut self,
        tui: &mut tui::Tui,
        server: &mut AppServerSession,
        input: RewindInput,
    ) {
        self.sync_rewind();
        let Some(rewind) = self.rewind.as_ref() else {
            return;
        };
        if !self.chat_widget.rewind_has_focus() {
            return;
        }
        if !matches!(rewind.phase, Phase::Browsing(_)) {
            if matches!(rewind.phase, Phase::Unconfirmed) {
                match input {
                    RewindInput::Keep => self.request_agents_overview(server),
                    RewindInput::Dismiss => self
                        .app_event_tx
                        .send(AppEvent::Exit(crate::app_event::ExitMode::ShutdownFirst)),
                    _ => {}
                }
            }
            return;
        }
        match input {
            RewindInput::Older => self.step_rewind(server, SortDirection::Desc),
            RewindInput::Newer => self.step_rewind(server, SortDirection::Asc),
            RewindInput::Left => self.sibling_rewind(server, -1),
            RewindInput::Right => self.sibling_rewind(server, 1),
            RewindInput::LastChat if matches!(rewind.metadata, Metadata::Legacy) => {
                if let Some(index) = last_prompt(rewind.choices()) {
                    self.select_rewind_prompt(index);
                }
            }
            RewindInput::LastChat => self.request_rewind(server, Destination::Latest),
            RewindInput::Dismiss => self.close_rewind(),
            RewindInput::Edit => self.confirm_rewind(server),
            RewindInput::Keep => {
                if rewind.preview.as_ref().is_some_and(|preview| !preview.live) {
                    if let Some(rewind) = &mut self.rewind {
                        rewind.cancel_read();
                    }
                    self.checkout_rewind(server, checkout::Intent::Keep);
                } else {
                    self.close_rewind();
                }
            }
        }
        self.request_owned_history(tui, server);
        tui.frame_requester().schedule_frame();
    }

    /// Keys over the browser must not reach global shortcuts or the draft. A modal stacked above
    /// it still owns its input. Only scrolling is routed to the independent reading viewport.
    pub(super) fn handle_rewind_event(
        &mut self,
        tui: &mut tui::Tui,
        server: &mut AppServerSession,
        event: &TuiEvent,
    ) -> bool {
        if !tui.is_owned_screen() || self.overlay.is_some() {
            return false;
        }
        self.sync_rewind();
        let Some(rewind) = self.rewind.as_mut() else {
            return false;
        };
        if matches!(rewind.phase, Phase::Settled) {
            if let TuiEvent::Mouse(mouse) = event
                && matches!(
                    mouse.kind,
                    MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
                )
            {
                self.close_rewind();
            }
            if let TuiEvent::Key(key) = event
                && (self.keymap.app.toggle_dialogue.is_pressed(*key)
                    || self.keymap.app.toggle_raw_output.is_pressed(*key)
                    || self.transcript_view.owns_interaction_key(*key))
            {
                self.close_rewind();
            }
            return false;
        }
        if !self.chat_widget.rewind_has_focus() {
            return false;
        }
        match event {
            TuiEvent::Key(key) => {
                if matches!(key.code, KeyCode::PageUp | KeyCode::PageDown)
                    && key.modifiers.is_empty()
                    && key.kind != KeyEventKind::Release
                {
                    self.scroll_rewind(tui, server, event);
                } else {
                    self.chat_widget.route_rewind_key(*key);
                    if key.kind == KeyEventKind::Press
                        && key.modifiers.is_empty()
                        && matches!(key.code, KeyCode::Enter | KeyCode::Esc)
                    {
                        self.chat_widget.suppress_current_view_key_until_release(
                            crate::key_hint::KeyBinding::from_event(*key),
                            std::time::Instant::now(),
                            crate::activation_key_guard::ActivationKeySuppression::ReportedRepeats,
                        );
                    }
                }
                true
            }
            TuiEvent::Mouse(_) => {
                self.scroll_rewind(tui, server, event);
                true
            }
            TuiEvent::Paste(_) => true,
            _ => false,
        }
    }

    pub(super) fn sync_rewind(&mut self) {
        let unavailable = self.rewind.as_ref().is_some_and(|rewind| {
            matches!(rewind.phase, Phase::Unconfirmed) && self.thread_unavailable(rewind.thread_id)
        });
        let Some(rewind) = self.rewind.as_mut() else {
            return;
        };
        if self.server_operations.epoch() != rewind.epoch {
            self.close_rewind();
            return;
        }
        let same_thread = self.chat_widget.thread_id() == Some(rewind.thread_id);
        if matches!(rewind.phase, Phase::CheckingOut(_)) {
            if !same_thread {
                self.chat_widget.dismiss_rewind();
            }
            return;
        }
        if same_thread && matches!(rewind.phase, Phase::Unconfirmed) {
            if !unavailable {
                self.close_rewind();
            } else if !self.chat_widget.has_active_view() {
                self.chat_widget.show_rewind();
                self.chat_widget.set_rewind_status(RewindStatus::Notice(
                    "Reopen this chat before sending · esc agents".into(),
                ));
            }
            return;
        }
        if !same_thread
            || (!matches!(rewind.phase, Phase::Settled) && !self.chat_widget.shows_rewind())
        {
            self.close_rewind();
            return;
        }
        match &rewind.phase {
            Phase::Browsing(Some(_)) => {
                let index = rewind.index(rewind.choices());
                let (view, _) = rewind.viewport(&mut self.transcript_view);
                view.set_highlight(index);
                if index.is_none() {
                    self.close_rewind();
                }
            }
            Phase::Browsing(None) => {
                if let Some(index) = last_prompt(rewind.choices()) {
                    self.select_rewind_prompt(index);
                } else if matches!(rewind.metadata, Metadata::Legacy) {
                    // A provisional branch may have no local prompts but End can still
                    // return to the last branch that admitted a real user message.
                    self.close_rewind();
                    self.chat_widget
                        .add_info_message(NO_EARLIER_PROMPT.into(), None);
                }
            }
            Phase::Settled if self.chat_widget.is_task_running() => self.close_rewind(),
            _ => {}
        }
    }

    pub(super) fn is_rewind_preview_visible(&self) -> bool {
        self.rewind
            .as_ref()
            .is_some_and(|rewind| self.chat_widget.thread_id() == Some(rewind.thread_id))
    }

    fn rewind_preview(&mut self) -> Option<&mut Preview> {
        let rewind = self.rewind.as_mut()?;
        if self.chat_widget.thread_id() != Some(rewind.thread_id) {
            return None;
        }
        rewind.preview.as_mut()
    }

    fn rewindable_thread(&self, tui: &tui::Tui) -> Result<ThreadId, &'static str> {
        if !tui.is_owned_screen() {
            return Err("Rewind needs the fullscreen transcript.");
        }
        if self.chat_widget.side_conversation_active() {
            return Err(SIDE_EDIT_PREVIOUS_UNAVAILABLE_MESSAGE);
        }
        if self.chat_widget.is_external_writer_view() || self.chat_widget.is_parent_owned_thread() {
            return Err("This conversation can't be rewound from here.");
        }
        if self.chat_widget.is_task_running() {
            return Err("Rewind waits for the running turn to finish.");
        }
        self.chat_widget.thread_id().ok_or(NO_EARLIER_PROMPT)
    }

    fn select_rewind_prompt(&mut self, index: usize) {
        if let Some(rewind) = &mut self.rewind {
            let (view, cells) = rewind.viewport(&mut self.transcript_view);
            view.set_highlight(Some(index));
            view.center_prompt(cells, index);
            let prompt = Arc::clone(&cells[index]);
            rewind.phase = Phase::Browsing(Some(prompt));
        }
    }

    fn step_rewind(&mut self, server: &AppServerSession, direction: SortDirection) {
        let Some(rewind) = self.rewind.as_ref() else {
            return;
        };
        if rewind.read.as_ref().is_some_and(|read| {
            matches!(
                read.destination,
                Destination::Latest | Destination::Sibling { .. }
            )
        }) {
            return;
        }
        let cells = rewind.choices();
        let Some(index) = rewind.index(cells) else {
            return;
        };
        let target = match direction {
            SortDirection::Desc => cells[..index].iter().rposition(is_prompt),
            SortDirection::Asc => cells[index + 1..]
                .iter()
                .position(is_prompt)
                .map(|offset| index + 1 + offset),
        };
        if let Some(index) = target {
            self.select_rewind_prompt(index);
        } else {
            self.request_rewind_page(server, direction, PageDemand::Prompt);
        }
    }

    fn sibling_rewind(&mut self, server: &AppServerSession, count: isize) {
        let Some(rewind) = self.rewind.as_ref() else {
            return;
        };
        let Some(metadata) = rewind.metadata.branches() else {
            return;
        };
        // A rapid second arrow composes against the pending sibling, not the old painted row.
        let pending = rewind
            .read
            .as_ref()
            .and_then(|read| match &read.destination {
                Destination::Sibling { anchor, .. } => Some(anchor),
                _ => None,
            });
        let cells = rewind.choices();
        let Some(anchor) = pending.or_else(|| {
            rewind
                .index(cells)
                .and_then(|index| anchor_of(&cells[index]))
        }) else {
            return;
        };
        let Some((split, index)) = metadata.splits.iter().find_map(|split| {
            split
                .position(&anchor.turn_id, &anchor.item_id)
                .map(|index| (split, index))
        }) else {
            return;
        };
        let Some(alternative) = split.relative(index, count) else {
            return;
        };
        let anchor = PromptAnchor {
            turn_id: alternative.turn_id.clone(),
            item_id: alternative.item_id.clone(),
        };
        let leaf_id = rewind
            .routes
            .get(&anchor)
            .unwrap_or(&alternative.leaf_id)
            .clone();
        self.request_rewind(server, Destination::Sibling { leaf_id, anchor });
    }

    fn confirm_rewind(&mut self, server: &AppServerSession) {
        let Some(rewind) = &self.rewind else {
            return;
        };
        if rewind.selection_pending() {
            return;
        }
        let cells = rewind.choices();
        let Some(selected_cell) = rewind.index(cells).map(|index| &cells[index]) else {
            return;
        };
        let Some(cell) = as_prompt(selected_cell) else {
            return;
        };
        if matches!(rewind.metadata, Metadata::Legacy) {
            if self.rewind_commit_refusal(rewind.thread_id).is_some() {
                return;
            }
            let event = AppEvent::RevertSessionForPromptEdit {
                thread_id: rewind.thread_id,
                selected_cell: Arc::clone(selected_cell),
                prompt: user_message(cell),
            };
            self.close_rewind();
            self.app_event_tx.send(event);
            return;
        }
        let Some(anchor) = cell.prompt_anchor() else {
            self.chat_widget.set_rewind_status(RewindStatus::Notice(
                "This prompt cannot be edited here.".into(),
            ));
            return;
        };
        self.checkout_rewind(
            server,
            checkout::Intent::Edit {
                anchor: anchor.clone(),
                prompt: user_message(cell),
            },
        );
    }

    pub(super) fn close_rewind(&mut self) {
        if self.rewind.take().is_some() {
            self.chat_widget.dismiss_rewind();
            self.transcript_view.set_highlight(None);
        }
    }

    pub(super) fn follow_rewind_checkout(&mut self) {
        if self
            .rewind
            .as_ref()
            .is_some_and(|rewind| matches!(rewind.phase, Phase::Settled))
        {
            self.close_rewind();
        }
    }

    fn scroll_rewind(
        &mut self,
        tui: &mut tui::Tui,
        server: &mut AppServerSession,
        event: &TuiEvent,
    ) {
        let direction = match event {
            TuiEvent::Key(key) if key.code == KeyCode::PageUp => SortDirection::Desc,
            TuiEvent::Key(_) => SortDirection::Asc,
            TuiEvent::Mouse(mouse) if mouse.kind == MouseEventKind::ScrollUp => SortDirection::Desc,
            TuiEvent::Mouse(mouse) if mouse.kind == MouseEventKind::ScrollDown => {
                SortDirection::Asc
            }
            _ => return,
        };
        let Some(rewind) = self.rewind.as_mut() else {
            return;
        };
        let (view, cells) = rewind.viewport(&mut self.transcript_view);
        view.promote_presented_frame();
        match event {
            TuiEvent::Key(key) => {
                view.handle_key(*key, cells);
            }
            TuiEvent::Mouse(mouse) => {
                view.handle_mouse(*mouse, cells);
            }
            _ => {}
        }
        let at_edge = match direction {
            SortDirection::Desc => view.needs_history(cells),
            SortDirection::Asc => view.is_following(),
        };
        if at_edge {
            self.request_rewind_page(server, direction, PageDemand::Viewport);
        }
        self.request_owned_history(tui, server);
        tui.frame_requester().schedule_frame();
    }

    fn request_rewind_page(
        &mut self,
        server: &AppServerSession,
        direction: SortDirection,
        demand: PageDemand,
    ) {
        let Some(rewind) = &mut self.rewind else {
            return;
        };
        if rewind.selection_pending() {
            return;
        }
        if let Some(Destination::More {
            direction: pending,
            demand: current,
        }) = rewind.read.as_mut().map(|read| &mut read.destination)
            && *pending == direction
        {
            *current = demand;
            return;
        }
        if rewind
            .preview
            .as_ref()
            .is_some_and(|preview| match direction {
                SortDirection::Asc => preview.newer.is_some(),
                SortDirection::Desc => preview.older.is_some(),
            })
        {
            self.request_rewind(server, Destination::More { direction, demand });
        }
    }

    fn request_rewind(&mut self, server: &AppServerSession, destination: Destination) {
        let Some(rewind) = self.rewind.as_mut() else {
            return;
        };
        rewind.cancel_read();
        let id = Uuid::new_v4();
        let thread = rewind.thread_id;
        let scope = UiRequestScope::DisplayedThread(thread);
        let thread_id = thread.to_string();
        let (leaf_id, anchor_turn_id) = match &destination {
            Destination::Sibling { leaf_id, anchor } => {
                (Some(leaf_id.clone()), Some(anchor.turn_id.clone()))
            }
            Destination::Live(leaf_id) => (leaf_id.clone(), None),
            Destination::Latest | Destination::More { .. } => (None, None),
        };
        let more = match destination {
            Destination::More { direction, .. } => rewind
                .preview
                .as_ref()
                .zip(rewind.metadata.branches())
                .and_then(|(preview, metadata)| {
                    let cursor = match direction {
                        SortDirection::Asc => preview.newer.clone(),
                        SortDirection::Desc => preview.older.clone(),
                    }?;
                    Some((metadata.leaf_id.clone(), cursor, direction))
                }),
            _ => None,
        };
        let refresh = matches!(destination, Destination::Live(Some(_)));
        let latest = matches!(destination, Destination::Latest);
        let permit_legacy = matches!(destination, Destination::Live(None));
        let read_id = RequestId::String(format!("rewind-read-{id}"));
        let resolve_id = RequestId::String(format!("rewind-resolve-{id}"));
        let page_id = RequestId::String(format!("rewind-page-{id}"));
        let handle = self.request_server(
            server,
            scope,
            UiRequestKind::ReadOnly,
            "read chat branch",
            move |handle| async move {
                if let Some((leaf_id, cursor, direction)) = more {
                    return handle
                        .thread_branches_page(
                            page_id,
                            ThreadBranchesPageParams {
                                thread_id,
                                leaf_id,
                                anchor_turn_id: None,
                                cursor: Some(cursor),
                                sort_direction: Some(direction),
                                limit: Some(PAGE_TURNS),
                            },
                        )
                        .await
                        .map(ReadResult::More);
                }
                if let (Some(anchor_turn_id), Some(leaf_id)) = (anchor_turn_id, leaf_id.as_ref()) {
                    let order = SortDirection::Asc;
                    let (metadata, page) = tokio::try_join!(
                        handle.thread_branches_read(
                            read_id,
                            ThreadBranchesReadParams {
                                thread_id: thread_id.clone(),
                                leaf_id: Some(leaf_id.clone()),
                            }
                        ),
                        handle.thread_branches_page(
                            page_id,
                            ThreadBranchesPageParams {
                                thread_id,
                                leaf_id: leaf_id.clone(),
                                anchor_turn_id: Some(anchor_turn_id),
                                cursor: None,
                                sort_direction: Some(order),
                                limit: Some(PAGE_TURNS),
                            }
                        ),
                    )?;
                    return Ok(ReadResult::Window(Box::new(BranchWindow {
                        metadata,
                        page,
                        order,
                    })));
                }
                let result = handle
                    .thread_branches_read(
                        read_id,
                        ThreadBranchesReadParams {
                            thread_id: thread_id.clone(),
                            leaf_id,
                        },
                    )
                    .await;
                let mut metadata = match result {
                    Err(TypedRequestError::Server { source, .. })
                        if permit_legacy && source.code == -32601 =>
                    {
                        let response: codex_app_server_protocol::ThreadReadResponse = handle
                            .request_typed(codex_app_server_protocol::ClientRequest::ThreadRead {
                                request_id: resolve_id,
                                params: codex_app_server_protocol::ThreadReadParams {
                                    thread_id,
                                    include_turns: true,
                                },
                            })
                            .await?;
                        return Ok(ReadResult::Legacy(response.thread.turns));
                    }
                    other => other?,
                };
                if refresh {
                    return Ok(ReadResult::Refresh(metadata));
                }
                if latest && metadata.leaf_id != metadata.latest_leaf_id {
                    metadata = handle
                        .thread_branches_read(
                            resolve_id,
                            ThreadBranchesReadParams {
                                thread_id: thread_id.clone(),
                                leaf_id: Some(metadata.latest_leaf_id),
                            },
                        )
                        .await?;
                }
                let order = SortDirection::Desc;
                let page = handle
                    .thread_branches_page(
                        page_id,
                        ThreadBranchesPageParams {
                            thread_id,
                            leaf_id: metadata.leaf_id.clone(),
                            anchor_turn_id: None,
                            cursor: None,
                            sort_direction: Some(order),
                            limit: Some(PAGE_TURNS),
                        },
                    )
                    .await?;
                Ok(ReadResult::Window(Box::new(BranchWindow {
                    metadata,
                    page,
                    order,
                })))
            },
            move |app, server, result| {
                let result = result.map_err(ToString::to_string);
                app.finish_rewind_read(server, id, result);
                Ok(())
            },
        );
        if let Some(rewind) = &mut self.rewind {
            rewind.read = Some(Read {
                id,
                handle,
                destination,
            });
            if !matches!(rewind.phase, Phase::Settled) && rewind.selection_pending() {
                self.chat_widget.set_rewind_status(RewindStatus::Loading);
            }
        }
    }

    fn finish_rewind_read(
        &mut self,
        server: &AppServerSession,
        id: Uuid,
        result: Result<ReadResult, String>,
    ) {
        self.sync_rewind();
        let Some(rewind) = self.rewind.as_mut() else {
            return;
        };
        if rewind.read.as_ref().is_none_or(|read| read.id != id) {
            return;
        }
        let Some(read) = rewind.read.take() else {
            return;
        };
        if !matches!(rewind.phase, Phase::Settled) {
            self.chat_widget.set_rewind_status(RewindStatus::Browse);
        }
        let result = result.and_then(|read| match &read {
            ReadResult::Window(window) if window.page.editable_prompts.is_none() => {
                Err("Update the app server to browse verified rewind points.".to_owned())
            }
            ReadResult::More(page) if page.editable_prompts.is_none() => {
                Err("Update the app server to browse verified rewind points.".to_owned())
            }
            _ => Ok(read),
        });
        let advance = result.is_ok();
        match result {
            Ok(ReadResult::Legacy(turns)) => {
                // Legacy revert addresses a resident cell. Never guess an opener from a
                // clipped viewport or by its text: intersect complete turns with resident IDs.
                let ids = turns
                    .iter()
                    .filter(|turn| turn.status != codex_app_server_protocol::TurnStatus::InProgress)
                    .filter_map(|turn| {
                        turn.item_payloads().find_map(|item| match item {
                            codex_app_server_protocol::ThreadItemPayload::UserMessage {
                                id,
                                ..
                            } => Some((turn.id.clone(), id.clone())),
                            _ => None,
                        })
                    })
                    .collect();
                let picker = picker_cells(
                    &self.transcript_cells,
                    &ids,
                    self.app_server_target.uses_remote_workspace(),
                );
                rewind.metadata = Metadata::Legacy;
                rewind.preview = Some(Preview {
                    view: self.transcript_view.branch_preview(),
                    cells: Vec::new(),
                    picker,
                    live: true,
                    older: None,
                    newer: None,
                });
            }
            Ok(ReadResult::Refresh(metadata)) => {
                if let Some(preview) = &mut rewind.preview {
                    preview.view.set_prompt_variants(&metadata.splits);
                } else {
                    self.transcript_view.set_prompt_variants(&metadata.splits);
                }
                self.remember_rewind_route(metadata);
            }
            Ok(ReadResult::Window(window)) => {
                self.install_rewind_window(server, *window, &read.destination);
            }
            Ok(ReadResult::More(page)) => {
                if let Destination::More { direction, demand } = read.destination {
                    self.extend_rewind_window(page, direction);
                    if matches!(demand, PageDemand::Prompt) {
                        self.step_rewind(server, direction);
                    }
                }
            }
            Err(error) => {
                tracing::warn!(%error, "reading chat branch failed");
                self.chat_widget
                    .set_rewind_status(RewindStatus::Notice(format!(
                        "Cannot read chat history: {error}"
                    )));
            }
        }
        self.sync_rewind();
        if advance
            && self.rewind.as_ref().is_some_and(|rewind| {
                rewind.read.is_none() && matches!(rewind.phase, Phase::Browsing(None))
            })
        {
            self.request_rewind_page(server, SortDirection::Desc, PageDemand::Viewport);
        }
        self.chat_widget.request_redraw();
    }

    fn install_rewind_window(
        &mut self,
        server: &AppServerSession,
        window: BranchWindow,
        destination: &Destination,
    ) {
        let Some(editable) = window.page.editable_prompts else {
            return;
        };
        let answers = final_responses(&window.page.page);
        let (cells, older, newer) = self.project_rewind_page(window.page.page, window.order);
        let picker = picker_cells(
            &cells,
            &editable,
            self.app_server_target.uses_remote_workspace(),
        );
        let index = match destination {
            Destination::Sibling { anchor, .. } => picker
                .iter()
                .position(|cell| anchor_of(cell) == Some(anchor)),
            _ => last_prompt(&picker),
        };
        if index.is_none() && matches!(destination, Destination::Sibling { .. }) {
            self.chat_widget.set_rewind_status(RewindStatus::Notice(
                "The selected version is not on this page.".into(),
            ));
            return;
        }
        let mut view = self.transcript_view.branch_preview();
        view.set_keymap_bindings(&self.keymap);
        view.mouse_scroll_speed = self.local_settings.tui.mouse_scroll_speed.unwrap_or(1.0);
        view.set_prompt_variants(&window.metadata.splits);
        for answer in answers {
            view.record_final_response(answer);
        }
        view.set_prompt_selection(&picker, true);
        view.set_highlight(index);
        if let Some(index) = index {
            view.center_prompt(&picker, index);
        }
        if let Some(rewind) = &mut self.rewind {
            if rewind.frames.prepares_in_background() {
                view.enable_background_preparation(rewind.frames.clone());
            }
            rewind.phase = Phase::Browsing(index.map(|index| Arc::clone(&picker[index])));
            rewind.preview = Some(Preview {
                view,
                cells,
                picker,
                live: matches!(destination, Destination::Live(None)),
                older,
                newer,
            });
        }
        self.remember_rewind_route(window.metadata);
        // Sibling pages start at the selected prompt. Fill the space above it
        // from the same branch without delaying its first paint.
        if matches!(destination, Destination::Sibling { .. }) {
            self.request_rewind_page(server, SortDirection::Desc, PageDemand::Viewport);
        }
    }

    fn remember_rewind_route(&mut self, metadata: ThreadBranchesReadResponse) {
        if let Some(rewind) = &mut self.rewind {
            for split in &metadata.splits {
                rewind.routes.insert(
                    PromptAnchor {
                        turn_id: split.turn_id.clone(),
                        item_id: split.item_id.clone(),
                    },
                    metadata.leaf_id.clone(),
                );
            }
            rewind.metadata = Metadata::Branches(Box::new(metadata));
        }
    }

    fn extend_rewind_window(&mut self, page: ThreadBranchesPageResponse, direction: SortDirection) {
        let Some(editable) = page.editable_prompts else {
            return;
        };
        let answers = final_responses(&page.page);
        let (cells, older, newer) = self.project_rewind_page(page.page, direction);
        let picker = picker_cells(
            &cells,
            &editable,
            self.app_server_target.uses_remote_workspace(),
        );
        let Some(preview) = self.rewind_preview() else {
            return;
        };
        for answer in answers {
            preview.view.record_final_response(answer);
        }
        match direction {
            SortDirection::Desc => {
                let count = picker.len();
                preview.picker.splice(..0, picker);
                preview.cells.splice(..0, cells);
                preview.older = older.filter(|cursor| preview.older.as_ref() != Some(cursor));
                preview.view.history_loaded(&preview.picker, 0..count);
            }
            SortDirection::Asc => {
                // Stop following at the old boundary so a down-scroll can enter the new page.
                if preview.view.is_following()
                    && let Some(index) = preview.picker.len().checked_sub(1)
                {
                    preview.view.jump_to_entry(&preview.picker, index);
                }
                preview.cells.extend(cells);
                preview.newer = newer.filter(|cursor| preview.newer.as_ref() != Some(cursor));
                preview.picker.extend(picker);
                preview.view.sync_history_tail(&preview.picker);
            }
        }
    }

    fn project_rewind_page(
        &self,
        page: ThreadTurnsListResponse,
        direction: SortDirection,
    ) -> (Vec<Arc<dyn HistoryCell>>, Option<String>, Option<String>) {
        let ThreadTurnsListResponse {
            mut data,
            next_cursor,
            backwards_cursor,
            items_revision: _,
        } = page;
        let (older, newer) = if direction == SortDirection::Desc {
            data.reverse();
            (next_cursor, backwards_cursor)
        } else {
            (backwards_cursor, next_cursor)
        };
        let Some(thread_id) = self.rewind.as_ref().map(|rewind| rewind.thread_id) else {
            return (Vec::new(), older, newer);
        };
        let cells = crate::thread_transcript::branch_turns_to_transcript_cells(
            thread_id,
            self.chat_widget.config_ref().cwd.as_path(),
            data.into_iter().map(|entry| entry.turn).collect(),
            if self.config.show_raw_agent_reasoning {
                crate::thread_transcript::RawReasoningVisibility::Visible
            } else {
                crate::thread_transcript::RawReasoningVisibility::Hidden
            },
            None, // Preview never instantiates inline visualization side effects.
            &|thread| self.chat_widget.collab_agent_metadata(thread),
            if self.app_server_target.uses_remote_workspace() {
                crate::history_cell::ImagePathOrigin::Remote
            } else {
                crate::history_cell::ImagePathOrigin::Local
            },
        );
        (cells, older, newer)
    }
}

pub(super) fn viewport<'a>(
    rewind: Option<&'a mut Rewind>,
    thread_id: Option<ThreadId>,
    view: &'a mut TranscriptView,
    cells: &'a [Arc<dyn HistoryCell>],
) -> (&'a mut TranscriptView, &'a [Arc<dyn HistoryCell>]) {
    let rewind = rewind.filter(|rewind| thread_id == Some(rewind.thread_id));
    let selecting = rewind
        .as_ref()
        .is_some_and(|rewind| !matches!(rewind.phase, Phase::Settled));
    let (view, cells) = match rewind {
        Some(rewind) => rewind.viewport(view),
        None => (view, cells),
    };
    view.set_prompt_selection(cells, selecting);
    (view, cells)
}

fn picker_cells(
    cells: &[Arc<dyn HistoryCell>],
    editable: &std::collections::BTreeMap<String, String>,
    remote: bool,
) -> Vec<Arc<dyn HistoryCell>> {
    cells
        .iter()
        .filter(|cell| {
            as_prompt(cell).is_none_or(|prompt| {
                prompt
                    .prompt_anchor()
                    .is_some_and(|anchor| editable.get(&anchor.turn_id) == Some(&anchor.item_id))
                    && !(remote
                        && (!prompt.local_image_paths.is_empty()
                            || prompt.message.trim_start().starts_with(['/', '!'])))
            })
        })
        .cloned()
        .collect()
}

fn final_responses(page: &ThreadTurnsListResponse) -> Vec<String> {
    page.data
        .iter()
        .filter_map(|entry| crate::transcript_view::dialogue::final_response(&entry.turn))
        .map(str::to_owned)
        .collect()
}

fn as_prompt(cell: &Arc<dyn HistoryCell>) -> Option<&UserHistoryCell> {
    cell.as_any().downcast_ref()
}

fn is_prompt(cell: &Arc<dyn HistoryCell>) -> bool {
    as_prompt(cell).is_some()
}

fn anchor_of(cell: &Arc<dyn HistoryCell>) -> Option<&PromptAnchor> {
    as_prompt(cell)?.prompt_anchor()
}

fn last_prompt(cells: &[Arc<dyn HistoryCell>]) -> Option<usize> {
    cells.iter().rposition(is_prompt)
}

fn user_message(cell: &UserHistoryCell) -> UserMessage {
    UserMessage {
        text: cell.message.clone(),
        local_images: cell
            .local_image_paths
            .iter()
            .enumerate()
            .map(|(index, path)| LocalImageAttachment {
                placeholder: local_image_label_text(index + 1),
                path: path.clone(),
            })
            .collect(),
        remote_image_urls: cell.remote_image_urls.clone(),
        text_elements: cell.text_elements.clone(),
        mention_bindings: Vec::new(),
    }
}

#[cfg(test)]
#[path = "rewind_tests.rs"]
mod tests;
