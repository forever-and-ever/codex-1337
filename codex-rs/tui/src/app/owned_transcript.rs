//! Compose the owned transcript above the composer and route their selection gestures.
//! A docked side conversation paints the captured neighbor before the centered dialog.
//! Painting records the screen regions used by selection and pointer input.
//! Input follows completed frame geometry while worker preparation advances independently.
//! TELOS(fullscreen-only): live Work and screen-top hints keep their owned surfaces.
//! Slash suggestions overlay already-painted rows so opening or closing them leaves transcript
//! geometry unchanged. Turn tips remain outside transcript history; their painted rows are selectable.
//! Plain Enter returns an empty composer to latest after transcript interactions and prompt editing.

use super::sidebar::PaneFocus;
use super::turn_tips::TipSurface;
use super::*;
use crate::bottom_pane::CommandPopupPlacement;
use crate::bottom_pane::ComposerRenderOptions;
use crate::custom_terminal::Frame;
use crate::empty_state_animation::ComposerState;
use crate::history_cell::HistoryRenderMode;
use crate::keymap::KeymapContext;
use crate::keymap::bindings_for_action;
use crate::keymap::configured_binding_for_action;
use crate::keymap::keymap_action_ids;
use crate::motion::MotionMode;
use crate::pager_overlay::TranscriptHistoryState;
use crate::sidebar_tab_strip::TabState;
use crate::terminal_hyperlinks::HyperlinkLine;
use crate::transcript_view::ViewAction;
use crate::turn_tip::TurnTip;
use crossterm::event::MouseButton;
use crossterm::event::MouseEventKind;
use ratatui::widgets::Widget;

#[path = "pin_corral.rs"]
mod pin_corral;

/// Remember the last conversation bounds and neighboring content for input-triggered redraws.
#[derive(Default)]
pub(super) struct ConversationFrame {
    inset: Option<Rect>,
    pins: pin_corral::PinCorral,
    painted_pins: Option<(ThreadId, Option<Rect>)>,
    painted_question: Option<(ThreadId, Rect)>,
    painted_prompt: Rect,
    pub(super) sidebar: Option<sidebar::SidebarLayout>,
    pub(super) chat_strip: Option<Rect>,
    pub(super) sidebar_input: Option<sidebar::SidebarInputState>,
    pub(super) close_buttons: [Rect; 2],
    pub(super) visit_bar: Option<visit_history_bar::VisitHistoryBar>,
    pub(super) visit_press: Option<visit_history_bar::VisitPress>,
    /// A dialog can obscure neighboring content in the terminal's completed buffer.
    behind_dialog: Option<ratatui::buffer::Buffer>,
}

impl ConversationFrame {
    pub(super) fn has_caller_inset(&self) -> bool {
        self.inset.is_some() && self.sidebar.is_none() && self.chat_strip.is_none()
    }

    pub(super) fn side_pane(&self) -> Option<&side_pane::SidePaneLayout> {
        match &self.sidebar {
            Some(sidebar::SidebarLayout::Chat(panes)) => Some(panes),
            _ => None,
        }
    }

    pub(super) fn chooser_covers_transcript(&self) -> bool {
        matches!(self.sidebar, Some(sidebar::SidebarLayout::Chooser { main, .. }) if main.is_empty())
    }

    pub(super) fn chooser_area(&self) -> Option<Rect> {
        match self.sidebar {
            Some(sidebar::SidebarLayout::Chooser { sidebar, .. }) => Some(sidebar),
            _ => None,
        }
    }

    pub(super) fn sidebar_tab_strip(&self) -> Option<Rect> {
        self.chat_strip.or_else(|| {
            self.chooser_area()
                .map(|area| side_pane::tab_and_body(area)[0])
        })
    }

    pub(super) fn divider_area(&self) -> Option<Rect> {
        self.sidebar.as_ref()?.divider_area()
    }
}

pub(super) struct PreparedConversation {
    floating_shortcuts: bool,
    area: Rect,
    transcript_width: u16,
    composer: Option<ComposerState>,
    composer_hint: Option<HyperlinkLine>,
    latest_navigation: &'static str,
    motion: MotionMode,
    now: Instant,
    turn_tip: Option<(TipSurface, TurnTip)>,
}

/// The composer bounds and follow-up work from a successful draw.
/// Acknowledge a tip only if it was visible in the frame that was presented.
#[derive(Default)]
pub(super) struct PaintedConversation {
    glint: Option<crate::tui::glint::Offer>,
    bottom_area: Rect,
    pin_overflow: Option<Rect>,
    question_area: Option<Rect>,
    visit_bar: Option<visit_history_bar::VisitHistoryBar>,
    shown_tip: Option<TipSurface>,
    needs_redraw: bool,
    /// Delays requested by copy feedback, the empty-state animation, and the transcript.
    delayed_frames: [Option<Duration>; 4],
}

impl PreparedConversation {
    /// Paint the conversation foreground before a centered dialog takes over the cursor.
    fn paint_foreground(
        &self,
        frame: &mut Frame<'_>,
        chat_widget: &ChatWidget,
        bottom: &dyn Renderable,
        bottom_area: Rect,
    ) {
        {
            let mut selection = chat_widget.rendered_selection.borrow_mut();
            selection.register_layout(chat_widget.take_warning_body());
            if let Some((_, tip)) = &self.turn_tip
                && let Some(area) = tip.rendered.get()
            {
                selection.register(area, /*invalidate*/ false);
            }
        }
        chat_widget.note_rendered_width(self.transcript_width);
        if let Some(position) = bottom.cursor_pos(bottom_area)
            && self.area.contains(position.into())
        {
            frame.set_cursor_style(bottom.cursor_style(bottom_area));
            frame.set_cursor_position(position);
        }
    }
}

impl App {
    /// Copy draft selections before key shortcuts, or after mouse layout has been refreshed.
    pub(super) fn handle_composer_copy_event(
        &mut self,
        tui: &mut tui::Tui,
        event: &TuiEvent,
        copy: impl FnOnce(&mut tui::Tui, &str) -> Result<crate::clipboard_copy::CopyStatus, String>,
    ) -> bool {
        if tui.is_owned_screen()
            && self.overlay.is_none()
            && !self.transcript_view.has_active_interaction()
            && !self.live_work.has_selection()
            && let Some((char_count, result)) = self
                .chat_widget
                .copy_composer_selection(event, |text| copy(tui, text))
        {
            self.cancel_pending_key_chord();
            if !matches!(event, TuiEvent::Mouse(mouse) if mouse.kind == MouseEventKind::Up(MouseButton::Left))
                || result.is_err()
            {
                self.transcript_view.show_copy_feedback(&result, char_count);
            }
            tui.frame_requester().schedule_frame();
            return true;
        }
        false
    }

