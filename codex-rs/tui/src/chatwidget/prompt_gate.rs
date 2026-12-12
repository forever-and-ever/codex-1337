use super::ChatWidget;
use crate::bottom_pane::PromptGate;

impl ChatWidget {
    pub(crate) fn protected_prompt(&mut self) -> Option<&mut PromptGate> {
        self.bottom_pane.protected_prompt()
    }
}
