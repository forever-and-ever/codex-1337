use serde_json::Map;
use serde_json::Value;

use crate::ExecutionOutputMetadata;

/// The text `text` prints for an MCP result: its text blocks, or its structured content when it
/// has no blocks.
pub struct McpText {
    text: String,
    is_error: bool,
}

impl McpText {
    const FIELDS: [&'static str; 4] = ["content", "isError", "structuredContent", "_meta"];

    /// Whether a delivered tool result has the shape of an MCP result.
    pub fn shaped(result: &Value) -> bool {
        result.as_object().is_some_and(|fields| {
            fields.get("content").is_some_and(Value::is_array)
                && fields
                    .keys()
                    .all(|field| Self::FIELDS.contains(&field.as_str()))
        })
    }

    /// `None` when no single text stands for the result: a block without a type, a text block
    /// without text, or text that is not the serialization of its structured content.
    pub fn project(fields: &Map<String, Value>) -> Option<Self> {
        let blocks = fields.get("content")?.as_array()?;
        let mut text = String::new();
        for (index, block) in blocks.iter().enumerate() {
            let kind = block.get("type")?.as_str()?;
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            if kind == "text" {
                text.push_str(block.get("text")?.as_str()?);
            } else {
                // A block that is not text still shows where `image` or `audio` finds it.
                text.extend(["[content[", &index.to_string(), "]: ", kind, "]"]);
            }
        }
        match fields.get("structuredContent") {
            None | Some(Value::Null) => {}
            Some(structured) if blocks.is_empty() => text = structured.to_string(),
            Some(structured) => {
                if serde_json::from_str::<Value>(&text).ok().as_ref() != Some(structured) {
                    return None;
                }
            }
        }
        let is_error = match fields.get("isError") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(is_error)) => *is_error,
            Some(_) => return None,
        };
        Some(Self { text, is_error })
    }

    pub(crate) fn text(&self) -> &str {
        &self.text
    }

    /// Metadata asks for the whole result, which only its JSON holds.
    pub(crate) fn header(&self, metadata: ExecutionOutputMetadata) -> Option<String> {
        matches!(metadata, ExecutionOutputMetadata::Hidden).then(|| {
            match (self.is_error, self.text.is_empty()) {
                (true, _) => "Error",
                (false, true) => "Completed",
                (false, false) => "",
            }
            .to_string()
        })
    }

    pub(crate) fn is_quiet(&self) -> bool {
        !self.is_error && self.text.is_empty()
    }
}
