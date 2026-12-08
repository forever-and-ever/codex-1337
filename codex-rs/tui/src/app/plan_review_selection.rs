use std::collections::HashSet;

use codex_app_server_client::AppServerRequestHandle;
use codex_app_server_protocol::ClientRequest;
use codex_app_server_protocol::RequestId;
use codex_app_server_protocol::ThreadHistoryMode;
use codex_app_server_protocol::ThreadItemPayload;
use codex_app_server_protocol::ThreadItemsListResponse;
use codex_app_server_protocol::ThreadReadParams;
use codex_app_server_protocol::ThreadReadResponse;
use codex_protocol::ThreadId;
use color_eyre::eyre::Result;
use color_eyre::eyre::ensure;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::App;
use crate::app_event::AppEvent;
use crate::app_server_session::AppServerSession;
use crate::app_server_session::HISTORY_ITEM_PAGE_LIMIT;
use crate::app_server_session::session_preparation::RequestPolicy;
use crate::app_server_session::session_preparation::read_thread;
use crate::app_server_session::session_preparation::request;
use crate::app_server_session::thread_items_page_params;
use crate::backend_id::BackendId;
use crate::bottom_pane::SelectionItem;
use crate::bottom_pane::SelectionViewParams;
use crate::bottom_pane::popup_consts::picker_hint_line_for_keymap;
use crate::chatwidget::plan_review_entry::CompletedPlan;
use crate::history_cell::sanitize_user_text;
use crate::plan_review::Event;
use crate::tui::Tui;

const LOADING: &str = "plan-review-loading";
const TITLE: &str = "Choose a plan to annotate";

#[derive(Clone)]
struct Search {
    backend_id: BackendId,
    thread_id: ThreadId,
    after: Option<String>,
}

pub(crate) struct Selection(SelectionStep);

enum SelectionStep {
    Browse(Search),
    Loaded {
        search: Search,
        cancellation: CancellationToken,
        page: Result<Page>,
    },
}

struct CancelLookup(CancellationToken);

impl Drop for CancelLookup {
    fn drop(&mut self) {
        self.cancel();
    }
}

struct Page {
    plans: Vec<CompletedPlan>,
    older: Option<String>,
}

impl Search {
    fn is_displayed(&self, app: &App, server: &AppServerSession) -> bool {
        self.backend_id == server.backend_id()
            && app.current_displayed_thread_id() == Some(self.thread_id)
            && app.chat_widget.plan_review_origin() == Some((self.backend_id, self.thread_id))
    }

    async fn load(&self, handle: &AppServerRequestHandle) -> Result<Page> {
        let policy = RequestPolicy::Interactive;
        if self.after.is_none() {
            let thread = read_thread(policy, handle, self.thread_id).await?;
            ensure!(
                thread.id == self.thread_id.to_string(),
                "plan history returned a different conversation"
            );
            if thread.history_mode == ThreadHistoryMode::Legacy {
                let response: ThreadReadResponse = request(
                    policy,
                    handle,
                    ClientRequest::ThreadRead {
                        request_id: request_id(),
                        params: ThreadReadParams {
                            thread_id: self.thread_id.to_string(),
                            include_turns: true,
                        },
                    },
                )
                .await?;
                ensure!(
                    response.thread.id == thread.id,
                    "plan history returned a different conversation"
                );
                return Ok(Page {
                    plans: completed_plans(
                        response
                            .thread
                            .turns
                            .into_iter()
                            .rev()
                            .flat_map(|turn| turn.items.into_iter().rev())
                            .map(|item| item.payload),
                    ),
                    older: None,
                });
            }
        }
        let page: ThreadItemsListResponse = request(
            policy,
            handle,
            ClientRequest::ThreadItemsList {
                request_id: request_id(),
                params: thread_items_page_params(
                    self.thread_id,
                    None,
                    self.after.clone(),
                    HISTORY_ITEM_PAGE_LIMIT,
                ),
            },
        )
        .await?;
        ensure!(
            page.next_cursor.is_none() || page.next_cursor != self.after,
            "plan history cursor did not advance"
        );
        Ok(Page {
            plans: completed_plans(page.data.into_iter().map(|item| item.item.payload)),
            older: page.next_cursor,
        })
    }
}

fn request_id() -> RequestId {
    RequestId::String(format!("plan-review-{}", Uuid::new_v4()))
}

fn completed_plans(items: impl IntoIterator<Item = ThreadItemPayload>) -> Vec<CompletedPlan> {
    let mut seen = HashSet::new();
    items
        .into_iter()
        .filter_map(|item| match item {
            ThreadItemPayload::Plan { id, text }
                if !text.trim().is_empty() && seen.insert(id.clone()) =>
            {
                Some(CompletedPlan {
                    item_id: id,
                    markdown: text,
                })
            }
            _ => None,
        })
        .collect()
}

