use super::UserInputMetadata;
use super::queued_input::prompt_envelope_metadata;
use codex_history::CodexHarnessMetadata;
use codex_history::DirectUserTurn;
use codex_protocol::turn_input::TurnInput;

pub(super) fn is_direct_user_input<T>(input: &TurnInput<T>, trigger: Option<&str>) -> bool {
    matches!(input, TurnInput::UserInput { content, .. } if !content.is_empty())
        && matches!(trigger, None | Some("user" | "composer" | "realtime"))
}

pub(super) fn direct_user_turn_metadata(
    input: &UserInputMetadata,
    turn_id: &str,
    item_id: &str,
) -> Option<CodexHarnessMetadata> {
    let mut metadata = prompt_envelope_metadata(input, turn_id);
    if input.starts_direct_user_turn {
        metadata.get_or_insert_default().direct_user_turn = Some(DirectUserTurn {
            turn_id: turn_id.to_owned(),
            item_id: item_id.to_owned(),
        });
    }
    metadata
}
