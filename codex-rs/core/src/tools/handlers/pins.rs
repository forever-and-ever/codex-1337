use codex_protocol::pins::MAX_COLUMNS;
use codex_protocol::pins::MAX_KEY_BYTES;
use codex_protocol::pins::MAX_LINES;
use codex_protocol::pins::MAX_PINS;
use codex_protocol::pins::MAX_TEXT_BYTES;
use codex_tools::FunctionCallError;
use codex_tools::JsonSchema;
use codex_tools::JsonToolOutput;
use codex_tools::ResponsesApiTool;
use codex_tools::ToolExecutor;
use codex_tools::ToolExecutorFuture;
use codex_tools::ToolExposure;
use codex_tools::ToolName;
use codex_tools::ToolSpec;
use serde::Deserialize;
use serde_json::json;
use std::collections::BTreeMap;

use crate::tools::context::ToolInvocation;
use crate::tools::context::ToolPayload;
use crate::tools::registry::CoreToolRuntime;
use crate::tools::registry::ToolRegistry;

pub(crate) fn register(registry: &mut ToolRegistry, nested_only: bool) {
    let exposure = if crate::host_files::active() {
        ToolExposure::DirectModelOnly
    } else if nested_only {
        ToolExposure::CodeModeOnly
    } else {
        ToolExposure::Deferred
    };
    registry.add_with_exposure(PinTool::Set, exposure);
    registry.add_with_exposure(PinTool::List, exposure);
}

#[derive(Clone, Copy)]
enum PinTool {
    Set,
    List,
}

impl PinTool {
    const fn name(self) -> &'static str {
        match self {
            Self::Set => "set_pin",
            Self::List => "list_pins",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetPin {
    key: String,
    text: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListPins {}

impl ToolExecutor<ToolInvocation> for PinTool {
    fn tool_name(&self) -> ToolName {
        ToolName::plain(self.name())
    }

    fn spec(&self) -> ToolSpec {
        let (description, fields, required, output) = match self {
            Self::Set => (
                "Set or delete a text pin displayed to the user in this thread.",
                BTreeMap::from([
                    (
                        "key".to_string(),
                        JsonSchema::string(Some(format!(
                            "Case-sensitive key: 1–{MAX_KEY_BYTES} ASCII letters, digits, underscores or hyphens. At most {MAX_PINS} pins."
                        ))),
                    ),
                    (
                        "text".to_string(),
                        JsonSchema::string(Some(format!(
                            "Empty deletes the pin. Inline Markdown supports emphasis, bold, code and [label](https://…) web links. At most {MAX_LINES} LF-separated lines of {MAX_COLUMNS} rendered terminal columns; {MAX_TEXT_BYTES} UTF-8 bytes total including markup. Controls are rejected."
                        ))),
                    ),
                ]),
                vec!["key".into(), "text".into()],
                json!({
                    "type": "object",
                    "properties": {
                        "revision": {"type": "integer", "description": "Current pin board revision."},
                        "changed": {"type": "boolean", "description": "Whether the board changed."}
                    },
                    "required": ["revision", "changed"],
                    "additionalProperties": false
                }),
            ),
            Self::List => (
                "Read the current thread's text pins in display order.",
                BTreeMap::new(),
                Vec::new(),
                json!({
                    "type": "object",
                    "properties": {
                        "revision": {"type": "integer", "description": "Current pin board revision."},
                        "pins": {
                            "type": "array",
                            "maxItems": MAX_PINS,
                            "items": {
                                "type": "object",
                                "properties": {"key": {"type": "string"}, "text": {"type": "string"}},
                                "required": ["key", "text"],
                                "additionalProperties": false
                            }
                        }
                    },
                    "required": ["revision", "pins"],
                    "additionalProperties": false
                }),
            ),
        };
        ToolSpec::Function(ResponsesApiTool {
            name: self.name().into(),
            description: description.into(),
            strict: false,
            defer_loading: None,
            parameters: JsonSchema::object(fields, Some(required), Some(false.into())),
            output_schema: Some(output.into()),
        })
    }

    fn handle(&self, invocation: ToolInvocation) -> ToolExecutorFuture<'_> {
        Box::pin(async move {
            let ToolPayload::Function { arguments } = &invocation.payload else {
                return Err(fault("Expected JSON arguments"));
            };
            let output = match self {
                Self::Set => {
                    let SetPin { key, text } = serde_json::from_str(arguments).map_err(fault)?;
                    let (revision, changed) = invocation
                        .session
                        .set_pin(&invocation.step_context.turn.sub_id, &key, &text)
                        .await
                        .map_err(fault)?;
                    json!({"revision": revision, "changed": changed})
                }
                Self::List => {
                    let ListPins {} = serde_json::from_str(arguments).map_err(fault)?;
                    let board = invocation.session.read_pins().await.map_err(fault)?;
                    serde_json::to_value(board).map_err(fault)?
                }
            };
            Ok(Box::new(JsonToolOutput::new(output)) as Box<dyn codex_tools::ToolOutput>)
        })
    }
}

impl CoreToolRuntime for PinTool {
    fn finishes_on_cancellation(&self) -> bool {
        // Once a write begins, publish its revision even if the requester is interrupted.
        matches!(self, Self::Set)
    }
}

fn fault(error: impl std::fmt::Display) -> FunctionCallError {
    FunctionCallError::RespondToModel(error.to_string())
}