    /// Publish a completed composer selection with the transcript/footer copy policy.
    fn handle_composer_selection_release(
        &mut self,
        tui: &mut tui::Tui,
        event: crossterm::event::MouseEvent,
    ) -> bool {
        if !self.mouse_paste_environment.primary {
            return false;
        }
        let selection_copy = crate::tui::SelectionCopy::OnSelect {
            clear_selection: false,
        };
        let Some(_) = self.chat_widget.copy_composer_selection_on_release(
            event,
            selection_copy,
            |text, selection_copy| {
                tui.copy_selection(
                    text,
                    crate::clipboard_copy::CopyFormat::PlainText,
                    selection_copy,
                )
            },
        ) else {
            return false;
        };
        true
    }

    #[cfg(test)]
    pub(crate) fn scroll_transcript(&mut self, rows: isize) {
        self.transcript_view.scroll(&self.transcript_cells, rows);
    }

    #[cfg(test)]
    pub(crate) fn jump_to_transcript_entry(&mut self, index: usize) {
        self.transcript_view
            .jump_to_entry(&self.transcript_cells, index);
    }

    pub(super) fn transcript_bookmark(&mut self) -> crate::transcript_view::TranscriptBookmark {
        self.transcript_view.bookmark(&self.transcript_cells)
    }

    pub(super) fn transcript_needs_history(&mut self) -> bool {
        self.transcript_view.needs_history(&self.transcript_cells)
    }

    pub(super) fn begin_transcript_selection(&mut self) -> bool {
        self.transcript_view
            .begin_select_mode(&self.transcript_cells)
    }

    pub(super) fn end_transcript_selection(&mut self) {
        self.transcript_view.end_selection(&self.transcript_cells);
    }

    #[cfg(test)]
    pub(super) fn tick_transcript_selection(&mut self) -> bool {
        self.transcript_view.tick_selection(&self.transcript_cells)
    }

    pub(super) fn sync_owned_transcript(&mut self, width: u16) -> bool {
        self.sync_rewind();
        if self.is_rewind_preview_visible() {
            return false;
        }
        let chat_widget = &self.chat_widget;
        let transcript_width = width.max(1);
        let view = &mut self.transcript_view;
        view.mouse_scroll_speed = self.local_settings.tui.mouse_scroll_speed.unwrap_or(1.0);
        view.primary_selection = cfg!(target_os = "linux");
        view.copy_on_select = self
            .local_settings
            .copy_on_select(&codex_terminal_detection::terminal_info());
        view.copy_on_select_clear_selection =
            self.local_settings.tui.copy_on_select_clear_selection;
        view.set_keymap_bindings(&self.keymap);
        view.set_presentation(view.is_detailed(), chat_widget.history_render_mode());
        view.sync_patch_approval(chat_widget.current_patch_approval());
        let active_key = chat_widget.active_cell_transcript_key();
        let detailed = view.is_detailed();
        let active_ids = chat_widget.active_activity_ids();
        let tool_output_tokens = view.activity_output_tokens(&active_ids);
        let expanded = view.sync_live_activity(&self.transcript_cells, active_ids)
            && chat_widget.history_render_mode() == HistoryRenderMode::Rich;
        if let Some(changed) =
            view.sync_owned_live_tail(transcript_width, active_key, expanded, || {
                chat_widget.active_transcript_snapshot(transcript_width)
            })
        {
            return changed;
        }
        let search_changed = chat_widget
            .active_invocation_cell()
            .and_then(|cell| {
                view.sync_search_invocation_tail(
                    transcript_width,
                    active_key,
                    cell,
                    chat_widget.active_auxiliary_transcript_lines(transcript_width),
                )
            })
            .unwrap_or_else(|| {
                view.sync_search_live_tail(transcript_width, active_key, |width| {
                    chat_widget.active_cell_transcript_hyperlink_lines(width)
                })
            });
        let changed = if detailed {
            view.sync_live_tail(transcript_width, active_key, |width| {
                chat_widget.active_cell_transcript_hyperlink_lines(width)
            })
        } else if let Some(changed) = chat_widget.active_invocation_cell().and_then(|cell| {
            view.sync_live_invocation_tail(
                transcript_width,
                active_key,
                cell,
                chat_widget.active_auxiliary_transcript_lines(transcript_width),
            )
        }) {
            changed
        } else {
            view.sync_live_activity_tail(
                transcript_width,
                active_key,
                expanded,
                |width, expanded_parts, output_mode| {
                    chat_widget.active_cell_owned_transcript_lines(
                        width,
                        expanded,
                        expanded_parts,
                        tool_output_tokens,
                        output_mode,
                    )
                },
            )
        };
        changed || search_changed
    }

