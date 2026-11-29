//! One server-owned callback for the first committed text in a newly enrolled chat.
//! The thread identity prevents inherited extension data from claiming a parent's name.

use codex_extension_api::ExtensionData;
use codex_protocol::ThreadId;
use codex_protocol::user_input::UserInput;

pub struct FirstPromptTitle {
    owner: ThreadId,
    schedule: Box<dyn Fn(String) + Send + Sync>,
}

impl FirstPromptTitle {
    pub fn new(owner: ThreadId, schedule: impl Fn(String) + Send + Sync + 'static) -> Self {
        Self {
            owner,
            schedule: Box::new(schedule),
        }
    }

    pub(crate) fn commit(data: &ExtensionData, id: ThreadId, input: &[UserInput]) {
        if data.get::<Self>().is_none_or(|seed| seed.owner != id) {
            return;
        }
        let Some(source) =
            crate::thread_title::thread_title_text(input.iter().filter_map(|item| match item {
                UserInput::Text { text, .. } => Some(text.as_str()),
                _ => None,
            }))
        else {
            return;
        };
        if let Some(seed) = data.remove::<Self>() {
            (seed.schedule)(source);
        }
    }
}
