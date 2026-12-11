//! Background title suggestions for the editable rename prompt.

use super::App;
use super::thread_events::ThreadBufferedEvent;
use crate::app_event::AppEvent;
use crate::app_server_session::AppServerSession;
use crate::temporary_structured_request::TemporaryStructuredThreadOptions;
use crate::temporary_structured_request::TemporaryThreadKind;
use crate::temporary_structured_request::run_temporary_structured_turn;
use crate::temporary_structured_request::start_temporary_thread;
use crate::temporary_structured_request::unsubscribe_temporary_thread;
use codex_app_server_client::thread_title::THREAD_TITLE_MODEL;
use codex_app_server_client::thread_title::THREAD_TITLE_PROMPT_MAX_BYTES;
use codex_app_server_client::thread_title::extract_prompt_request_with_offset;
use codex_app_server_client::thread_title::recent_conversation_thread_title_prompt;
use codex_app_server_client::thread_title::thread_title_output_schema;
use codex_app_server_protocol::ServerNotification;
use codex_app_server_protocol::ThreadItemPayload;
use codex_app_server_protocol::Turn;
use codex_app_server_protocol::UserInput;
use codex_protocol::ThreadId;
use codex_protocol::models::MessagePhase;
use codex_protocol::openai_models::ReasoningEffort;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const THREAD_TITLE_RECENT_MESSAGES: usize = 8;

impl App {
    /// A saved name makes pending suggestions for that thread obsolete.
    pub(super) fn cancel_thread_name_suggestions(&mut self, thread_id: ThreadId) {
        self.pending_thread_name_suggestions
            .retain(|(id, _), cancellation| {
                if *id == thread_id {
                    cancellation.cancel();
                    false
                } else {
                    true
                }
            });
    }

    /// Start the suggestion without blocking the UI loop.
    fn generate_thread_name_suggestion(
        &mut self,
        app_server: &mut AppServerSession,
        thread_id: ThreadId,
        request_id: Uuid,
        conversation: &str,
    ) {
        let model = if self.chat_widget.config_ref().model_provider_id == "openai"
            && self.chat_widget.has_chatgpt_account()
            && self
                .chat_widget
                .model_catalog()
                .try_list_models()
                .is_ok_and(|models| models.iter().any(|model| model.model == THREAD_TITLE_MODEL))
        {
            THREAD_TITLE_MODEL.to_string()
        } else {
            self.chat_widget.current_model().to_string()
        };
        let Some((provider_id, model)) = crate::openrouter::title_route(
            &self.chat_widget.config_ref().model_provider_id,
            &model,
            THREAD_TITLE_MODEL,
            self.chat_widget.has_chatgpt_account(),
        ) else {
            return;
        };
        let provider_id = provider_id.to_owned();
        let model = model.to_owned();
        let std::collections::hash_map::Entry::Vacant(entry) = self
            .pending_thread_name_suggestions
            .entry((thread_id, request_id))
        else {
            return;
        };
        let cancellation = entry.insert(CancellationToken::new()).clone();
        let prompt = recent_conversation_thread_title_prompt(conversation);
        let request_handle = app_server.request_handle();
        let effort = (model == THREAD_TITLE_MODEL).then_some(ReasoningEffort::Low);
        let event_sender = self.backend_completion_sender(app_server.backend_id());
        let config = self.chat_widget.config_ref();
        let options = TemporaryStructuredThreadOptions {
            kind: TemporaryThreadKind::Title,
            model,
            model_provider: provider_id,
            cwd: config.cwd.display().to_string(),
            active_permission_profile: config
                .permissions
                .active_permission_profile()
                .map(|profile| profile.id),
        };

        tokio::spawn(async move {
            let result = start_temporary_thread(&request_handle, options)
                .await
                .map(|thread| thread.thread.id)
                .map_err(|error| error.to_string());

            event_sender.send(AppEvent::ThreadNameSuggestionStarted {
                cancellation,
                thread_id,
                request_id,
                prompt,
                effort,
                result,
            });
        });
    }

    /// Run the structured suggestion on the hidden thread.
    pub(super) fn on_thread_name_suggestion_started(
        &mut self,
        app_server: &mut AppServerSession,
        thread_id: ThreadId,
        request_id: Uuid,
        prompt: String,
        effort: Option<ReasoningEffort>,
        result: Result<String, String>,
        cancellation: CancellationToken,
    ) {
        if cancellation.is_cancelled() {
            if let Ok(temporary_thread_id) = result {
                let request_handle = app_server.request_handle();
                tokio::spawn(async move {
                    unsubscribe_temporary_thread(&request_handle, temporary_thread_id).await;
                });
            }
            return;
        }
        let temporary_thread_id = match result
            .and_then(|id| ThreadId::from_string(&id).map_err(|error| error.to_string()))
        {
            Ok(id) => id,
            Err(error) => {
                tracing::debug!(%error, "failed to start title-generation thread");
                self.pending_thread_name_suggestions
                    .remove(&(thread_id, request_id));
                self.chat_widget
                    .apply_thread_name_suggestion(thread_id, request_id, /*suggestion*/ None);
                return;
            }
        };

        let (sender, receiver) = mpsc::unbounded_channel();
        self.temporary_structured_requests
            .insert(temporary_thread_id, (TemporaryThreadKind::Title, sender));

        let request_handle = app_server.request_handle();
        let event_sender = self.backend_completion_sender(app_server.backend_id());
        tokio::spawn(async move {
            let result = run_temporary_structured_turn(
                request_handle,
                TemporaryThreadKind::Title.turn_params(
                    temporary_thread_id.to_string(),
                    prompt,
                    thread_title_output_schema(),
                    effort,
                ),
                receiver,
                cancellation.clone(),
            )
            .await
            .map_err(|error| error.to_string());

            event_sender.send(AppEvent::ThreadNameSuggestionFinished {
                cancellation,
                thread_id,
                temporary_thread_id,
                request_id,
                result,
            });
        });
    }

