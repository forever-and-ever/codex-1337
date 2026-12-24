//! Side chats are discovered and validated on their owning backend.

use super::*;
use crate::chatwidget::ChatWidget;
use codex_app_server_protocol::SortDirection;
use codex_app_server_protocol::ThreadItemPayload;
use codex_app_server_protocol::ThreadItemsListResponse;
use futures::StreamExt;
use itertools::Itertools;
use std::borrow::Cow;
use std::collections::HashSet;

pub(crate) fn is_side_thread(thread: &Thread) -> bool {
    matches!(thread.thread_source.as_ref(), Some(ThreadSource::Feature(source)) if source == SIDE_CHAT_SOURCE)
}

#[derive(Debug)]
pub(crate) struct SideChat {
    pub(crate) id: ThreadId,
    pub(crate) name: Option<String>,
    pub(crate) preview: String,
}

impl From<ThreadId> for SideChat {
    fn from(id: ThreadId) -> Self {
        Self {
            id,
            name: None,
            preview: String::new(),
        }
    }
}

pub(crate) fn side_chat_prompt_preview(content: &[UserInput]) -> Option<Cow<'_, str>> {
    if crate::chatwidget::realtime_delegation_input(content).is_some() {
        return None;
    }
    let mut text = content.iter().filter_map(|input| {
        let UserInput::Text {
            text,
            text_elements,
        } = input
        else {
            return None;
        };
        fn first_line(text: &str) -> Option<&str> {
            codex_protocol::protocol::strip_user_message_prefix(text)
                .lines()
                .next()
                .map(str::trim)
        }
        let line = first_line(text)?;
        if line.contains("plugin://") {
            let (decoded, _) = crate::task_mentions::decode_mention_links(
                text,
                text_elements.iter().cloned().map(Into::into).collect(),
            );
            return Some(Cow::Owned(first_line(&decoded)?.to_owned()));
        }
        Some(Cow::Borrowed(line))
    });
    text.next().or_else(|| {
        let media = content.iter().find_map(|input| match input {
            UserInput::Image { .. } | UserInput::LocalImage { .. } => Some("[Image]"),
            UserInput::Audio { .. } | UserInput::LocalAudio { .. } => Some("[Audio]"),
            _ => None,
        })?;
        Some(Cow::Borrowed(media))
    })
}

pub(super) fn is_attached_thread_store_unsupported(err: &color_eyre::Report) -> bool {
    matches!(
        err.downcast_ref::<TypedRequestError>(),
        Some(TypedRequestError::Server { source, .. })
            if source.code == JSONRPC_METHOD_NOT_FOUND
                && source.message == "attached threads is not supported yet"
    )
}

impl AppServerSession {
    pub(crate) fn can_list_saved_side_chats(&self, parent: ThreadId) -> bool {
        self.history_support == ThreadHistorySupport::Paginated
            && self
                .history_pagination
                .get(&parent)
                .is_none_or(|state| state.history_mode == ThreadHistoryMode::Paginated)
    }

    fn attached_side_chat_query(parent: ThreadId) -> ThreadListParams {
        ThreadListParams {
            attached_to_thread_id: Some(parent.to_string()),
            include_attached_threads: false,
            current_account_only: true,
            archived: Some(false),
            model_providers: Some(Vec::new()),
            sort_direction: Some(SortDirection::Asc),
            use_state_db_only: true,
            cursor: None,
            limit: None,
            sort_key: None,
            source_kinds: None,
            section_id: None,
            project_id: None,
            cwd: None,
            parent_thread_id: None,
            ancestor_thread_id: None,
            search_term: None,
            originators: None,
            included_thread_ids: None,
            excluded_thread_ids: None,
        }
    }

    pub(crate) async fn saved_side_threads(&mut self, parent: ThreadId) -> Result<Vec<Thread>> {
        let query = Self::attached_side_chat_query(parent);
        let mut threads = self.list_attached_threads(query).await?;
        let parent = parent.to_string();
        threads.retain(|thread| {
            thread.attached_to_thread_id.as_ref() == Some(&parent)
                && thread.forked_from_id.as_ref() == Some(&parent)
                && is_side_thread(thread)
        });
        let unnamed = threads
            .iter()
            .filter(|thread| thread.name.is_none())
            .filter_map(|thread| ThreadId::from_string(&thread.id).ok())
            .collect();
        let mut previews = self.side_chat_prompts(unnamed, SortDirection::Asc).await;
        for thread in &mut threads {
            if let Some(preview) = previews.remove(&ThreadId::from_string(&thread.id)?) {
                thread.preview = preview;
            }
        }
        Ok(threads)
    }

    pub(crate) async fn list_saved_side_chats(
        &mut self,
        parent: ThreadId,
    ) -> Result<Vec<SideChat>> {
        Ok(self
            .saved_side_threads(parent)
            .await?
            .into_iter()
            .filter_map(|thread| {
                Some(SideChat {
                    id: ThreadId::from_string(&thread.id).ok()?,
                    name: thread.name,
                    preview: thread.preview,
                })
            })
            .collect())
    }

