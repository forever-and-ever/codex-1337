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
    let admitted = admit(
        &[item],
        &mut super::super::context_feed::Transcript::default().projection(),
        Purpose::Feed,
    );
    assert_eq!(admitted.arrivals.len(), 1);
    assert_eq!(
        admitted.arrivals[0].source,
        ArrivalSource::Captured { blocks: original },
    );
    // The same ID with a changed payload, and a duplicate occurrence of the
    // original, must both be visible. A retry can reuse the original evidence.
    let question = |text: &str| {
        serde_json::from_value::<ResponseItem>(serde_json::json!({
            "type": "message", "id": "msg_q", "role": "user",
            "content": [{"type": "input_text", "text": text}],
        }))
        .unwrap()
    };
    let original = question("question");
    let id = original.id().cloned().unwrap();
    let mut user = codex_protocol::items::UserMessageItem::new(&[
        codex_protocol::user_input::UserInput::Text {
            text: "question".into(),
            text_elements: Vec::new(),
        },
    ]);
    user.source_response_item_id = Some(id.clone());
    let feed = super::super::context_feed::Transcript::default();
    feed.observe(&EventMsg::ItemCompleted(ItemCompletedEvent {
        thread_id: codex_protocol::ThreadId::new(),
        turn_id: "test".to_owned(),
        item: TurnItem::UserMessage(user),
        started_at_ms: None,
        content_token_count: None,
        completed_at_ms: 0,
    }));
    let request = [question("changed"), original.clone(), original];
    let replacement = request.clone().map(codex_history::ResponseItemEnvelope::from);
    let saved = feed.checkpoint(&replacement);
    assert_eq!(saved.len(), 1);
    let mut resumed = Projection::default();
    resumed.restore_messages(&saved, &replacement);
    for mut projection in [feed.projection(), feed.projection(), resumed] {
        let receipt = admit(&request, &mut projection, Purpose::Feed);
        assert_eq!(receipt.prompts, [(1, Some(id.clone()))]);
        assert_eq!(
            receipt
                .arrivals
                .iter()
                .map(|row| row.source_index)
                .collect::<Vec<_>>(),
            [0, 2]
        );
    }
    // No alias may be borrowed across an unaddressable human prompt.
    assert_eq!(
        arrival_placement(&[(1, None), (2, Some(id.clone()))], 0),
        None
    );
    assert_eq!(
        arrival_placement(&[(0, Some(id.clone())), (1, None)], 2),
        None
    );
    assert_eq!(arrival_placement(&[(0, Some(id)), (2, None)], 1), None);
}