/// Pages are newest first. Pass over newer revisions until this exact item, then
/// take the next distinct completed body, including across a page boundary.
pub(super) async fn compare_with_predecessor(
    backend_id: BackendId,
    thread_id: ThreadId,
    item_id: String,
    current: String,
    handle: AppServerRequestHandle,
) -> Result<Option<crate::plan_diff::PlanDiff>> {
    let mut search = Search {
        backend_id,
        thread_id,
        after: None,
    };
    let mut seen_cursors = HashSet::new();
    let mut found = false;
    loop {
        let page = search.load(&handle).await?;
        if let Some(previous) = preceding_body(&item_id, &current, &mut found, page.plans)? {
            return Ok(Some(
                tokio::task::spawn_blocking(move || {
                    crate::plan_diff::PlanDiff::between(&previous, &current)
                })
                .await?,
            ));
        }
        let Some(next) = page.older else {
            ensure!(
                found,
                "selected revision was not found in this conversation"
            );
            return Ok(None);
        };
        ensure!(
            seen_cursors.insert(next.clone()),
            "plan history cursor repeated"
        );
        search.after = Some(next);
    }
}

fn preceding_body(
    selected: &str,
    current: &str,
    found: &mut bool,
    page: Vec<CompletedPlan>,
) -> Result<Option<String>> {
    for plan in page {
        if plan.item_id == selected {
            ensure!(
                plan.markdown == current,
                "saved plan text does not match this revision"
            );
            *found = true;
        } else if *found {
            return Ok(Some(plan.markdown));
        }
    }
    Ok(None)
}

fn plan_title(markdown: &str) -> String {
    sanitize_user_text(markdown.into())
        .lines()
        .map(|line| line.trim().trim_start_matches('#').trim())
        .find(|line| !line.is_empty())
        .unwrap_or("Proposed plan")
        .chars()
        .filter(|character| !character.is_control())
        .take(120)
        .collect()
}

impl App {
    pub(super) fn select_plan_for_review(
        &mut self,
        _tui: &mut Tui,
        server: &AppServerSession,
        backend_id: BackendId,
        thread_id: ThreadId,
    ) {
        let search = Search {
            backend_id,
            thread_id,
            after: None,
        };
        if !self.can_show_plan_choices(server, &search) {
            return;
        }
        if let Some(plan) = self.chat_widget.current_completed_plan().cloned() {
            let browse = (!self.reconnect.offline).then(|| search.clone());
            self.show_plan_review_choices(&search, vec![plan], browse);
        } else {
            self.search_plan_history(server, search);
        }
    }

    fn can_show_plan_choices(&self, server: &AppServerSession, search: &Search) -> bool {
        search.is_displayed(self, server)
            && self.overlay.is_none()
            && self.chat_widget.no_modal_or_popup_active()
    }

    fn search_plan_history(&mut self, server: &AppServerSession, search: Search) {
        if !self.can_show_plan_choices(server, &search) {
            return;
        }
        if self.reconnect.offline {
            self.chat_widget
                .add_info_message("Reconnect to browse completed plans.".into(), None);
            return;
        }
        let cancellation = CancellationToken::new();
        let lease = CancelLookup(cancellation.clone());
        self.chat_widget.show_selection_view(SelectionViewParams {
            view_id: Some(LOADING),
            title: Some(TITLE.into()),
            items: vec![SelectionItem {
                name: "Loading plans…".into(),
                is_disabled: true,
                ..Default::default()
            }],
            on_cancel: Some(Box::new(move |_| lease.cancel())),
            ..SelectionViewParams::picker()
        });
        let tx = self.app_event_tx.clone();
        let handle = server.request_handle();
        tokio::spawn(async move {
            let page = tokio::select! {
                () = cancellation.cancelled() => return,
                result = search.load(&handle) => result,
            };
            tx.send(AppEvent::PlanReview(Event::Selection(Selection(
                SelectionStep::Loaded {
                    search,
                    cancellation,
                    page,
                },
            ))));
        });
    }

    pub(super) fn finish_plan_review_selection(
        &mut self,
        _tui: &mut Tui,
        server: &AppServerSession,
        Selection(step): Selection,
    ) {
        let SelectionStep::Loaded {
            search,
            cancellation,
            page,
        } = step
        else {
            if let SelectionStep::Browse(search) = step {
                self.search_plan_history(server, search);
            }
            return;
        };
        if cancellation.is_cancelled() {
            return;
        }
        let visible = search.is_displayed(self, server)
            && self.overlay.is_none()
            && self.chat_widget.active_view_is(LOADING);
        self.chat_widget.dismiss_bottom_pane_view(LOADING);
        if !visible {
            return;
        }

        let page = match page {
            Ok(page) => page,
            Err(error) => {
                self.chat_widget
                    .add_error_message(format!("Could not load plan history: {error}"));
                return;
            }
        };
        if page.plans.is_empty() && page.older.is_none() {
            let message = if search.after.is_some() {
                "No more completed plans."
            } else {
                "There are no completed plans in this conversation."
            };
            self.chat_widget.add_info_message(message.into(), None);
            return;
        }
        let browse = page.older.map(|cursor| Search {
            after: Some(cursor),
            ..search.clone()
        });
        self.show_plan_review_choices(&search, page.plans, browse);
    }

