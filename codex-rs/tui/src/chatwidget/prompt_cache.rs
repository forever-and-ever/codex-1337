use super::ChatWidget;
use super::Duration;
use super::format_tokens_compact;
use codex_app_server_protocol::PromptCacheEstimate;
use codex_app_server_protocol::ThreadPromptCacheMissedNotification;
use codex_app_server_protocol::ThreadPromptCacheUpdatedNotification;

impl ChatWidget {
    pub(super) fn on_prompt_cache_updated(
        &mut self,
        update: &ThreadPromptCacheUpdatedNotification,
    ) {
        self.prompt_cache = update.estimate;
        // The snowflake appears at expiry without the server saying so.
        if let PromptCacheEstimate::Warm { expires_at } = update.estimate
            && let Ok(remaining) = u64::try_from(expires_at - chrono::Utc::now().timestamp())
        {
            self.frame_requester
                .schedule_frame_in(Duration::from_secs(remaining.saturating_add(1)));
        }
        self.request_redraw();
    }

    pub(super) fn on_prompt_cache_missed(&mut self, missed: &ThreadPromptCacheMissedNotification) {
        let tokens = format_tokens_compact(missed.rewritten_tokens);
        self.add_warning_message(format!("Cache missed: rewrote {tokens} tokens."));
    }
}