    pub(super) fn render_owned_transcript(
        &mut self,
        tui: &mut tui::Tui,
        screen_size: Size,
    ) -> Result<Rect> {
        let dashboard_visible = self
            .chat_widget
            .selected_index_for_present_view(AGENTS_OVERVIEW_VIEW_ID)
            .is_some();
        if std::mem::replace(
            &mut self.agents_overview.rendered_full_screen,
            dashboard_visible,
        ) != dashboard_visible
        {
            self.resolve_runtime_theme();
        }
        crate::shimmers::follow_thread(
            self.chat_widget.thread_id(),
            self.chat_widget.is_agent_turn_running(),
        );
        let preparation_stage =
            crate::ui_latency::enter(crate::ui_latency::Stage::FramePreparation);
        let frames = tui.frame_requester();
        if self.conversation_frame.sidebar.is_some() || self.conversation_frame.chat_strip.is_some()
        {
            // Recompute our own inset on every frame, including the first narrow frame.
            self.conversation_frame = ConversationFrame {
                visit_press: self.conversation_frame.visit_press.take(),
                pins: std::mem::take(&mut self.conversation_frame.pins),
                ..ConversationFrame::default()
            };
        }
        let caller_inset = self.conversation_frame.inset;
        let parent = self.sidebar_parent();
        if !self.conversation_focus_available(tui)
            && let Some(pane) = self.sidebars.get_mut(&parent)
        {
            pane.close = None;
        }
        let layout = sidebar::paint_layout(self, tui, screen_size.into());
        let displayed = self.current_displayed_thread_id();
        let chat = match displayed.and_then(|id| self.side_pair_key(id)) {
            Some(child) if Some(child) == displayed => TabState::Active,
            Some(_) => TabState::Inactive,
            None => TabState::Absent,
        };
        let (live, strip) = match &layout {
            Some(sidebar::SidebarLayout::Chat(panes)) => {
                (Some(panes.focused), Some(panes.tab_strip))
            }
            Some(sidebar::SidebarLayout::Chooser { main, .. }) => {
                ((!main.is_empty()).then_some(*main), None)
            }
            None if chat == TabState::Active
                && caller_inset.is_none()
                && self.side_retention_enabled(tui) =>
            {
                let [strip, body] = side_pane::tab_and_body(screen_size.into());
                (Some(body), Some(strip))
            }
            None => (None, None),
        };
        let mut prepared =
            self.prepare_conversation(screen_size.into(), caller_inset.or(live), &frames);
        self.conversation_frame.sidebar = layout;
        self.conversation_frame.chat_strip = strip;
        self.conversation_frame.sidebar_input =
            self.sidebar().map(sidebar::SidebarPane::input_state);
        let divider = self.conversation_frame.divider_area();
        if self.divider_drag.is_some_and(|drag| {
            divider.is_none()
                || !drag.matches(screen_size.into(), self)
                || !self.conversation_focus_available(tui)
        }) {
            self.divider_drag = None;
        }
        let highlight_divider =
            self.pane_resize.is_some() || tui.link_hover.shape == tui::PointerShape::Resize;
        let hovered_target = self.hovered_sidebar_target(tui.link_hover.position());
        let hovered_chat = self.hovered_sidebar_chat(tui.link_hover.position());
        let hover_mouse = self.hover_pointer(tui, tui.link_hover.mouse);
        // An input refresh opens a fresh terminal buffer. Carry the outer owner's
        // completed cells through it when only the conversation is being redrawn.
        let backdrop = caller_inset.map(|_| {
            self.conversation_frame
                .behind_dialog
                .take()
                .unwrap_or_else(|| tui.terminal.previous_buffer().clone())
        });
        let mut hud = self.workspace_hud(tui, screen_size.into());
        if let Some(hud) = &mut hud {
            hud.viewport = caller_inset;
        }
        prepared.floating_shortcuts = hud.is_some();
        if tui.presentation_mode() != crate::tui::PresentationMode::Normal {
            prepared.motion = MotionMode::Reduced;
        }
        drop(preparation_stage);
        let mut painted = PaintedConversation::default();
        tui.draw_with_shortcut_hud(screen_size.height, hud, |frame| {
            if let Some(backdrop) = backdrop {
                let viewport = frame.area();
                for (pos, cell) in backdrop.area.positions().zip(backdrop.content) {
                    if viewport.contains(pos) && !prepared.area.contains(pos) {
                        frame.buffer[pos] = cell;
                    }
                }
            }
            painted = self.paint_conversation(frame, &prepared);
            match &self.conversation_frame.sidebar {
                Some(sidebar::SidebarLayout::Chat(panes)) => {
                    if let Some(companion) = self.side_companions.get_mut(&panes.passive_thread) {
                        companion.view.bidi_layout = self.transcript_view.bidi_layout;
                        panes.paint_companion(companion, frame, &frames);
                    }
                }
                Some(sidebar::SidebarLayout::Chooser { sidebar, focus, .. }) => {
                    let focused = *focus == PaneFocus::Sidebar;
                    let resize_hint = self.pane_resize.map(|_| side_pane::RESIZE_HINT);
                    if let Some(creation) = self.sidebar().and_then(|pane| pane.creation.as_ref()) {
                        use sidebar::CreationState;
                        ratatui::widgets::Clear.render(*sidebar, frame.buffer);
                        let mut body = sidebar.inner(ratatui::layout::Margin::new(1, 1));
                        if let Some(hint) = resize_hint {
                            let footer = Rect::new(
                                body.x,
                                body.bottom().saturating_sub(1),
                                body.width,
                                body.height.min(1),
                            );
                            crate::sidebar_chooser::resize_hint(hint, footer.width)
                                .render(footer, frame.buffer);
                            body.height = body.height.saturating_sub(1);
                        }
                        let text = match &creation.state {
                            CreationState::Waiting { started, .. } => {
                                let mode = MotionMode::from_animations_enabled(
                                    self.local_settings.tui.animations,
                                );
                                let glyph = crate::motion::loading_glyph(*started, mode, &frames);
                                format!("{glyph} Starting side chat…")
                            }
                            CreationState::Failed { message, .. } => {
                                if resize_hint.is_some() {
                                    message.clone()
                                } else {
                                    crate::sidebar_chooser::creation_failure_text(
                                        message,
                                        &self.keymap,
                                    )
                                }
                            }
                        };
                        ratatui::widgets::Paragraph::new(text)
                            .wrap(ratatui::widgets::Wrap { trim: false })
                            .render(body, frame.buffer);
                    } else if let Some(pane) = self.sidebar() {
                        let footer = if let Some(hint) = resize_hint {
                            let row = crate::sidebar_chooser::body_row(*sidebar, sidebar.y);
                            crate::sidebar_chooser::resize_hint(hint, row.width)
                        } else {
                            crate::sidebar_chooser::footer(
                                &self.keymap,
                                *sidebar,
                                pane.choice,
                                pane.chat_tabs(),
                                self.chat_widget.side_chat_creation_state(),
                            )
                            .line
                        };
                        crate::sidebar_chooser::paint(
                            focused,
                            *sidebar,
                            frame.buffer,
                            footer,
                            pane.chat_tabs(),
                            pane.choice,
                            &crate::sidebar_chooser::SidebarStyle {
                                new_chat: self.chat_widget.side_chat_creation_state(),
                                hovered_chat,
                                use_theme_colors: self.local_settings.tui.status_line_use_colors,
                                motion: MotionMode::from_animations_enabled(
                                    self.local_settings.tui.animations,
                                ),
                                frames: &frames,
                            },
                        );
                        let chooser = if focused {
                            TabState::Active
                        } else {
                            TabState::Inactive
                        };
                        crate::sidebar_chooser::tab_strip(
                            *sidebar,
                            chooser,
                            TabState::Absent,
                            pane.chat_tabs(),
                            hovered_target,
                            frame.buffer,
                        );
                    }
                    if focused {
                        frame.cursor_position = None;
                    }
                }
                None => {}
            }
            if let Some(strip) = strip
                && let Some(pane) = self.sidebar()
            {
                crate::sidebar_chooser::tab_strip(
                    strip,
                    TabState::Absent,
                    chat,
                    pane.chat_tabs(),
                    hovered_target,
                    frame.buffer,
                );
            }
            if let Some(divider) = divider {
                side_pane::paint_divider(frame, divider.x, self.divider_drag, highlight_divider);
            }
            self.conversation_frame.close_buttons = Default::default();
            if let Some(close) = self.sidebar().and_then(|pane| pane.close.as_ref()) {
                // A resize can collapse an unfocused sidebar while its confirmation is open.
                let viewport = frame.area();
                let column = self
                    .conversation_frame
                    .chooser_area()
                    .or(strip)
                    .unwrap_or(viewport);
                let area = Rect {
                    x: column.x,
                    width: column.width,
                    ..viewport
                };
                let buttons = close.paint(area, frame.buffer);
                frame.cursor_position = None;
                self.conversation_frame.close_buttons = buttons;
            }
            if let Some(area) = self.hover_target_area(hover_mouse, frame.buffer) {
                crate::terminal_hyperlinks::paint_hover_foreground(area, frame.buffer);
            }
            self.paint_centered_dialog(frame);
            painted.glint = crate::tui::glint::settle(
                frame.buffer,
                frame.cursor_position,
                frame.cursor_style(),
            )
            .filter(|_| !prepared.floating_shortcuts);
        })?;
        // A shortcut HUD is painted after the conversation and can move over a stationary pointer.
        if hover_mouse != self.hover_pointer(tui, tui.link_hover.mouse) {
            frames.schedule_frame();
        }
        self.finish_conversation(tui, painted)
    }

