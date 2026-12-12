use super::Session;
use super::session::SessionConfiguration;

impl Session {
    /// Only switches that change the prefix's identity invalidate it; other settings append
    /// context to the next request and keep the cached prefix.
    pub(super) fn observe_prompt_cache_settings(
        &self,
        previous: &SessionConfiguration,
        next: &SessionConfiguration,
    ) {
        let (previous_mode, next_mode) = (
            &previous.step_settings.collaboration_mode,
            &next.step_settings.collaboration_mode,
        );
        if previous_mode.model() != next_mode.model()
            || previous_mode.reasoning_effort() != next_mode.reasoning_effort()
            || previous.provider.info() != next.provider.info()
        {
            self.services.model_client.invalidate_prompt_cache();
        }
    }
}
