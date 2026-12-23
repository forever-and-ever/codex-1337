//! Model requests retain the summary captured after a mid-turn settings update and compaction.

use super::*;
use codex_history::RolloutItem;
use core_test_support::mock_server;
use core_test_support::responses;
use pretty_assertions::assert_eq;
use test_case::test_case;

#[derive(Clone, Copy)]
enum CompactionMode {
    Local,
    RemoteV2,
}

#[test_case(CompactionMode::Local, true; "local")]
#[test_case(CompactionMode::RemoteV2, true; "remote v2")]
#[test_case(CompactionMode::Local, false; "opening without usage")]
#[tokio::test]
async fn compaction_preserves_updated_summary(mode: CompactionMode, opening_usage: bool) -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_mock_server().await;
    mock_server::run(&[&server], async {
    let mut bodies = vec![
        if opening_usage {
            paused_response("pause", "pause-call")
        } else {
            sse(vec![
                ev_response_created("pause"),
                pause_call("pause-call"),
                json!({"type": "response.completed", "response": {"id": "pause"}}),
            ])
        },
        sse(vec![
            ev_function_call(
                "plan",
                "update_plan",
                &json!({"plan": [{"step": "Finish the answer", "status": "in_progress"}]})
                    .to_string(),
            ),
            responses::ev_completed_with_tokens("plan-response", /*total_tokens*/ 330_000),
        ]),
    ];
    bodies.push(match mode {
        CompactionMode::Local => sse(vec![
            responses::ev_assistant_message("summary", "Compacted history"),
            ev_completed("compact"),
        ]),
        CompactionMode::RemoteV2 => sse(vec![
            json!({"type": "response.output_item.done", "item": {"type": "compaction", "encrypted_content": "encrypted-summary"}}),
            ev_completed("compact"),
        ]),
    });
    bodies.push(sse_completed("done"));
    let responses = mount_sse_sequence(&server, bodies).await;
    // Accounting must refuse this whole BPE piece without cutting the actual
    // request or the immutable inspection source across the replacement window.
    let census_payload = "x".repeat(256 * 1024 + 1);
    let configured_payload = census_payload.clone();
    let test = step_settings_test()
        .with_auth(CodexAuth::create_dummy_chatgpt_auth_for_testing())
        .with_config(move |config| {
            config.base_instructions = Some(configured_payload.clone());
            config.model_auto_compact_token_limit = Some(200_000);
            config
                .features
                .disable(Feature::TokenBudget)
                .expect("disable token budget");
            config.model_provider.name = match mode {
                CompactionMode::Local => "Local compaction test",
                CompactionMode::RemoteV2 => "OpenAI",
            }
            .to_string();
        })
        .build_with_auto_env(&server)
        .await?;
    const OLD: &str = "standing-instruction-before-amendment";
    const CURRENT: &str = "standing-instruction-after-amendment";
    let agents = test.home.path().join("AGENTS.md");
    std::fs::write(&agents, OLD)?;
    let pause = start_paused_turn(&test.codex).await?;
    std::fs::write(&agents, CURRENT)?;
    assert_eq!(
        submit_turn_settings(
            &test.codex,
            &pause.turn_id,
            TurnSettingsUpdate {
                summary: Some(ReasoningSummary::Detailed),
                ..Default::default()
            }
        )
        .await?,
        TurnSettingsUpdateOutcome::Applied
    );
    answer_paused_turn(&test.codex, &pause).await?;
    wait_for_event(&test.codex, |event| {
        matches!(event, EventMsg::TurnComplete(_))
    })
    .await;
    let inventory = test
        .codex
        .context_inventory()
        .await
        .map_err(anyhow::Error::msg)?;
    assert!(inventory.sources.iter().any(|source| matches!(
        source,
        codex_protocol::ContextSource::Prompt { text, .. } if text == &census_payload
    )));
    assert!(inventory.parts.iter().any(|part|
        part.section == codex_protocol::PreambleSection::Instructions
            && part.tokens == codex_protocol::CensusCount::Omitted(
                codex_protocol::CensusOmission::WorkLimit
            )
    ));
    test.codex.shutdown_and_wait().await?;

    let requests = responses.requests();
    assert_eq!(requests.len(), 4);
    for request in &requests {
        assert_eq!(request.instructions_text(), census_payload);
    }
    // Live requests are append-only. The compactor alone sees a materialized
    // instruction view, and its replacement window starts from that same full value.
    let first = serde_json::to_string(&requests[0].input())?;
    let live = serde_json::to_string(&requests[1].input())?;
    assert!(first.contains(OLD));
    assert!(live.contains(OLD) && live.contains(CURRENT) && live.contains("<instruction_diff>"));
    assert_eq!(
        requests[1].input().get(..requests[0].input().len()),
        Some(requests[0].input().as_slice())
    );
    for request in &requests[2..] {
        let materialized = serde_json::to_string(&request.input())?;
        assert!(materialized.contains(CURRENT));
        assert!(!materialized.contains(OLD));
        assert!(!materialized.contains("<instruction_diff>"));
    }
    assert_eq!(
        [
            requests[0].body_json()["reasoning"]["summary"].clone(),
            requests[1].body_json()["reasoning"]["summary"].clone(),
            requests[3].body_json()["reasoning"]["summary"].clone(),
        ],
        [json!("concise"), json!("detailed"), json!("detailed")]
    );
    let rollout =
        codex_rollout::read_rollout_text(test.session_configured.rollout_path.expect("rollout path"))?;
    let items = rollout
        .lines()
        .map(codex_rollout::parse_rollout_line)
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let preambles = items
        .iter()
        .filter_map(|line| match &line.item {
            RolloutItem::EventMsg { event: EventMsg::ItemCompleted(event), .. } => match &event.item {
                codex_protocol::items::TurnItem::Preamble(item) => Some(item),
                _ => None,
            },
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(preambles.len(), 2);
    assert_ne!(preambles[0].window_id, preambles[1].window_id);
    // Each opening request names its own census, even when a later step
    // seals the first bill. A large intermediate step must not claim it.
    let openings = items.iter().filter_map(|line| {
        let RolloutItem::EventMsg { event: EventMsg::ItemCompleted(event), .. } = &line.item else {
            return None;
        };
        let codex_protocol::items::TurnItem::StepAdmission(step) = &event.item else {
            return None;
        };
        Some((step.response_id.as_str(), step.preamble_id.as_deref()?))
    }).collect::<std::collections::BTreeSet<_>>();
    let mut expected = std::collections::BTreeSet::from([("done", preambles[1].id.as_str())]);
    if opening_usage {
        expected.insert(("pause", preambles[0].id.as_str()));
    }
    assert_eq!(openings, expected);
    for preamble in &preambles {
        assert!(preamble.raw.is_none());
        assert!(preamble.sources.iter().any(|source| matches!(
            source,
            codex_protocol::ContextSource::Prompt { text, .. } if text == &census_payload
        )));
        assert!(preamble.parts.iter().any(|part|
            part.section == codex_protocol::PreambleSection::Instructions
                && part.tokens == codex_protocol::CensusCount::Omitted(
                    codex_protocol::CensusOmission::WorkLimit
                )
        ));
        assert!(preamble.parts.iter().any(|part|
            part.section == codex_protocol::PreambleSection::Tools
                && matches!(part.tokens, codex_protocol::CensusCount::Counted(tokens) if tokens > 0)
        ));
        assert!(matches!(
            preamble.parts.iter().map(|part| part.tokens).sum::<codex_protocol::CensusCount>(),
            codex_protocol::CensusCount::Omitted(codex_protocol::CensusOmission::WorkLimit)
        ));
    }
    let has_instruction = |preamble: &codex_protocol::PreambleItem, present: &str, absent: &str| {
        preamble.sources.iter().any(|source| matches!(
            source,
            codex_protocol::ContextSource::Prompt { text, .. }
                if text.contains(present) && !text.contains(absent)
        ))
    };
    assert!(has_instruction(preambles[0], OLD, CURRENT));
    assert!(has_instruction(preambles[1], CURRENT, OLD));
    let checkpoint = items
        .iter()
        .skip_while(|line| !matches!(line.item, RolloutItem::Compacted(_)))
        .skip(/*n*/ 1)
        .take_while(|line| !matches!(line.item, RolloutItem::EventMsg { .. }))
        .find_map(|line| match &line.item {
            RolloutItem::TurnContext(context) => Some(context.summary),
            _ => None,
        });
    assert_eq!(checkpoint, Some(Some(ReasoningSummary::None)));
    Ok(())
    })
    .await
}