    pub(super) fn prepare_conversation(
        &mut self,
        viewport: Rect,
        conversation_inset: Option<Rect>,
        frames: &tui::FrameRequester,
    ) -> PreparedConversation {
        self.conversation_frame.inset = conversation_inset;
        self.conversation_frame.sidebar = None;
        self.conversation_frame.chat_strip = None;
        let area = self.conversation_area(viewport);
        let transcript_width = self.prepare_pin_corral(area.width).max(1);
        if let Some((previous, reflowed)) =
            self.chat_widget.resize_owned_conversation(transcript_width)
        {
            self.transcript_view
                .rebind_observed_live_revision(previous, reflowed);
        }
        // TELOS(fast-ui-thread): preparation admits owned revisions to the worker caches.
        if !self.is_rewind_preview_visible() && !self.transcript_view.dialogue_only() {
            self.prepare_live_work();
        }
        self.chat_widget.sync_warnings(&self.transcript_cells);
        let motion = MotionMode::from_animations_enabled(
            self.local_settings.tui.animations && self.local_settings.tui.effects.shimmer,
        );
        let composer = self.first_screen_composer();
        let latest_navigation = if self.enter_returns_to_latest() {
            "enter/esc latest"
        } else {
            "esc latest"
        };
        self.sync_owned_transcript(transcript_width);
        let composer_hint = if self
            .chat_widget
            .rendered_selection
            .borrow()
            .view
            .has_active_interaction()
        {
            Some(
                ratatui::text::Line::from("Selecting text · esc cancel")
                    .dim()
                    .into(),
            )
        } else {
            self.composer_hint(area.width.max(1))
        };
        let now = Instant::now();
        let turn_tip = if self.is_rewind_preview_visible() || self.transcript_view.dialogue_only() {
            None
        } else {
            self.turn_tip(transcript_width, now, frames)
        };
        let (view, cells) = super::rewind::viewport(
            self.rewind.as_mut(),
            self.chat_widget.thread_id(),
            &mut self.transcript_view,
            &self.transcript_cells,
        );
        view.sync_history_tail(cells);
        view.prepare_width(transcript_width);
        if view.advance_search(cells) {
            frames.schedule_frame();
        }
        PreparedConversation {
            floating_shortcuts: false,
            area,
            transcript_width,
            composer,
            composer_hint,
            latest_navigation,
            motion,
            now,
            turn_tip,
        }
    }

