use super::App;
use crate::app_event::AppEvent;
use crate::app_server_session::AppServerSession;
use crate::pager_overlay::Overlay;
use crate::pager_overlay::StaticOverlay;
use crate::plan_review::Event;
use crate::plan_review::Phase;
use crate::plan_review::ReviewKey;
use crate::plan_review::ReviewOverlay;
use crate::plan_review::ReviewView;
use crate::plan_review::{self};
use crate::tui::Tui;
use color_eyre::Result;
use uuid::Uuid;

impl App {
    pub(super) async fn handle_plan_review(
        &mut self,
        tui: &mut Tui,
        server: &mut AppServerSession,
        event: Event,
    ) -> Result<()> {
        match event {
            Event::Select {
                backend_id,
                thread_id,
            } => self.select_plan_for_review(tui, server, backend_id, thread_id),
            Event::Selection(selection) => {
                self.finish_plan_review_selection(tui, server, selection);
            }
            Event::Open {
                backend_id,
                thread_id,
                item_id,
                markdown,
            } => {
                if server.backend_id() != backend_id
                    || self.current_displayed_thread_id() != Some(thread_id)
                    || self.chat_widget.thread_id() != Some(thread_id)
                    || self.overlay.is_some()
                {
                    return Ok(());
                }
                let key = ReviewKey {
                    backend: crate::desktop_thread::DesktopRoute::from_target(
                        &self.app_server_target,
                        server.uses_embedded_app_server(),
                        self.local_settings.codex_home.as_path(),
                    )
                    .backend_namespace(),
                    thread_id,
                    item_id,
                };
                let instance = Uuid::new_v4();
                let lookup = tokio_util::sync::CancellationToken::new();
                let handle = (!self.reconnect.offline).then(|| server.request_handle());
                let selected = key.item_id.clone();
                tui.enter_alt_screen()?;
                self.cancel_pending_key_chord();
                self.overlay = Some(Overlay::PlanReview(ReviewOverlay {
                    instance,
                    backend: backend_id,
                    _history_lookup: lookup.clone().drop_guard(),
                    phase: Phase::Loading(Box::new(StaticOverlay::with_title(
                        vec!["Loading saved notes…".into()],
                        "Plan review".into(),
                        self.keymap.pager.clone(),
                    ))),
                }));
                let home = self.local_settings.codex_home.to_path_buf();
                let tx = self.app_event_tx.clone();
                let read_key = key.clone();
                let source = markdown.clone();
                tokio::spawn(async move {
                    let result = tokio::task::spawn_blocking(move || {
                        plan_review::load(&home, &read_key, &source)
                    })
                    .await
                    .map_err(|error| error.to_string())
                    .and_then(std::convert::identity);
                    let opened = result.is_ok();
                    tx.send(AppEvent::PlanReview(Event::Loaded {
                        instance,
                        key,
                        markdown: markdown.clone(),
                        result,
                    }));
                    if !opened {
                        return;
                    }
                    let result = match handle {
                        Some(handle) => tokio::select! {
                            () = lookup.cancelled() => return,
                            result = super::plan_review_selection::compare_with_predecessor(
                                backend_id, thread_id, selected, markdown, handle,
                            ) => result.map_err(|error| error.to_string()),
                        },
                        None => Err("Reconnect to compare plan revisions.".into()),
                    };
                    tx.send(AppEvent::PlanReview(Event::Compared { instance, result }));
                });
            }
            Event::Loaded {
                instance,
                key,
                markdown,
                result,
            } => {
                let current_thread = self.current_displayed_thread_id();
                let Some(Overlay::PlanReview(slot)) = &mut self.overlay else {
                    return Ok(());
                };
                if slot.instance != instance {
                    return Ok(());
                }
                if server.backend_id() != slot.backend || current_thread != Some(key.thread_id) {
                    self.close_transcript_overlay(tui);
                    return Ok(());
                }
                match result {
                    Ok(notes) => {
                        slot.phase = Phase::Ready(Box::new(ReviewView::new(
                            key,
                            markdown,
                            notes,
                            self.app_event_tx.clone(),
                        )));
                    }
                    Err(reason) => {
                        self.close_transcript_overlay(tui);
                        self.chat_widget.add_error_message(format!(
                            "Could not open saved plan notes: {reason}"
                        ));
                    }
                }
            }
            Event::Compared { instance, result } => {
                let current = self.current_displayed_thread_id();
                if let Some(Overlay::PlanReview(slot)) = &mut self.overlay
                    && slot.instance == instance
                    && slot.backend == server.backend_id()
                    && let Phase::Ready(view) = &mut slot.phase
                    && current == view.key().map(|key| key.thread_id)
                {
                    view.set_comparison(result, self.keymap.pager.clone());
                }
            }
            Event::Save { key, before, after } => {
                let Some(Overlay::PlanReview(slot)) = &self.overlay else {
                    return Ok(());
                };
                let Phase::Ready(view) = &slot.phase else {
                    return Ok(());
                };
                if view.key() != Some(&key) {
                    return Ok(());
                }
                let instance = slot.instance;
                let source = view.markdown().to_owned();
                let home = self.local_settings.codex_home.to_path_buf();
                let tx = self.app_event_tx.clone();
                tokio::spawn(async move {
                    let result = tokio::task::spawn_blocking(move || {
                        plan_review::save(&home, &key, &source, &before, &after)
                    })
                    .await
                    .map_err(|error| error.to_string())
                    .and_then(std::convert::identity);
                    tx.send(AppEvent::PlanReview(Event::Saved { instance, result }));
                });
            }
            Event::Saved { instance, result } => {
                if let Some(Overlay::PlanReview(slot)) = &mut self.overlay
                    && slot.instance == instance
                    && let Phase::Ready(view) = &mut slot.phase
                {
                    view.saved(result);
                } else if let Err(reason) = result {
                    self.chat_widget
                        .add_error_message(format!("Could not save plan notes: {reason}"));
                }
            }
            Event::Send {
                key,
                markdown,
                notes,
            } => {
                let current_thread = self.current_displayed_thread_id();
                let Some(Overlay::PlanReview(slot)) = &mut self.overlay else {
                    return Ok(());
                };
                let Phase::Ready(view) = &mut slot.phase else {
                    return Ok(());
                };
                if view.key() != Some(&key) || view.markdown() != markdown {
                    return Ok(());
                }
                let result = if self.reconnect.offline
                    || current_thread != Some(key.thread_id)
                    || slot.backend != server.backend_id()
                    || self.server_operations.navigation_pending()
                {
                    Err("Reconnect to the original conversation before sending. Your notes are saved.".into())
                } else {
                    plan_review::feedback(&markdown, &notes).and_then(|mut text| {
                        if self
                            .chat_widget
                            .current_completed_plan()
                            .is_none_or(|plan| plan.item_id != key.item_id)
                        {
                            text.push_str(
                                "\n\nThese notes refer to this earlier version of the plan:\n\n",
                            );
                            text.push_str(&markdown);
                        }
                        self.chat_widget.prepare_plan_feedback(key.thread_id, &text)
                    })
                };
                match result {
                    Err(reason) => view.send_failed(reason),
                    Ok(op) => {
                        self.close_transcript_overlay(tui);
                        self.dispatch_captured_user_turn(tui, server, key.thread_id, op)
                            .await?;
                    }
                }
            }
        }
        tui.frame_requester().schedule_frame();
        Ok(())
    }
}
