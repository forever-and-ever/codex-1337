//! Keep saved asides out of discovery, ranking and the recent-task budget.
//! Expansion is a single, cancellable read against the selected backend.

use super::AgentsOverviewThread;
use super::App;
use super::AppServerSession;
use super::Completion;
use super::REQUEST_TIMEOUT;
use crate::app::agents_overview_view::AgentsOverviewGroup;
use crate::app::agents_overview_view::AgentsOverviewRow;
use crate::app::agents_overview_view::StopAvailability;
use crate::app_event::AppEvent;
use codex_app_server_protocol::Thread;
use codex_protocol::ThreadId;
use tokio::time::timeout;
use tokio_util::task::AbortOnDropHandle;
use uuid::Uuid;

pub(super) enum Expansion {
    Loading {
        id: Uuid,
        _task: AbortOnDropHandle<()>,
    },
    Ready(Vec<Thread>),
}

pub(super) struct SideChats {
    pub(super) parent: AgentsOverviewThread,
    pub(super) expansion: Expansion,
}

impl App {
    pub(in crate::app) fn toggle_browser_sides(
        &mut self,
        server: &AppServerSession,
        key: AgentsOverviewThread,
    ) {
        let actions = &mut self.agents_overview.browser_actions;
        if let Some(open) = actions.sides.take()
            && (open.parent == key
                || (key.backend == open.parent.backend
                    && matches!(open.expansion, Expansion::Ready(ref threads) if threads.iter().any(|row| row.id == key.thread_id.to_string()))))
        {
            self.agents_overview.selection_after_removal = Some(open.parent);
            self.publish_browser_thread_action();
            self.repaint_agents_overview();
            return;
        }
        let source = match self.browser_action_source(server, key) {
            Ok(source) => source,
            Err(error) => {
                self.add_agents_overview_error(format!("Could not load side chats: {error:#}"));
                return;
            }
        };
        let tx = self.app_event_tx.clone();
        let id = Uuid::new_v4();
        let task = tokio::spawn(async move {
            let result = match timeout(REQUEST_TIMEOUT, async {
                source
                    .connect(key)
                    .await?
                    .saved_side_threads(key.thread_id)
                    .await
            })
            .await
            {
                Ok(result) => result.map_err(|error| format!("{error:#}")),
                Err(_) => Err("The server did not reply in time.".into()),
            };
            tx.send(AppEvent::BrowserThreadActionFinished(Completion::Sides {
                id,
                result,
            }));
        });
        self.agents_overview.browser_actions.sides = Some(SideChats {
            parent: key,
            expansion: Expansion::Loading {
                id,
                _task: AbortOnDropHandle::new(task),
            },
        });
        self.publish_browser_thread_action();
        self.repaint_agents_overview();
    }

    pub(super) fn finish_browser_sides(&mut self, id: Uuid, result: Result<Vec<Thread>, String>) {
        let selected = self.browser_thread_selected();
        let pending = &mut self.agents_overview.browser_actions.sides;
        let Some(SideChats { expansion, parent }) = pending.as_mut() else {
            return;
        };
        if !matches!(expansion, Expansion::Loading {id: request, ..} if *request == id) {
            return;
        }
        match result {
            Ok(mut rows) => {
                rows.sort_by_key(|thread| std::cmp::Reverse(thread.updated_at));
                *expansion = Expansion::Ready(rows);
            }
            Err(error) => {
                let current = selected == Some(*parent);
                *pending = None;
                if current {
                    self.add_agents_overview_error(format!("Could not load side chats: {error}"));
                }
            }
        }
        self.publish_browser_thread_action();
        self.repaint_agents_overview();
    }

    pub(in crate::app) fn project_browser_sides(&self, rows: &mut Vec<AgentsOverviewRow>) {
        let Some(SideChats {
            parent,
            expansion: Expansion::Ready(children),
        }) = &self.agents_overview.browser_actions.sides
        else {
            return;
        };
        let Some(root) = rows.iter().find(|row| row.key == *parent) else {
            return;
        };
        let stale = root.stale;
        let badge = root.badge.clone();
        for thread in children {
            let Ok(thread_id) = ThreadId::from_string(&thread.id) else {
                continue;
            };
            let key = AgentsOverviewThread {
                backend: parent.backend,
                thread_id,
            };
            rows.push(AgentsOverviewRow {
                search_id: None,
                thread: thread.clone(),
                key,
                group: AgentsOverviewGroup::for_thread(thread),
                badge: badge.clone(),
                mark: None,
                stale,
                stop: StopAvailability::Unavailable,
                is_current: key.backend == self.agents_overview_owner()
                    && self.current_displayed_thread_id() == Some(thread_id),
                unread: false,
                details: crate::app::agents_overview_details::AgentsOverviewDetails::default(),
                directory_receipt: None,
                has_voice: false,
            });
        }
    }
}