    pub(super) fn paint_conversation(
        &mut self,
        frame: &mut Frame<'_>,
        prepared: &PreparedConversation,
    ) -> PaintedConversation {
        let PreparedConversation {
            area,
            transcript_width,
            composer,
            latest_navigation,
            motion,
            now,
            ..
        } = *prepared;

        let composer_width = area.width.max(1);
        let visit_bar = self.paint_visit_history_bar(area, frame.buffer);
        let area = visit_bar.as_ref().map_or(area, |bar| Rect {
            y: bar.area.bottom(),
            height: area.height - bar.area.height,
            ..area
        });
        let (working_tip, completion_tip) = match prepared.turn_tip.as_ref() {
            Some((TipSurface::Working, tip)) => (Some(tip), None),
            Some((TipSurface::Completion, tip)) => (None, Some(tip)),
            None => (None, None),
        };
        let mut composer_gap = (!self.chat_widget.has_active_view()
            && !self.chat_widget.is_read_only_view())
        .then(crate::bottom_pane::ComposerGap::default);
        let show_live_work =
            !self.is_rewind_preview_visible() && !self.transcript_view.dialogue_only();
        if show_live_work && let Some(gap) = &mut composer_gap {
            gap.live_height = self.live_work.desired_height(composer_width);
        }
        let mut prompt_footer = if self.pane_resize.is_some() {
            Some(crate::bottom_pane::TranscriptFooter {
                text: side_pane::RESIZE_HINT.into(),
                cursor_column: None,
                is_interactive: true,
            })
        } else {
            self.prompt_navigation_footer(area.width.saturating_sub(/*rhs*/ 2))
        };
        let chat_widget = &self.chat_widget;
        let (view, cells) = super::rewind::viewport(
            self.rewind.as_mut(),
            self.chat_widget.thread_id(),
            &mut self.transcript_view,
            &self.transcript_cells,
        );
        let live_work = &mut self.live_work;
        let active_key = chat_widget.active_cell_transcript_key();
        let footer_width = crate::bottom_pane::inset_footer_hint_area(area).width;
        let footer = view.footer_with_navigation(footer_width, motion, latest_navigation);
        let max_composer_height = ((u32::from(area.height) * 2 / 3) as u16)
            .max(8)
            .min(area.height);
        let unfocused = matches!(
            self.conversation_frame.sidebar,
            Some(sidebar::SidebarLayout::Chooser {
                focus: PaneFocus::Sidebar,
                ..
            })
        );
        let questions_focused = chat_widget.question_card_is_focused();
        let popup_placement = if view.has_active_interaction() || unfocused || questions_focused {
            CommandPopupPlacement::Hidden
        } else {
            CommandPopupPlacement::Overlay
        };
        let options = |interacting| ComposerRenderOptions {
            ssh_host: crate::ssh_backends::ssh_alias(&self.app_server_target),
            unfocused,
            max_height: Some(max_composer_height),
            overlay_top: area.top(),
            floating_shortcuts: prepared.floating_shortcuts,
            questions_in_corral: true,
            hint_placement: crate::bottom_pane::ComposerHintPlacement::ScreenHeader,
            command_popup_placement: if interacting || unfocused || questions_focused {
                CommandPopupPlacement::Hidden
            } else {
                CommandPopupPlacement::Overlay
            },
            working_tip,
            ..Default::default()
        };
        let bottom = chat_widget.bottom_pane_renderable(ComposerRenderOptions {
            footer: prompt_footer.as_ref().or(footer.as_ref()),
            composer_gap: composer_gap.as_ref(),
            ..options(view.has_active_interaction())
        });
        let agents_overview_present = chat_widget
            .selected_index_for_present_view(AGENTS_OVERVIEW_VIEW_ID)
            .is_some();
        let measure_bottom = |bottom: &dyn Renderable| {
            if agents_overview_present {
                area.height
            } else {
                bottom.desired_height(area.width).min(area.height)
            }
        };
        let bottom_height = measure_bottom(&bottom);
        drop(bottom);
        let mut available = area.height.saturating_sub(bottom_height);
        let mut header_height = chat_widget
            .screen_hint_renderable(prompt_footer.as_ref().or(footer.as_ref()), popup_placement)
            .map_or(0, |header| header.desired_height(area.width))
            .min(available.saturating_sub(/*rhs*/ 2));
        let mut bottom_area = Rect::new(
            area.x,
            area.bottom().saturating_sub(bottom_height),
            area.width,
            bottom_height,
        );
        let mut transcript_area = Rect::new(
            area.x,
            area.y + header_height,
            composer_width,
            available
                .saturating_sub(u16::from(composer_gap.is_none()))
                .saturating_sub(header_height),
        );
        chat_widget.rendered_selection.borrow_mut().areas.clear();
        ratatui::widgets::Clear.render(area, frame.buffer);
        let question = chat_widget.question_card();
        let corral = &mut self.conversation_frame.pins;
        let (view_area, mut pin_overflow, mut question_area) =
            corral.paint_with_question(transcript_area, frame.buffer, question.as_ref());
        let mut completion_tip_area =
            view.render_with_turn_tip_space(view_area, frame.buffer, cells, completion_tip);
        if let Some(gap) = composer_gap.as_mut() {
            gap.needs_separator = (gap.live_height > 0
                || available > header_height + 1 && prepared.turn_tip.is_none())
                && chat_widget.no_modal_or_popup_active()
                && view.composer_gap_has_content(
                    composer_width,
                    prepared.composer_hint.as_ref(),
                    now,
                );
        }
        let mut footer = view.footer_with_navigation(footer_width, motion, latest_navigation);
        if let Some(footer) = prompt_footer
            .as_mut()
            .or(footer.as_mut())
            .filter(|footer| footer.is_interactive)
            && !prepared.floating_shortcuts
            && let Some(items) = self
                .key_chord_matcher
                .pending_hint_items(&self.keymap.chords, footer_width)
            && let Some(progress) = footer.text.lines.last_mut()
        {
            *progress = crate::bottom_pane::footer_hint_items_line(&items);
        }
        let bottom = chat_widget.bottom_pane_renderable(ComposerRenderOptions {
            footer: prompt_footer.as_ref().or(footer.as_ref()),
            composer_gap: composer_gap.as_ref(),
            ..options(view.has_active_interaction())
        });
        let updated_bottom_height = measure_bottom(&bottom);
        let mut needs_redraw = updated_bottom_height != bottom_height;
        if needs_redraw && composer_gap.as_ref().is_some_and(|gap| gap.needs_separator) {
            bottom_area.height = updated_bottom_height;
            bottom_area.y = area.bottom().saturating_sub(bottom_area.height);
            available = bottom_area.y.saturating_sub(area.y);
            header_height = chat_widget
                .screen_hint_renderable(prompt_footer.as_ref().or(footer.as_ref()), popup_placement)
                .map_or(0, |header| header.desired_height(area.width))
                .min(available.saturating_sub(/*rhs*/ 2));
            ratatui::widgets::Clear.render(area, frame.buffer);
            transcript_area.y = area.y + header_height;
            transcript_area.height = available.saturating_sub(header_height);
            let (view_area, overflow, card) =
                corral.paint_with_question(transcript_area, frame.buffer, question.as_ref());
            pin_overflow = overflow;
            question_area = card;
            completion_tip_area =
                view.render_with_turn_tip_space(view_area, frame.buffer, cells, completion_tip);
            needs_redraw = false;
        }
        if !needs_redraw {
            view.finish_collapse_layout(cells);
        }
        let blossom_tick = chat_widget
            .empty_state_animation
            .borrow_mut()
            .render_first_screen(
                area,
                Rect {
                    width: transcript_width,
                    ..view.remaining_area()
                },
                frame.buffer,
                composer,
            );
        bottom.render(bottom_area, frame.buffer);
        live_work.render(
            composer_gap.as_ref().map_or(Rect::default(), |gap| Rect {
                width: composer_width,
                ..gap.live_area.get()
            }),
            frame.buffer,
        );
        if let (Some(tip), Some(area)) = (completion_tip, completion_tip_area) {
            tip.render(area, frame.buffer);
        }
        let follow_area = if let Some(gap) = composer_gap.as_ref() {
            Some(Rect {
                width: composer_width,
                ..gap.area.get()
            })
        } else {
            (available > 0).then(|| {
                Rect::new(
                    area.x,
                    area.y + available - 1,
                    composer_width,
                    /*height*/ 1,
                )
            })
        }
        .filter(|_| chat_widget.no_modal_or_popup_active());
        let feedback_tick = view.render_composer_gap(
            follow_area,
            prepared.composer_hint.as_ref(),
            frame.buffer,
            now,
        );
        prepared.paint_foreground(frame, chat_widget, &bottom, bottom_area);
        if live_work.is_focused() {
            frame.cursor_position = None;
        }
        if let Some(header) = chat_widget
            .screen_hint_renderable(prompt_footer.as_ref().or(footer.as_ref()), popup_placement)
        {
            needs_redraw |= header
                .desired_height(area.width)
                .min(available.saturating_sub(/*rhs*/ 2))
                != header_height;
            let header_area = Rect::new(area.x, area.y, area.width, header_height);
            header.render(header_area, frame.buffer);
            if let Some(position) = header.cursor_pos(header_area) {
                frame.set_cursor_position(position);
                frame.set_cursor_style(header.cursor_style(header_area));
            }
        }
        if let Some(card) = question.as_ref().filter(|card| card.focused()) {
            frame.cursor_position = None;
            if let Some(area) = question_area
                && let Some(position) = card.cursor_pos(area)
            {
                frame.set_cursor_style(card.cursor_style(area));
                frame.set_cursor_position(position);
            }
        }
        chat_widget
            .rendered_selection
            .borrow_mut()
            .render(frame.buffer);
        view.capture_painted_frame();
        live_work.capture_painted_frame();
        let animating = view.is_following()
            && active_key.is_some_and(|key| key.animation_tick.is_some())
            || view.has_visible_animation(cells);
        let loading = view.is_loading_history() && motion == MotionMode::Animated;
        PaintedConversation {
            glint: None,
            bottom_area,
            pin_overflow,
            question_area,
            visit_bar,
            shown_tip: prepared
                .turn_tip
                .as_ref()
                .and_then(|(surface, tip)| tip.rendered.get().map(|_| *surface)),
            needs_redraw,
            delayed_frames: [
                feedback_tick,
                blossom_tick,
                (animating || loading).then_some(Duration::from_millis(50)),
                if show_live_work {
                    live_work.refresh_in()
                } else {
                    None
                },
            ],
        }
    }

