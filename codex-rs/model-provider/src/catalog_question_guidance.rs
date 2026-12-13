//! Translate recognized upstream Q&A wording to the direct harness tool.

use codex_protocol::openai_models::ModelInfo;
use codex_protocol::openai_models::ModelOrigin;

const QUESTION_GUIDANCE: &str = "When listed in the tools for this turn, use `request_user_input` to ask one or more questions. Omit `blocking` or set it to `false` to post the questions and continue; replies arrive as user messages. Set `blocking` to `true` only when the current mode permits it and the answers are needed before continuing. Ask early, keep questions self-contained, and prefer concise multiple-choice options. The tool accepts text, not attachments. Continue independent work while waiting. If no answer arrives to an optional question, proceed with a stated assumption. Use approval tools for permission requests; elapsed time is not an answer or approval.";

pub(super) fn normalize_model_info(mut model: ModelInfo, origin: ModelOrigin) -> ModelInfo {
    if origin != ModelOrigin::Provider {
        return model;
    }
    model.experimental_supported_tools.retain(|tool| {
        !matches!(
            tool.as_str(),
            "request_user_input_async" | "send_user_message_async"
        )
    });

    if let Some(messages) = &mut model.model_messages {
        if let Some(body) = &mut messages.instructions_template
            && let Some(revised) = rewrite_paragraphs(body, base_question_guidance)
        {
            *body = revised.into();
        }
        if let Some(body) = messages
            .collaboration_modes
            .as_mut()
            .and_then(|modes| modes.default.as_mut())
            && let Some(revised) = rewrite_paragraphs(body, default_question_guidance)
        {
            *body = revised.into();
        }
    }

    model
}

fn rewrite_paragraphs(body: &str, rewrite: fn(&str) -> Option<&'static str>) -> Option<String> {
    let mut revised = None;
    let mut offset = 0;
    for line in body.split_inclusive('\n') {
        let paragraph = line.strip_suffix('\n').unwrap_or(line);
        if let Some(replacement) = rewrite(paragraph) {
            let revised = revised.get_or_insert_with(|| body[..offset].to_owned());
            revised.push_str(replacement);
            revised.push_str(&line[paragraph.len()..]);
        } else if let Some(revised) = &mut revised {
            revised.push_str(line);
        }
        offset += line.len();
    }
    revised
}

fn base_question_guidance(line: &str) -> Option<&'static str> {
    ["For user-facing questions, you can use the `functions.send_message_to_user_async` or `functions.request_user_input_async` tool,",
        "When available, you can use the `functions.request_user_input_async` tool to ask the user",
        "You can use the `functions.send_user_message_async` or `functions.request_user_input_async` tool"]
        .into_iter()
        .any(|prefix| line.starts_with(prefix))
        .then_some(QUESTION_GUIDANCE)
}

fn default_question_guidance(line: &str) -> Option<&'static str> {
    let replacement = match line {
        "Use the `request_user_input` tool only for optional questions where the answer would materially improve the quality of the work." => {
            "For optional questions that would materially improve the work, omit `blocking` or set it to `false`."
        }
        "If `request_user_input` returns no answers, continue with best judgment instead of asking again or treating the turn as blocked." => {
            "A nonblocking call does not return answers. Continue useful work while waiting; if no optional answer arrives, proceed with a stated assumption."
        }
        _ => return None,
    };
    Some(replacement)
}
