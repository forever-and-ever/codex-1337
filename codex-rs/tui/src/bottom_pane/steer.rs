use crate::key_hint::ShortcutHint;
use ratatui::style::Stylize;
use ratatui::text::Line;

pub(crate) enum SteerPreview {
    Interruptible(String),
    Compacting(String),
}

impl SteerPreview {
    pub(super) fn row(&self, binding: Option<ShortcutHint>) -> (Line<'static>, &str) {
        match self {
            Self::Compacting(text) => ("Message waiting for compaction".into(), text),
            Self::Interruptible(text) => {
                let mut header = vec!["Message to be submitted after next tool call".into()];
                if let Some(binding) = binding {
                    header.push(" (press ".dim());
                    header.extend(binding.spans());
                    header.push(" to interrupt and send immediately)".dim());
                }
                (header.into(), text)
            }
        }
    }
}
