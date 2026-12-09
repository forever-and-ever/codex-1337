//! Async answers use the desktop's existing reply envelope and stable question identity.
//! Model-authored framing is bounded; oversized identities use the previous plain-text format.

use super::ContextualUserFragment;
use codex_protocol::models::ContentItem;
use codex_protocol::models::ContentItemKind;
use codex_protocol::models::input_text;

struct Answer<'a> {
    question_item_id: Option<&'a str>,
    question: String,
    answer: &'a str,
}

impl<'a> Answer<'a> {
    fn new(id: &'a str, question: &str, answer: &'a str) -> Self {
        let end = question.floor_char_boundary(question.len().min(512));
        Self {
            question_item_id: (id.len() <= 512).then_some(id),
            question: question[..end].replace(['\n', '\r'], " "),
            answer,
        }
    }
}

/// One user reply, with bounded model-authored framing for each explicit answer.
pub struct AnsweredQuestion<'a>(Vec<Answer<'a>>);

impl<'a> AnsweredQuestion<'a> {
    pub fn new(id: &'a str, question: &str, answer: &'a str) -> Self {
        Self(vec![Answer::new(id, question, answer)])
    }

    pub fn push(&mut self, id: &'a str, question: &str, answer: &'a str) {
        self.0.push(Answer::new(id, question, answer));
    }

    fn addressed(&self) -> bool {
        self.0.iter().all(|entry| entry.question_item_id.is_some())
    }
}

impl ContextualUserFragment for AnsweredQuestion<'_> {
    fn content_kind(&self) -> ContentItemKind {
        ContentItemKind("user.answered_question".into())
    }
    fn role(&self) -> &'static str {
        "user"
    }
    fn markers(&self) -> (&'static str, &'static str) {
        if self.addressed() {
            Self::type_markers()
        } else {
            ("", "")
        }
    }
    fn type_markers() -> (&'static str, &'static str) {
        (
            "<send_user_message_question_reply>",
            "</send_user_message_question_reply>",
        )
    }
    fn body(&self) -> ContentItem {
        if !self.addressed() {
            return input_text(
                self.0
                    .iter()
                    .map(|entry| format!("> {}\n\n{}", entry.question, entry.answer))
                    .collect::<Vec<_>>()
                    .join("\n\n"),
            );
        }
        let replies = serde_json::Value::Array(self.0.iter().map(|entry| serde_json::json!({
            "answer": entry.answer, "question": entry.question, "questionItemId": entry.question_item_id,
        })).collect());
        input_text(format!("\n{replies}\n"))
    }
}

#[cfg(test)]
#[path = "answered_question_tests.rs"]
mod tests;