    fn show_plan_review_choices(
        &mut self,
        search: &Search,
        plans: Vec<CompletedPlan>,
        browse: Option<Search>,
    ) {
        let mut items = plans
            .into_iter()
            .map(|plan| SelectionItem {
                name: plan_title(&plan.markdown),
                actions: vec![plan.open_action(search.backend_id, search.thread_id)],
                dismiss_on_select: true,
                ..Default::default()
            })
            .collect::<Vec<_>>();
        if let Some(browse) = browse {
            items.push(SelectionItem {
                name: if browse.after.is_some() {
                    "Search older history"
                } else {
                    "Browse plan history"
                }
                .into(),
                actions: vec![Box::new(move |tx| {
                    tx.send(AppEvent::PlanReview(Event::Selection(Selection(
                        SelectionStep::Browse(browse.clone()),
                    ))));
                })],
                dismiss_on_select: true,
                ..Default::default()
            });
        }
        self.chat_widget.show_selection_view(SelectionViewParams {
            title: Some(TITLE.into()),
            allow_input_when_disconnected: true,
            items,
            footer_hint: Some(picker_hint_line_for_keymap(&self.keymap.list)),
            ..SelectionViewParams::picker()
        });
    }
}

impl CancelLookup {
    fn cancel(&self) {
        self.0.cancel();
    }
}

#[cfg(test)]
mod revision_tests {
    use super::*;

    #[tokio::test]
    async fn cold_review_reads_the_previous_complete_plan_without_resuming_the_thread() -> Result<()>
    {
        use crate::legacy_core::config::ConfigBuilder;
        use serde_json::json;
        use std::io::Write;
        let home = tempfile::tempdir()?;
        let stamp = "2025-01-02T10-00-00";
        let at = "2025-01-02T10:00:00Z";
        let id = app_test_support::create_fake_paginated_rollout(
            home.path(),
            stamp,
            at,
            "Review this plan",
            Some("openai"),
            None,
        )
        .map_err(|err| color_eyre::eyre::eyre!(err.to_string()))?;
        let path = app_test_support::rollout_path(home.path(), stamp, &id);
        let mut ordinal = std::fs::read_to_string(&path)?.lines().count();
        let mut file = std::fs::OpenOptions::new().append(true).open(path)?;
        let mut event = |payload: serde_json::Value| -> std::io::Result<()> {
            writeln!(
                file,
                "{}",
                json!({"timestamp": at, "type": "event_msg", "ordinal": ordinal, "payload": payload})
            )?;
            ordinal += 1;
            Ok(())
        };
        for (plan_id, text) in [("p1", "First"), ("p2", "Second"), ("p3", "Third")] {
            event(json!({"type":"task_started","turn_id":plan_id,"model_context_window":null}))?;
            event(
                json!({"type":"item_completed","thread_id":id,"turn_id":plan_id,"item":{"type":"Plan","id":plan_id,"text":text}}),
            )?;
            event(json!({"type":"task_complete","turn_id":plan_id,"last_agent_message":null}))?;
        }
        let config = ConfigBuilder::default()
            .codex_home(home.path().to_path_buf())
            .build()
            .await?;
        let server = Box::pin(crate::start_embedded_app_server_for_picker(&config)).await?;
        let compare = |item: &str, body: &str| {
            compare_with_predecessor(
                server.backend_id(),
                ThreadId::from_string(&id).expect("fixture thread"),
                item.into(),
                body.into(),
                server.request_handle(),
            )
        };
        let diff = compare("p3", "Third").await?.expect("prior revision");
        assert!(diff.lines().any(|line| line.to_string() == "− Second"));
        assert!(diff.lines().any(|line| line.to_string() == "+ Third"));
        assert!(compare("p1", "First").await?.is_none());
        server.shutdown().await?;
        Ok(())
    }

    #[test]
    fn comparison_crosses_history_pages_without_using_a_newer_or_duplicate_plan() -> Result<()> {
        let plan = |id: &str, body: &str| CompletedPlan {
            item_id: id.into(),
            markdown: body.into(),
        };
        let mut found = false;
        let selected = "A policy\nKeep as written\nDeploy locally.";
        let prior = "A policy\nKeep as written\nDeploy globally.";
        assert!(preceding_body("3", selected, &mut found, vec![plan("4", "newer")])?.is_none());
        assert!(preceding_body("3", selected, &mut found, vec![plan("3", selected)])?.is_none());
        let before = preceding_body(
            "3",
            selected,
            &mut found,
            vec![
                plan("3", selected),
                plan("2", prior),
                plan("1", "other draft"),
            ],
        )?;
        assert_eq!(before.as_deref(), Some(prior));
        assert!(preceding_body("3", selected, &mut false, vec![plan("3", "wrong body")]).is_err());
        Ok(())
    }
}
