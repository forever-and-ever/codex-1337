use super::*;
use pretty_assertions::assert_eq;

#[test]
fn oversized_wait_preserves_every_target_and_marks_shortened_answers() {
    let answer = "\"\\\n🦀".repeat(10_000);
    let polls = (0..8).map(|i| json!({
        "schemaVersion": 1,
        "thread": {"id": format!("thread-{i}"), "status": {"type": "idle"}},
        "cursor": format!("cursor-{i}"),
        "changed": true,
        "latestTurn": {"id": format!("turn-{i}"), "status": "failed", "error": {"message": "Execution failed"}},
        "latestAssistantMessage": {"id": format!("answer-{i}"), "text": answer, "phase": "final_answer"}
    })).collect::<Vec<_>>();
    let input =
        json!({"timedOut": false, "wake": {"threadId": "thread-0"}, "polls": polls, "errors": []});
    let text = serialize(input.clone()).unwrap();
    assert!(text.len() <= MAX_RESPONSE_BYTES);
    let output: Value = serde_json::from_str(&text).unwrap();
    let mut expected = input;
    expected["truncated"] = json!(true);
    for (index, poll) in expected["polls"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .enumerate()
    {
        poll["truncated"] = json!(true);
        let retained = output["polls"][index]["latestAssistantMessage"]["text"]
            .as_str()
            .unwrap();
        assert_ne!(retained, "");
        assert!(answer.starts_with(retained));
        poll["latestAssistantMessage"]["text"] = json!(retained);
        poll["latestAssistantMessage"]["truncated"] = json!(true);
    }
    assert_eq!(output, expected);
}

#[test]
fn oversized_list_preserves_entries_and_pagination() {
    // Discovery titles are message-routing keys; shrink summaries first, then
    // mark titles that cannot fit even after supporting text is removed.
    let named_entries = (0..10)
        .map(|i| {
            json!({
                "id": format!("thread-{i}"), "title": format!("Task-{i}"),
                "summary": "Summary".repeat(1000), "status": "idle"
            })
        })
        .collect::<Vec<_>>();
    let preserved: Value = serde_json::from_str(
        &serialize(json!({"threads": named_entries, "nextCursor": "next-page"})).unwrap(),
    )
    .unwrap();
    assert_eq!(
        preserved["threads"]
            .as_array()
            .unwrap()
            .iter()
            .map(|thread| thread["title"].clone())
            .collect::<Vec<_>>(),
        (0..10)
            .map(|i| json!(format!("Task-{i}")))
            .collect::<Vec<_>>()
    );
    let entries = (0..50)
        .map(|i| {
            json!({
                "id": format!("thread-{i}"), "kind": "codex", "title": "Title".repeat(400),
                "summary": "Summary".repeat(100), "status": "idle", "cwd": "/large/path".repeat(100)
            })
        })
        .collect::<Vec<_>>();
    let text = serialize(json!({"threads": entries, "nextCursor": "next-page"})).unwrap();
    assert!(text.len() <= MAX_RESPONSE_BYTES);
    let output: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(output["nextCursor"], "next-page");
    assert!(
        output["threads"]
            .as_array()
            .unwrap()
            .iter()
            .all(|thread| thread["titleTruncated"] == true)
    );
    assert_eq!(
        output["routingNotice"],
        "Use threadId for entries with titleTruncated; their titles are incomplete."
    );
    assert_eq!(
        output["threads"]
            .as_array()
            .unwrap()
            .iter()
            .map(|thread| thread["id"].clone())
            .collect::<Vec<_>>(),
        (0..50)
            .map(|i| json!(format!("thread-{i}")))
            .collect::<Vec<_>>()
    );
}

#[test]
fn content_cursor_recovers_prompts_and_outputs_without_splicing_revisions() -> anyhow::Result<()> {
    use super::super::content::ReadPage;
    use codex_app_server_protocol::TurnsPage;
    let prompt = "何\"\\\n".repeat(1250);
    let answer = "ok 🦀\n".repeat(2250);
    let output = "compiler diagnostic\n".repeat(400);
    let mut items = vec![json!({"type":"userMessage", "id":"u",
        "content":[{"type":"text","text":prompt}]})];
    items.extend((0..24).map(|i| json!({"type":"sleep","id":format!("pause-{i}"),"durationMs":1})));
    items.push(
        json!({"type":"commandExecution","id":"c","status":"completed","cwd":"/tmp",
        "command":"fake","commandActions":[], "aggregatedOutput":output,"exitCode":0}),
    );
    items.push(json!({"type":"mcpToolCall","id":"tool","server":"demo","tool":"example",
        "status":"completed","arguments":{},"result":{"content":[],"structuredContent":{"key":"public"},"_meta":{"private":true}}}));
    items.push(json!({"type":"agentMessage","id":"a","text":answer,"phase":"final_answer"}));
    let mut page = TurnsPage {
        data: vec![serde_json::from_value(
            json!({"id":"turn","status":"completed","items":items}),
        )?],
        next_cursor: Some("older".to_owned()),
        backwards_cursor: Some("inclusive".to_owned()),
    };
    let thread = json!({"id":"demo","status":{"type":"idle"}});
    let read = |arguments| -> anyhow::Result<ReadPage> {
        ReadPage::parse(&serde_json::from_value(arguments)?).map_err(anyhow::Error::msg)
    };
    let selection =
        read(json!({"threadId":"demo","includeOutputs":true,"maxOutputCharsPerItem":7}))?;
    let preview = selection
        .render(thread.clone(), &page)
        .map_err(anyhow::Error::msg)?;
    let preview = bound(preview).map_err(anyhow::Error::msg)?;
    assert!(preview.to_string().len() <= MAX_RESPONSE_BYTES);
    assert_eq!(preview["turns"][0]["items"][0]["type"], "userMessage");
    assert_eq!(preview["turns"][0]["items"][1]["type"], "agentMessage");
    assert_eq!(preview["page"]["nextCursor"], "older");

    let mut cursor = preview["page"]["contentCursor"].clone();
    let mut assembled = String::new();
    while cursor.is_string() {
        let request = read(json!({"threadId":"demo","cursor":cursor}))?;
        assert_eq!(request.selection.anchor.as_deref(), Some("inclusive"));
        let part = request
            .render(thread.clone(), &page)
            .map_err(anyhow::Error::msg)?;
        assert!(part.to_string().len() <= MAX_RESPONSE_BYTES);
        let slice = part["turnsJson"].as_str().unwrap();
        assert_ne!(slice, "");
        assembled.push_str(slice);
        assert_ne!(part["page"]["contentCursor"], cursor);
        cursor = part["page"]["contentCursor"].clone();
    }
    let complete: Value = serde_json::from_str(&assembled)?;
    let items = &complete[0]["items"];
    assert_eq!(items[0]["content"][0]["text"], prompt);
    assert_eq!(items[25]["output"]["text"], output);
    assert_eq!(items[26]["output"]["text"], r#"{"key":"public"}"#);
    assert!(!assembled.contains("private"));
    assert_eq!(items[27]["text"], answer);

    let stale = read(json!({"threadId":"demo","cursor":preview["page"]["contentCursor"]}))?;
    page.data[0].items.remove(0);
    assert!(stale.render(thread, &page).is_err());
    Ok(())
}