    /// Suggest a title from stored and live conversation items without persisting it.
    pub(super) async fn suggest_thread_name(
        &mut self,
        app_server: &mut AppServerSession,
        thread_id: ThreadId,
        request_id: Uuid,
    ) {
        if self.chat_widget.thread_id() != Some(thread_id) {
            return;
        }

        let Some(channel) = self.thread_event_channels.get(&thread_id) else {
            self.chat_widget
                .apply_thread_name_suggestion(thread_id, request_id, /*suggestion*/ None);
            return;
        };

        let conversation = {
            let store = channel.store.lock().await;
            let mut seen = std::collections::HashSet::new();

            recent_conversation_messages(
                store
                    .turns
                    .iter()
                    .flat_map(Turn::item_payloads)
                    .chain(store.buffer.iter().filter_map(|event| {
                        let ThreadBufferedEvent::Notification(notification) = event else {
                            return None;
                        };

                        let ServerNotification::ItemCompleted(notification) = notification.as_ref()
                        else {
                            return None;
                        };

                        Some(&notification.item.payload)
                    }))
                    .filter(|item| seen.insert(item.id().to_string())),
            )
        };

        let Some(conversation) = conversation else {
            self.chat_widget
                .apply_thread_name_suggestion(thread_id, request_id, /*suggestion*/ None);
            return;
        };

        self.generate_thread_name_suggestion(app_server, thread_id, request_id, &conversation);
    }
}

/// Format recent substantive messages chronologically without trusting their markup.
pub(super) fn recent_conversation_messages<'a, I>(items: I) -> Option<String>
where
    I: IntoIterator<Item = &'a ThreadItemPayload>,
    I::IntoIter: DoubleEndedIterator,
{
    let mut messages = items
        .into_iter()
        .rev()
        .filter_map(|item| match item {
            ThreadItemPayload::UserMessage { content, .. } => {
                let text = content
                    .iter()
                    .filter_map(|input| match input {
                        UserInput::Text { text, .. } => {
                            Some(extract_prompt_request_with_offset(text).0)
                        }
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n");

                (!text.trim().is_empty()).then_some(("user", text))
            }
            ThreadItemPayload::AgentMessage { text, phase, .. }
                if !matches!(phase, Some(MessagePhase::Commentary)) && !text.trim().is_empty() =>
            {
                Some(("assistant", text.clone()))
            }
            _ => None,
        })
        .take(THREAD_TITLE_RECENT_MESSAGES)
        .map(|(role, text)| {
            let escaped = text
                .trim()
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;");

            (role, escaped)
        })
        .collect::<Vec<_>>();

    if messages.is_empty() {
        return None;
    }

    messages.reverse();

    let conversation_bytes = THREAD_TITLE_PROMPT_MAX_BYTES
        .saturating_sub(recent_conversation_thread_title_prompt("").len());
    let markup_bytes = "<conversation>\n".len()
        + "\n</conversation>".len()
        + messages.len().saturating_sub(/*rhs*/ 1)
        + messages
            .iter()
            .map(|(role, _)| "<message role=\"\"></message>".len() + role.len())
            .sum::<usize>();
    let message_bytes = conversation_bytes.saturating_sub(markup_bytes) / messages.len();
    let content_bytes = messages.iter().map(|(_, text)| text.len()).sum::<usize>();
    let should_truncate = content_bytes > conversation_bytes.saturating_sub(markup_bytes);
    let messages = messages
        .into_iter()
        .map(|(role, mut text)| {
            if should_truncate && text.len() > message_bytes {
                let mut end = message_bytes;
                while !text.is_char_boundary(end) {
                    end -= 1;
                }
                if let Some(entity_start) = text[..end].rfind('&')
                    && !text[entity_start..end].contains(';')
                {
                    end = entity_start;
                }
                text.truncate(end);
            }

            format!("<message role=\"{role}\">{text}</message>")
        })
        .collect::<Vec<_>>();

    Some(format!(
        "<conversation>\n{}\n</conversation>",
        messages.join("\n")
    ))
}

#[cfg(test)]
#[path = "thread_title_tests.rs"]
mod tests;
