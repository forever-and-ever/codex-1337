use crate::function_tool::FunctionCallError;
use crate::tools::context::FunctionToolOutput;
use crate::tools::context::ToolInvocation;
use crate::tools::context::boxed_tool_output;
use crate::tools::handlers::request_user_input_spec::REQUEST_USER_INPUT_TOOL_NAME;
use crate::tools::registry::CoreToolRuntime;
use crate::tools::registry::ToolExecutor;
use codex_features::Feature;
use codex_history::RetainedContextEvent;
use codex_history::VerifiedAnswer;
use codex_history::VerifiedQuestionAnswer;
use codex_protocol::config_types::ModeKind;
use codex_protocol::request_user_input::RequestUserInputArgs;
use codex_tools::ToolName;
use codex_tools::ToolSpec;

pub struct RequestUserInputHandler {
    pub available_modes: Vec<ModeKind>,
}

impl ToolExecutor<ToolInvocation> for RequestUserInputHandler {
    fn tool_name(&self) -> ToolName {
        ToolName::plain(REQUEST_USER_INPUT_TOOL_NAME)
    }

    fn spec(&self) -> ToolSpec {
        super::user_questions::spec(&self.available_modes)
    }

    fn handle<'a>(&'a self, invocation: ToolInvocation) -> codex_tools::ToolExecutorFuture<'a>
    where
        ToolInvocation: 'a,
    {
        Box::pin(super::user_questions::ask(self, invocation))
    }
}

impl RequestUserInputHandler {
    pub(super) async fn wait_for_answers(
        &self,
        invocation: ToolInvocation,
        args: RequestUserInputArgs,
    ) -> Result<Box<dyn crate::tools::context::ToolOutput>, FunctionCallError> {
        let ToolInvocation {
            session,
            turn,
            call_id,
            ..
        } = invocation;
        let questions = args.questions.clone();
        let accepted = session
            .request_user_input(turn.as_ref(), call_id.clone(), args)
            .await
            .ok_or_else(|| {
                FunctionCallError::RespondToModel(format!(
                    "{REQUEST_USER_INPUT_TOOL_NAME} was cancelled before receiving a response"
                ))
            })?;

        let response = accepted.response;

        let content = serde_json::to_string(&response).map_err(|err| {
            FunctionCallError::Fatal(format!(
                "failed to serialize {REQUEST_USER_INPUT_TOOL_NAME} response: {err}"
            ))
        })?;
        // Persist answers even while an older checkpoint needs compatibility review.
        if turn.config.features.enabled(Feature::GuardianApproval) {
            let user_input = questions
                .iter()
                .filter_map(|question| {
                    let response = response.answers.get(&question.id)?;
                    let answers = response
                        .answers
                        .iter()
                        .filter(|answer| !answer.trim().is_empty())
                        .cloned()
                        .collect::<Vec<_>>();
                    if answers.is_empty() {
                        return None;
                    }
                    Some(VerifiedQuestionAnswer {
                        question: question.question.clone(),
                        answer: answers.join("\n"),
                    })
                })
                .collect::<Vec<_>>();
            if !user_input.is_empty() {
                session
                    .record_retained_context(RetainedContextEvent::VerifiedAnswer {
                        answer: VerifiedAnswer {
                            turn_id: turn.sub_id.clone(),
                            call_id,
                            questions: user_input,
                        },
                        acceptance_order: Some(accepted.acceptance_order),
                    })
                    .await;
            }
        }

        Ok(boxed_tool_output(FunctionToolOutput::from_text(
            content,
            /*success*/ Some(true),
        )))
    }
}

impl CoreToolRuntime for RequestUserInputHandler {
    fn is_builtin_control_tool(&self) -> bool {
        true
    }
}

#[cfg(test)]
#[path = "request_user_input_tests.rs"]
mod tests;
