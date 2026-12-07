//! A recourse rewrite is prepared here, then admitted only by the app's verified fork continuation.

use super::super::AppCommand;
use super::super::ChatWidget;
use super::super::UserMessageSource;

impl ChatWidget {
    pub(crate) fn prepare_safety_recourse_rewrite(&mut self, prompt: &str) -> Option<AppCommand> {
        self.prepare_scoped_prompt(prompt, UserMessageSource::SafetyRecourse)
    }
}
