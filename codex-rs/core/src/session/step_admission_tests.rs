use super::*;
use pretty_assertions::assert_eq;

#[test]
fn admission_preserves_blocks_and_respects_missing_aliases() {
    // Token accounting may join blocks for its estimate; retained evidence must not.
    let original = vec!["first".to_owned(), "  second\n".to_owned()];
    let item: ResponseItem = serde_json::from_value(serde_json::json!({
        "type": "message",
        "role": "developer",
        "content": original.iter().map(|text| serde_json::json!({"type": "input_text", "text": text})).collect::<Vec<_>>(),
    })).unwrap();
    let admitted = admit(&[item]);
    assert_eq!(admitted.arrivals.len(), 1);
    assert_eq!(
        admitted.arrivals[0].source,
        codex_protocol::step_admission::ArrivalSource::Captured { blocks: original },
    );
    // Missing aliases on the nearest actual user cannot be crossed in either direction.
    let user = |id: Option<&str>| {
        serde_json::from_value::<ResponseItem>(serde_json::json!({
            "type": "message", "id": id, "role": "user",
            "content": [{"type": "input_text", "text": "question"}],
        }))
        .unwrap()
    };
    let context = || {
        serde_json::from_value::<ResponseItem>(serde_json::json!({
            "type": "message", "role": "developer",
            "content": [{"type": "input_text", "text": "context"}],
        }))
        .unwrap()
    };
    assert_eq!(
        arrival_placement(&[context(), user(None), user(Some("farther"))], 0),
        None
    );
    assert_eq!(
        arrival_placement(&[user(Some("farther")), user(None), context()], 2),
        None
    );
    assert_eq!(
        arrival_placement(&[user(Some("earlier")), context(), user(None)], 1),
        None
    );
}
