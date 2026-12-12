//! Keep a blocking question exchange readable before and after the exact tool return arrives.
use super::HistoryCell;
use super::RequestUserInputResultCell;
use super::ToolOutputCell;
use super::ToolOutputGroup;
use crate::history_cell::activity_parts::ActivityParts;
use crate::history_cell::activity_parts::FoldState;
use crate::history_cell::output_provenance::OutputMode;
use crate::transcript_view::EntryKind;
use crate::transcript_view::FeedEntry;
use codex_app_server_protocol::ToolRequestUserInputOption;
use codex_app_server_protocol::ToolRequestUserInputQuestion;
use codex_app_server_protocol::ToolRequestUserInputResponse;
use codex_protocol::items::AsyncUserInputQuestion;
use codex_protocol::models::FunctionCallOutputBody;
use codex_protocol::models::FunctionCallOutputContentItem;
use codex_protocol::tool_input::ToolInput;
use ratatui::text::Line;
use serde::Deserialize;
use std::sync::Arc;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ask {
    blocking: bool,
    questions: Vec<AsyncUserInputQuestion>,
}

impl RequestUserInputResultCell {
    pub(crate) fn in_cell(cell: &dyn HistoryCell) -> Option<&Self> {
        let owner = if let Some(group) = cell.as_any().downcast_ref::<ToolOutputGroup>() {
            group.members.first()?.as_ref()
        } else {
            cell
        };
        owner.as_any().downcast_ref()
    }

    pub(crate) fn output_id(cell: &dyn HistoryCell) -> Option<&str> {
        let output = cell.as_any().downcast_ref::<ToolOutputCell>()?;
        (output.name().is_default_namespace() && output.name().name == "request_user_input")
            .then(|| output.outer_call_id())
            .flatten()
    }

    /// Older clients and other windows have no local editor receipt. Only pair the exact
    /// captured call and result. Unknown schemas (including legacy secret questions) stay raw.
    pub(crate) fn from_capture(
        input: &ToolInput,
        cell: &Arc<dyn HistoryCell>,
    ) -> Option<Arc<dyn HistoryCell>> {
        if Self::output_id(cell.as_ref())? != input.call_id
            || !input.name.is_default_namespace()
            || input.name.name != "request_user_input"
        {
            return None;
        }
        let ask: Ask = serde_json::from_str(input.payload.text()).ok()?;
        if !ask.blocking || ask.questions.is_empty() {
            return None;
        }
        let output = cell.as_any().downcast_ref::<ToolOutputCell>()?;
        let text = match output.captured_output() {
            FunctionCallOutputBody::Text(text) => text,
            FunctionCallOutputBody::ContentItems(items) => {
                let [FunctionCallOutputContentItem::InputText { text }] = items.as_slice() else {
                    return None;
                };
                text
            }
        };
        let response: ToolRequestUserInputResponse = serde_json::from_str(text).ok()?;
        let receipt = Self {
            call_id: Some(input.call_id.clone()),
            questions: ask
                .questions
                .into_iter()
                .enumerate()
                .map(|(i, q)| ToolRequestUserInputQuestion {
                    id: format!("q{}", i + 1),
                    question: q.title,
                    header: String::new(),
                    is_other: true,
                    is_secret: false,
                    options: q.options.map(|options| {
                        options
                            .into_iter()
                            .map(|label| ToolRequestUserInputOption {
                                label,
                                description: String::new(),
                            })
                            .collect()
                    }),
                })
                .collect(),
            answers: response.answers,
            interrupted: false,
        };
        Some(ToolOutputGroup::from_cells([
            Arc::new(receipt) as Arc<dyn HistoryCell>,
            Arc::clone(cell),
        ]))
    }
}

impl FeedEntry for RequestUserInputResultCell {
    fn feed_kind(&self) -> EntryKind {
        EntryKind::Questions
    }
    fn feed_id(&self) -> String {
        self.call_id.as_ref().map_or_else(
            || format!("questions:{self:p}"),
            |id| format!("questions:{id}"),
        )
    }
    fn feed_title(&self) -> Line<'static> {
        self.heading(false)
    }
    fn feed_body(&self, width: u16, _: &FoldState, _: OutputMode) -> ActivityParts {
        ActivityParts {
            lines: self.body(width),
            ..ActivityParts::default()
        }
    }
}