    pub(super) fn finish_conversation(
        &mut self,
        tui: &mut tui::Tui,
        painted: PaintedConversation,
    ) -> Result<Rect> {
        self.conversation_frame.visit_bar = painted.visit_bar;
        self.conversation_frame.painted_pins = self
            .current_displayed_thread_id()
            .map(|id| (id, painted.pin_overflow));
        self.conversation_frame.painted_question = self
            .current_displayed_thread_id()
            .zip(painted.question_area);
        self.conversation_frame.painted_prompt = painted.bottom_area;
        tui.offer_glint(painted.glint);
        if let Some(surface) = painted.shown_tip {
            self.turn_tips.acknowledge(surface);
        }
        let frames = tui.frame_requester();
        if painted.needs_redraw {
            frames.schedule_frame();
        }
        for delay in painted.delayed_frames.into_iter().flatten() {
            frames.schedule_frame_in(delay);
        }
        self.refresh_link_hover(tui)?;
        Ok(painted.bottom_area)
    }

    pub(super) fn paint_centered_dialog(&mut self, frame: &mut Frame<'_>) {
        self.conversation_frame.behind_dialog = None;
        let Some(dialog) = self.chat_widget.centered_dialog() else {
            return;
        };
        let area = frame.area();
        if self.conversation_frame.inset.is_some() && self.conversation_frame.sidebar.is_none() {
            self.conversation_frame.behind_dialog = Some(frame.buffer.clone());
        }
        dialog.render(area, frame.buffer);
        frame.cursor_position = dialog.cursor_pos(area).map(Into::into);
        frame.set_cursor_style(dialog.cursor_style(area));
    }

    pub(super) fn conversation_area(&self, viewport: Rect) -> Rect {
        let mut area = self
            .conversation_frame
            .inset
            .map_or(viewport, |area| area.intersection(viewport));
        if !self.agents_overview_present() {
            area.width = self.local_settings.conversation_width(area.width);
        }
        area
    }

    pub(super) fn refresh_owned_transcript(&mut self, tui: &mut tui::Tui) -> Result<()> {
        let size = tui.prepare_draw_size()?;
        self.render_owned_transcript(tui, size)?;
        Ok(())
    }

