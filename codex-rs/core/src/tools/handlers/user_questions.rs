use super::request_user_input::RequestUserInputHandler;
use super::request_user_input_spec::REQUEST_USER_INPUT_TOOL_NAME;
use super::request_user_input_spec::request_user_input_unavailable_message;
use crate::function_tool::FunctionCallError;
use crate::tools::context::FunctionToolOutput;
use crate::tools::context::ToolInvocation;
use crate::tools::context::ToolOutput;
use crate::tools::context::ToolPayload;
use crate::tools::context::boxed_tool_output;
use crate::tools::handlers::parse_arguments;
use codex_protocol::config_types::ModeKind;
use codex_protocol::items::AgentMessageContent;
use codex_protocol::items::AgentMessageDelivery;
use codex_protocol::items::AgentMessageItem;
use codex_protocol::items::AsyncUserInputQuestion;
use codex_protocol::items::TurnItem;
use codex_protocol::models::MessagePhase;
use codex_protocol::request_user_input::RequestUserInputArgs;
use codex_protocol::request_user_input::RequestUserInputQuestion;
use codex_protocol::request_user_input::RequestUserInputQuestionOption;
use codex_tools::JsonSchema;
use codex_tools::ResponsesApiTool;
use codex_tools::ToolSpec;
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ask {
    questions: Vec<AsyncUserInputQuestion>,
    #[serde(default)]
    blocking: bool,
}

pub(super) fn spec(available_modes: &[ModeKind]) -> ToolSpec {
    let mut options = JsonSchema::array(
            JsonSchema::string(/*description*/ None),
            Some("Suggested answers, in display order. Put the recommended answer first; the first option is preselected by default. The user can select one option or enter a free-text answer. Do not include an Other option or a free-text placeholder; the UI provides free-text input automatically. Omit options for a free-text-only question.".to_string()),
        );
    options.min_items = Some(1);
    let question = JsonSchema::object(
            BTreeMap::from([
                ("title".to_string(), JsonSchema::string(Some("The complete question shown to the user, including any context needed to answer it.".to_string()))),
                ("options".to_string(), options),
            ]),
            Some(vec!["title".to_string()]),
            /*additional_properties*/ Some(false.into()),
        );
    let mut questions = JsonSchema::array(
        question,
        Some(
            "One or more self-contained questions to present together, in display order."
                .to_string(),
        ),
    );
    questions.min_items = Some(1);
    let properties = BTreeMap::from([
        ("questions".to_string(), questions),
        (
            "blocking".to_string(),
            JsonSchema::boolean(Some(
                "Wait for answers instead of continuing. Defaults to false.".into(),
            )),
        ),
    ]);
    let parameters = JsonSchema::object(
        properties,
        Some(vec!["questions".to_string()]),
        /*additional_properties*/ Some(false.into()),
    );

    ToolSpec::Function(ResponsesApiTool {
        name: REQUEST_USER_INPUT_TOOL_NAME.into(),
        description: format!(
            "Ask the user, then continue; replies arrive as user messages. Set blocking to true to wait and return answers keyed q1, q2, etc. Blocking is available in {}.",
            super::request_user_input_spec::format_allowed_modes(available_modes)
        ),
        strict: false,
        defer_loading: None,
        parameters,
        output_schema: None,
    })
}

pub(super) async fn ask(
    handler: &RequestUserInputHandler,
    invocation: ToolInvocation,
) -> Result<Box<dyn ToolOutput>, FunctionCallError> {
    let ToolPayload::Function { arguments } = &invocation.payload else {
        return Err(FunctionCallError::RespondToModel(
            "request_user_input expects function arguments".into(),
        ));
    };
    let Ask {
        questions,
        blocking,
    } = parse_arguments(arguments)?;
    if questions.is_empty() {
        return Err(FunctionCallError::RespondToModel(
            "questions must not be empty".to_string(),
        ));
    }
    for question in &questions {
        if question.title.trim().is_empty() {
            return Err(FunctionCallError::RespondToModel(
                "question titles must not be empty".into(),
            ));
        }
        if question.options.as_ref().is_some_and(|options| {
            options.is_empty() || options.iter().any(|option| option.trim().is_empty())
        }) {
            return Err(FunctionCallError::RespondToModel(
                "options must contain at least one non-empty answer".into(),
            ));
        }
    }
    if blocking {
        if let Some(message) = request_user_input_unavailable_message(
            invocation.step_context.turn.collaboration_mode().mode,
            &handler.available_modes,
        ) {
            return Err(FunctionCallError::RespondToModel(message));
        }
        let questions = questions
            .into_iter()
            .enumerate()
            .map(|(index, question)| RequestUserInputQuestion {
                id: format!("q{}", index + 1),
                header: format!("Question {}", index + 1),
                question: question.title,
                is_other: true,
                is_secret: false,
                options: question.options.map(|choices| {
                    choices
                        .into_iter()
                        .map(|label| RequestUserInputQuestionOption {
                            label,
                            description: String::new(),
                        })
                        .collect()
                }),
            })
            .collect();
        return handler
            .wait_for_answers(
                invocation,
                RequestUserInputArgs {
                    questions,
                    is_blocking: true,
                    auto_resolution_ms: None,
                },
            )
            .await;
    }
    let messages = questions
        .iter()
        .map(|question| {
            std::iter::once(question.title.clone())
                .chain(
                    question
                        .options
                        .iter()
                        .flatten()
                        .map(|option| format!("- {option}")),
                )
                .collect::<Vec<_>>()
                .join("\n")
        })
        .collect::<Vec<_>>();
    let item = TurnItem::AgentMessage(AgentMessageItem {
        moderation: None,
        file_environment: invocation.step_context.environments.message_file_environment(),
        id: invocation.call_id.into(),
        content: vec![AgentMessageContent::Text {
            text: messages.join("\n\n"),
        }],
        phase: Some(MessagePhase::FinalAnswer),
        memory_citation: None,
        delivery: Some(AgentMessageDelivery::Async),
        questions: Some(questions),
    });
    invocation
        .session
        .emit_turn_item_started(invocation.step_context.turn.as_ref(), &item)
        .await;
    invocation
        .session
        .emit_turn_item_completed(invocation.step_context.turn.as_ref(), item)
        .await;

    Ok(boxed_tool_output(FunctionToolOutput::from_text(
        r#"{"accepted":true}"#.to_string(),
        /*success*/ Some(true),
    )))
}