    /// Validate every saved sidebar attachment before the first destructive request.
    pub(super) async fn saved_side_chat_children(
        &mut self,
        parent: ThreadId,
    ) -> Result<Vec<ThreadId>> {
        if self.can_list_saved_side_chats(parent) {
            let mut query = Self::attached_side_chat_query(parent);
            // Parent lineage, not the mutable account picker, bounds deletion authority.
            query.current_account_only = false;
            // Resolve the complete list before deleting anything. Archived and partially
            // initialized side chats also block the app-server's parent delete.
            let mut attached = self.list_attached_threads(query.clone()).await?;
            query.archived = Some(true);
            attached.extend(self.list_attached_threads(query).await?);
            let mut children = HashSet::new();
            for thread in attached {
                let child = ThreadId::from_string(&thread.id)?;
                // The server checks the entire set, including source and owner, under
                // its deletion reservation. A remote path must never be opened locally.
                color_eyre::eyre::ensure!(
                    thread.attached_to_thread_id == Some(parent.to_string()),
                    "Attachment belongs to a different parent."
                );
                children.insert(child);
            }
            return Ok(children.into_iter().collect());
        }
        Ok(Vec::new())
    }

    async fn list_attached_threads(&mut self, mut query: ThreadListParams) -> Result<Vec<Thread>> {
        let mut threads = Vec::new();
        let mut seen = HashSet::new();
        let mut cursors = HashSet::new();
        loop {
            let page = match self.thread_list(query.clone()).await {
                Err(err) if is_attached_thread_store_unsupported(&err) => return Ok(Vec::new()),
                result => result?,
            };
            threads.extend(
                page.data
                    .into_iter()
                    .filter(|thread| seen.insert(thread.id.clone())),
            );
            let Some(cursor) = page.next_cursor else {
                return Ok(threads);
            };
            color_eyre::eyre::ensure!(
                cursors.insert(cursor.clone()),
                "Repeated side chat list cursor"
            );
            query.cursor = Some(cursor);
        }
    }

    pub(crate) async fn latest_side_chat_prompts(
        &self,
        ids: Vec<ThreadId>,
    ) -> HashMap<ThreadId, String> {
        self.side_chat_prompts(ids, SortDirection::Desc).await
    }

    async fn side_chat_prompts(
        &self,
        ids: Vec<ThreadId>,
        order: SortDirection,
    ) -> HashMap<ThreadId, String> {
        // Bound the number of paginated reads in flight when a tall chooser shows many chats.
        futures::stream::iter(ids)
            .map(|id| async move {
                let mut view = self.request_view();
                let prompt = view
                    .side_chat_prompt(id, order)
                    .await
                    .unwrap_or_else(|error| {
                        tracing::debug!(%id, %error, "failed to load side-chat prompt");
                        String::new()
                    });
                (id, prompt)
            })
            .buffer_unordered(4)
            .collect()
            .await
    }

    async fn side_chat_prompt(&mut self, id: ThreadId, order: SortDirection) -> Result<String> {
        // The summary preview can come from inherited model context. Item pages only contain
        // the child's visible history, including for chats saved by older clients.
        let mut cursor = None;
        let mut cursors = HashSet::new();
        loop {
            let mut params =
                thread_items_page_params(id, /*turn_id*/ None, cursor, /*limit*/ 16);
            params.sort_direction = Some(order);
            let request_id = self.next_request_id();
            let page: ThreadItemsListResponse = self
                .request_handle
                .request_typed(ClientRequest::ThreadItemsList { request_id, params })
                .await?;
            if let Some(prompt) = page
                .data
                .iter()
                .find_map(|entry| match &entry.item.payload {
                    ThreadItemPayload::UserMessage { content, .. } => match order {
                        SortDirection::Asc => side_chat_prompt_preview(content).map(String::from),
                        SortDirection::Desc => {
                            if crate::chatwidget::realtime_delegation_input(content).is_some() {
                                return None;
                            }
                            let mut prompt =
                                ChatWidget::user_message_display_from_inputs(content).message;
                            if prompt.trim().is_empty() {
                                prompt =
                                    content
                                        .iter()
                                        .find_map(|input| match input {
                                            UserInput::Image { .. }
                                            | UserInput::LocalImage { .. } => Some("[Image]"),
                                            UserInput::Audio { .. }
                                            | UserInput::LocalAudio { .. } => Some("[Audio]"),
                                            _ => None,
                                        })?
                                        .to_owned();
                            }
                            Some(
                                crate::history_cell::sanitize_user_text(prompt.into())
                                    .split_whitespace()
                                    .join(" "),
                            )
                        }
                    },
                    _ => None,
                })
            {
                return Ok(prompt);
            }
            let Some(next) = page.next_cursor else {
                return Ok(String::new());
            };
            color_eyre::eyre::ensure!(
                cursors.insert(next.clone()),
                "Repeated side chat item cursor"
            );
            cursor = Some(next);
        }
    }
}