    pub(super) fn handle_owned_transcript_event(
        &mut self,
        tui: &mut tui::Tui,
        app_server: &mut AppServerSession,
        event: &TuiEvent,
    ) -> Result<bool> {
        self.transcript_view.promote_presented_frame();
        let _routing_stage = matches!(event, TuiEvent::Key(_) | TuiEvent::Paste(_))
            .then(|| crate::ui_latency::enter(crate::ui_latency::Stage::KeyRouting));
        let has_modal = self.chat_widget.has_active_modal();
        let is_vertical_wheel = matches!(event, TuiEvent::Mouse(mouse)
            if matches!(mouse.kind, MouseEventKind::ScrollUp | MouseEventKind::ScrollDown));
        if !self.chat_widget.no_modal_or_popup_active()
            || self.chat_widget.is_read_only_view()
            || self.overlay.is_some()
        {
            self.live_work.blur();
        }
        if matches!(event, TuiEvent::FocusLost | TuiEvent::Resume) {
            self.handle_live_work_input(event);
        }
        let question_at_pointer = self.chat_widget.question_card_is_focused()
            && matches!(event, TuiEvent::Mouse(mouse)
            if self.conversation_frame.painted_question.is_some_and(|(_, area)| {
                area.contains((mouse.column, mouse.row).into())
            }));
        let modal_transcript_mouse = (has_modal
            && matches!(event, TuiEvent::Mouse(_))
            && (self.chat_widget.centered_dialog().is_none() || is_vertical_wheel))
            || (self.chat_widget.question_card_is_focused()
                && is_vertical_wheel
                && !question_at_pointer);
        let modal_transcript_draw = has_modal
            && self.chat_widget.centered_dialog().is_none()
            && matches!(event, TuiEvent::Draw);
        let modal_transcript_event = modal_transcript_mouse
            || modal_transcript_draw
            || (has_modal
                && matches!(event, TuiEvent::Key(key)
                    if crate::text_selection::is_copy_key(*key)
                        && self.transcript_view.owns_interaction_key(*key)));
        if !tui.is_owned_screen()
            || matches!(event, TuiEvent::FocusLost | TuiEvent::Resume)
            || self.overlay.is_some()
            || (!self.chat_widget.no_modal_or_popup_active() && !modal_transcript_event)
        {
            self.transcript_view.end_drag();
        }
        if !tui.is_owned_screen()
            || matches!(event, TuiEvent::FocusLost | TuiEvent::Resume)
            || self.overlay.is_some()
        {
            self.chat_widget.end_composer_drag();
        }
        if !tui.is_owned_screen() || self.overlay.is_some() {
            return Ok(false);
        }
        let cells = self
            .transcript_view
            .presented_cells()
            .unwrap_or_else(|| Arc::from(self.transcript_cells.as_slice()));
        if matches!(event, TuiEvent::FocusLost) {
            self.chat_widget
                .empty_state_animation
                .borrow_mut()
                .cancel_replay();
            // Show the static, faded decoration immediately when the terminal loses focus.
            tui.frame_requester().schedule_frame();
        }
        if self.transcript_view.history == TranscriptHistoryState::Idle {
            self.transcript_view.history = if self.scrollback_has_older_history {
                TranscriptHistoryState::Partial
            } else {
                TranscriptHistoryState::Complete
            };
        }
        if matches!(event, TuiEvent::Draw) {
            if self.transcript_view.tick_selection(&cells) {
                tui.frame_requester()
                    .schedule_interactive_frame_in(crate::tui::TARGET_FRAME_INTERVAL);
            }
            return Ok(false);
        }
        if let TuiEvent::Mouse(mouse) = event {
            if self
                .conversation_frame
                .chooser_area()
                .is_some_and(|area| area.contains((mouse.column, mouse.row).into()))
            {
                return Ok(true);
            }
            if (is_vertical_wheel || mouse.kind == MouseEventKind::Down(MouseButton::Right))
                && self.chat_widget.no_modal_or_popup_active()
                && let Some(panes) = self.conversation_frame.side_pane()
                && panes.passive.contains((mouse.column, mouse.row).into())
            {
                let id = panes.passive_thread;
                let handled = self.handle_passive_transcript_event(tui, app_server, id, event);
                if mouse.kind == MouseEventKind::ScrollUp
                    && app_server.has_older_history(id)
                    && self
                        .side_companions
                        .get_mut(&id)
                        .is_some_and(|pane| pane.view.needs_history(&pane.cells))
                    && self.request_older_history_page(app_server, id)
                    && let Some(pane) = self.side_companions.get_mut(&id)
                {
                    pane.view.history = TranscriptHistoryState::LoadingOlder;
                }
                if handled || is_vertical_wheel {
                    return Ok(true);
                }
            }
            if self.handle_question_card_focus_mouse(tui, *mouse)
                || self.handle_pin_click(tui, *mouse)
            {
                return Ok(true);
            }
            let composer_ready = self.chat_widget.prepare_composer_mouse(*mouse);
            if self.handle_live_work_selection(tui, event) || self.handle_live_work_input(event) {
                self.transcript_view.end_selection(&cells);
                self.transcript_view.cancel_search();
                self.transcript_view.clear_activity_focus();
                tui.frame_requester().schedule_frame();
                return Ok(true);
            }
            if self.chat_widget.no_modal_or_popup_active()
                && self
                    .chat_widget
                    .empty_state_animation
                    .borrow_mut()
                    .handle_mouse(*mouse)
            {
                tui.frame_requester().schedule_frame();
                return Ok(true);
            }
            if composer_ready
                && mouse.kind != MouseEventKind::Up(MouseButton::Left)
                && self.handle_composer_copy_event(tui, event, |tui, text| {
                    tui.copy_transcript_selection(
                        text,
                        crate::clipboard_copy::CopyFormat::PlainText,
                    )
                })
            {
                return Ok(true);
            }
            if composer_ready && self.chat_widget.handle_composer_mouse(*mouse) {
                self.handle_composer_selection_release(tui, *mouse);
                if !matches!(
                    mouse.kind,
                    crossterm::event::MouseEventKind::ScrollUp
                        | crossterm::event::MouseEventKind::ScrollDown
                ) {
                    self.transcript_view.end_selection(&cells);
                    self.transcript_view.end_select_mode();
                    self.transcript_view.cancel_search();
                    self.transcript_view.clear_activity_focus();
                }
                if mouse.kind == MouseEventKind::Up(MouseButton::Left) {
                    self.handle_composer_copy_event(
                        tui,
                        event,
                        tui::Tui::publish_primary_selection,
                    );
                }
                tui.frame_requester().schedule_frame();
                return Ok(true);
            }
        }
        if !self.chat_widget.no_modal_or_popup_active() {
            self.chat_widget.end_composer_drag();
            if !modal_transcript_event {
                return Ok(false);
            }
        }
        if self.handle_live_work_key_event(tui, event) {
            return Ok(true);
        }
        if matches!(event, TuiEvent::Key(_))
            || matches!(event, TuiEvent::Mouse(mouse) if matches!(mouse.kind, MouseEventKind::Down(_)))
        {
            self.chat_widget.end_composer_drag();
        }
        if let TuiEvent::Key(key) = event
            && self.chat_widget.no_modal_or_popup_active()
            && !self.transcript_view.is_select_mode()
            && self.keymap.app.select_transcript.is_pressed(*key)
        {
            self.transcript_view
                .begin_select_mode(&self.transcript_cells);
            tui.frame_requester().schedule_frame();
            return Ok(true);
        }
        // Read-only Escape belongs to session navigation, even when the transcript is scrolled.
        // Search and selection still consume Escape first to dismiss their interaction.
        if let TuiEvent::Key(key) = event
            && !self.transcript_view.has_active_interaction()
            && (self.chat_widget.is_read_only_view()
                || self.chat_widget.is_parent_owned_thread()
                || self.chat_widget.has_provider_error())
            && crate::key_hint::plain(KeyCode::Esc).is_press(*key)
        {
            return Ok(false);
        }
        // Visible shortcut help owns Escape before returning a paused viewport to latest.
        // A transcript search or selection still owns Escape while it replaces the help footer.
        if let TuiEvent::Key(key) = event
            && !self.transcript_view.has_active_interaction()
            && self.chat_widget.shortcut_overlay_visible()
            && crate::key_hint::plain(KeyCode::Esc).is_press(*key)
        {
            return Ok(false);
        }
        if let TuiEvent::Key(key) = event
            && !self.transcript_view.has_active_interaction()
            && self.chat_widget.should_handle_vim_insert_escape(*key)
        {
            return Ok(false);
        }
        // Prompt preview owns its navigation before ordinary Escape-to-latest scrolling.
        // Selection and search retain their existing priority and keep the prompt untouched.
        if self.backtrack.overlay_preview_active
            && !self.transcript_view.has_active_interaction()
            && self.handle_owned_backtrack_event(tui, event)?
        {
            self.request_owned_history(tui, app_server);
            return Ok(true);
        }
        // Capture the origin before the first Escape returns a paused viewport to latest.
        if !self.backtrack.overlay_preview_active
            && !self.transcript_view.has_active_interaction()
            && !self.reconnect.offline
            && let TuiEvent::Key(key) = event
            && key.code == KeyCode::Esc
            && key.modifiers.is_empty()
            && key.kind == KeyEventKind::Press
            && self.should_handle_backtrack_esc(*key)
        {
            if !self.handle_owned_backtrack_event(tui, event)? {
                self.handle_backtrack_esc_key(tui);
                if !self.backtrack.overlay_preview_active {
                    self.transcript_view.jump_to_latest();
                }
            }
            tui.frame_requester().schedule_frame();
            return Ok(true);
        }
        if let TuiEvent::Key(key) = event
            && !self.transcript_view.has_active_interaction()
            && !self.backtrack.overlay_preview_active
            && self.transcript_view.is_detailed()
            && self.keymap.pager.close_transcript.is_pressed(*key)
        {
            self.close_transcript_overlay(tui);
            return Ok(true);
        }
        let chat_scroll = match event {
            TuiEvent::Key(key) if self.keymap.chat.scroll_up.is_pressed(*key) => Some(-1),
            TuiEvent::Key(key) if self.keymap.chat.scroll_down.is_pressed(*key) => Some(1),
            _ => None,
        }
        .filter(|_| self.active_keymap_contexts().allows_chat_scroll());
        let empty_enter_returns_to_latest = matches!(
            event,
            TuiEvent::Key(KeyEvent {
                code: KeyCode::Enter,
                modifiers: KeyModifiers::NONE,
                kind: KeyEventKind::Press,
                ..
            })
        ) && self.enter_returns_to_latest()
            && self.transcript_view.can_return_to_latest();
        if let TuiEvent::Key(key) = event
            && !self.transcript_view.has_active_interaction()
            && chat_scroll.is_none()
            && keymap_action_ids().any(|action| {
                action.context != KeymapContext::Pager
                    && !matches!(action.action, "find_transcript" | "focus_activity")
                    && self.active_keymap_contexts().contains_action(action)
                    && !(empty_enter_returns_to_latest
                        && action.context == KeymapContext::Composer
                        && action.action == "submit")
                    && ((key.modifiers.is_empty()
                        && matches!(key.code, KeyCode::PageUp | KeyCode::PageDown))
                        || crate::transcript_view::JumpTarget::from_key(*key).is_some()
                        || configured_binding_for_action(&self.local_settings.tui.keymap, action)
                            .is_some_and(std::option::Option::is_some))
                    && bindings_for_action(
                        &self.keymap,
                        action.context.config_name(),
                        action.action,
                    )
                    .is_some_and(|bindings| bindings.is_pressed(*key))
            })
        {
            return Ok(false);
        }
        let was_select_mode = self.transcript_view.is_select_mode();
        let select_exit_key = Self::transcript_select_exit_key(event);
        let action = match event {
            TuiEvent::Key(_) if let Some(rows) = chat_scroll => {
                self.transcript_view.scroll(&cells, rows);
                Some(ViewAction::Changed)
            }
            TuiEvent::Key(key) if was_select_mode && !self.transcript_view.is_search_editing() => {
                if let Some(action) = self
                    .transcript_view
                    .handle_select_mode_key(*key, &self.transcript_cells)
                {
                    Some(action)
                } else {
                    if self.keymap.app.find_transcript.is_pressed(*key)
                        || self.keymap.pager.find.is_pressed(*key)
                    {
                        self.transcript_view.begin_search();
                    }
                    Some(ViewAction::Changed)
                }
            }
            TuiEvent::Key(key)
                if !self.transcript_view.is_search_editing()
                    && self.keymap.app.find_transcript.is_pressed(*key) =>
            {
                self.transcript_view.begin_search();
                Some(ViewAction::Changed)
            }
            TuiEvent::Key(key) => self.transcript_view.handle_key(*key, &cells),
            TuiEvent::Mouse(mouse) if modal_transcript_mouse => self
                .transcript_view
                .handle_selection_mouse(*mouse, &cells, self.chat_widget.current_patch_approval()),
            TuiEvent::Mouse(mouse) => self.transcript_view.handle_mouse(*mouse, &cells),
            TuiEvent::Paste(text) => {
                if self.transcript_view.is_select_mode()
                    && !self.transcript_view.is_search_editing()
                {
                    return Ok(true);
                }
                self.transcript_view.end_selection(&cells);
                if self.transcript_view.paste_search(text) {
                    Some(ViewAction::Changed)
                } else {
                    self.transcript_view.clear_activity_focus();
                    None
                }
            }
            TuiEvent::Draw
            | TuiEvent::Resume
            | TuiEvent::Resize(_)
            | TuiEvent::FocusGained
            | TuiEvent::FocusLost => None,
        };
        let Some(action) = action else {
            if empty_enter_returns_to_latest {
                self.transcript_view.jump_to_latest();
                tui.frame_requester().schedule_frame();
                return Ok(true);
            }
            if self.reconnect.offline {
                if let TuiEvent::Key(key) = event
                    && self.transcript_view.is_detailed()
                    && self.keymap.pager.close_transcript.is_pressed(*key)
                {
                    self.close_transcript_overlay(tui);
                    return Ok(true);
                }
                return Ok(false);
            }
            return self.handle_owned_backtrack_event(tui, event);
        };
        let resume_following = matches!(action, ViewAction::CopyAndFollow(_));
        if !matches!(action, ViewAction::ExitSelectMode) {
            if let Some((characters, result)) = self.transcript_view.copy_action(
                tui,
                &self.transcript_cells,
                &action,
                crate::clipboard_copy::CopyFormat::Markdown,
            ) {
                self.transcript_view.show_copy_feedback(&result, characters);
                if resume_following {
                    match result {
                        Ok(crate::clipboard_copy::CopyStatus::Confirmed) => {
                            self.transcript_view.jump_to_latest();
                        }
                        Ok(crate::clipboard_copy::CopyStatus::Pending(id)) => {
                            if let Some(key) = select_exit_key {
                                self.backtrack.pending_select_exit_key = Some((id, key));
                            }
                        }
                        Ok(
                            crate::clipboard_copy::CopyStatus::Unconfirmed
                            | crate::clipboard_copy::CopyStatus::Busy,
                        )
                        | Err(_) => {}
                    }
                }
            } else {
                match action {
                    ViewAction::Changed => self.refresh_transcript_reference_preview(app_server),
                    ViewAction::CopyReference => self.copy_transcript_reference(tui, app_server),
                    ViewAction::OpenThreadLink(thread_id) => {
                        self.request_thread_link(
                            app_server,
                            self.current_displayed_thread_id(),
                            thread_id,
                        );
                    }
                    ViewAction::OpenLink(url) => self.open_url_in_browser(url),
                    ViewAction::AnnotateReply(markdown) => {
                        self.open_reply_review(tui, app_server, markdown)?;
                    }
                    _ => {}
                }
            }
        }
        if was_select_mode && !self.transcript_view.is_select_mode() {
            self.backtrack.pending_select_exit_key = None;
            self.backtrack.select_exit_key = select_exit_key;
        }
        self.request_owned_history(tui, app_server);
        tui.frame_requester().schedule_frame();
        Ok(true)
    }

    /// Keep the navigation hint and input guard aligned, including pending paste and attachments.
    fn enter_returns_to_latest(&self) -> bool {
        self.chat_widget.composer_is_empty()
            && self.chat_widget.no_modal_or_popup_active()
            && !self.backtrack.primed
            && !self.backtrack.overlay_preview_active
    }

    pub(super) fn request_owned_history(
        &mut self,
        tui: &mut tui::Tui,
        app_server: &mut AppServerSession,
    ) {
        if self.is_rewind_preview_visible() || !self.scrollback_has_older_history {
            return;
        }
        let browsing_needs_history = self.browsing_needs_history();
        let view = &mut self.transcript_view;
        if !browsing_needs_history
            && !view.needs_history(&self.transcript_cells)
            && view.history != TranscriptHistoryState::LoadingBeginning
        {
            return;
        }
        if let Some(thread_id) = self.chat_widget.thread_id()
            && app_server.has_older_history(thread_id)
            && self.request_older_history_page(app_server, thread_id)
        {
            if self.transcript_view.history != TranscriptHistoryState::LoadingBeginning {
                self.transcript_view.history = TranscriptHistoryState::LoadingOlder;
            }
            tui.frame_requester().schedule_frame();
        }
    }
}

#[cfg(test)]
#[path = "owned_transcript_tests.rs"]
pub(super) mod tests;

#[cfg(test)]
#[path = "empty_state_animation_tests.rs"]
mod empty_state_animation_tests;

#[cfg(test)]
#[path = "owned_transcript_input_tests.rs"]
mod input_tests;

#[cfg(test)]
#[path = "question_card_tests.rs"]
mod question_card_tests;

#[cfg(test)]
#[path = "warning_notice_tests.rs"]
mod warning_notice_tests;

#[cfg(test)]
#[path = "owned_transcript_follow_tests.rs"]
mod follow_tests;
