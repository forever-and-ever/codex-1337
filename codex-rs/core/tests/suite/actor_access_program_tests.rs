//! Header-authenticated requests forward explicit programs and preserve backend denials.

use anyhow::Result;
use codex_core::StartIfIdleSubmission;
use codex_core::TurnInputRequest;
use codex_core::TurnStartOptions;
use codex_history::RolloutItem;
use codex_login::AuthHeaders;
use codex_login::CodexAuth;
use codex_models_manager::bundled_models_response;
use codex_models_manager::manager::StaticModelsManager;
use codex_protocol::models::ContentItem;
use codex_protocol::models::ResponseItem;
use codex_protocol::openai_models::ModelAccessPrograms;
use codex_protocol::openai_models::ModelOrigin;
use codex_protocol::openai_models::ModelsResponse;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::ThreadSettingsOverrides;
use codex_protocol::protocol::TurnCompleteEvent;
use codex_protocol::turn_input::CyberAccessProgram;
use codex_protocol::user_input::UserInput;
use core_test_support::responses;
use core_test_support::test_codex::TestCodex;
use core_test_support::test_codex::test_codex;
use core_test_support::wait_for_event;
use http::HeaderMap;
use http::HeaderValue;
use pretty_assertions::assert_eq;
use serde_json::json;
use std::sync::Arc;

const ACTOR: &str = "x-openai-actor-authorization";
const ACCOUNT: &str = "chatgpt-account-id";

fn actor_headers() -> HeaderMap {
    HeaderMap::from_iter([
        (
            http::HeaderName::from_static(ACTOR),
            HeaderValue::from_static("verified-actor"),
        ),
        (
            http::HeaderName::from_static(ACCOUNT),
            HeaderValue::from_static("workspace-1"),
        ),
    ])
}

fn actor_auth() -> CodexAuth {
    CodexAuth::Headers(AuthHeaders::new(actor_headers()))
}

async fn submit(
    test: &TestCodex,
    model: Option<&str>,
    program: Option<CyberAccessProgram>,
    prompt: &str,
) -> Result<TurnCompleteEvent> {
    let StartIfIdleSubmission::Started { turn_id, .. } = test
        .codex
        .start_turn_if_idle(
            TurnInputRequest::user_input(vec![UserInput::Text {
                text: prompt.to_owned(),
                text_elements: Vec::new(),
            }])
            .with_thread_settings(ThreadSettingsOverrides {
                model: model.map(str::to_owned),
                ..Default::default()
            })
            .on_start(TurnStartOptions {
                cyber_access_program: program,
                ..Default::default()
            }),
        )
        .await?
    else {
        anyhow::bail!("expected a new turn");
    };
    let EventMsg::TurnComplete(completed) = wait_for_event(
        &test.codex,
        |event| matches!(event, EventMsg::TurnComplete(completed) if completed.turn_id == turn_id),
    )
    .await
    else {
        unreachable!("expected turn completion")
    };
    Ok(completed)
}

/// Each explicit choice reaches the receiver alongside its actor and account.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn actor_program_http_preserves_explicit_choices_and_omission() -> Result<()> {
    core_test_support::skip_if_no_network!(Ok(()));
    const STANDARD_CAPABLE: &str = "gpt-5.5";
    const DAYBREAK_ONLY: &str = "daybreak-only";
    const UNKNOWN: &str = "daybreak-only-preview";
    const DENIED_PROMPT: &str = "Keep this headless input without sampling.";

    let mut standard = bundled_models_response()?
        .models
        .into_iter()
        .find(|model| model.slug == STANDARD_CAPABLE)
        .expect("bundled test model");
    standard.available_access_programs = Some(ModelAccessPrograms {
        cyber: vec![
            CyberAccessProgram::Standard,
            CyberAccessProgram::DaybreakRed,
        ],
        daybreak_availability: Default::default(),
    });
    let mut daybreak_only = standard.clone();
    daybreak_only.slug = DAYBREAK_ONLY.to_owned();
    daybreak_only.available_access_programs = Some(ModelAccessPrograms {
        cyber: vec![CyberAccessProgram::DaybreakBlue],
        daybreak_availability: Default::default(),
    });
    let catalog = Arc::new(StaticModelsManager::new(
        /*auth_manager*/ None,
        ModelsResponse {
            models: vec![standard, daybreak_only],
        },
        ModelOrigin::Provider,
    ));
    let server = responses::start_mock_server().await;
    let requests = responses::mount_sse_sequence(
        &server,
        (0..5)
            .map(|i| responses::sse_completed(&format!("resp-{i}")))
            .collect(),
    )
    .await;
    let test = test_codex()
        .with_auth(actor_auth())
        .with_model(DAYBREAK_ONLY)
        .with_models_manager(catalog)
        .with_config(|config| {
            config.model_provider_id = "local".to_owned();
            config
                .model_provider
                .capabilities
                .get_or_insert_default()
                .cyber_access_programs = Some(true);
        })
        .build_with_auto_env(&server)
        .await?;
    let rejected = submit(
        &test,
        Some(DAYBREAK_ONLY),
        /*program*/ None,
        DENIED_PROMPT,
    )
    .await?;
    assert!(
        rejected
            .error
            .as_ref()
            .is_some_and(|err| err.message.contains("requires explicit Daybreak opt-in")),
        "unexpected completion: {rejected:?}"
    );
    assert!(requests.requests().is_empty(), "omission reached inference");
    test.codex.flush_rollout().await?;
    let history = test.codex.load_history(/*include_archived*/ false).await?;
    let input = ContentItem::InputText {
        text: DENIED_PROMPT.to_owned(),
    };
    let retained = history.items.iter().filter(|item| {
        matches!(item, RolloutItem::ResponseItem(envelope)
            if matches!(&envelope.item, ResponseItem::Message { role, content, .. }
                if role == "user" && content.contains(&input)))
    });
    assert_eq!(
        retained.count(),
        1,
        "accepted input must remain in durable history"
    );

    let choices = [
        (DAYBREAK_ONLY, Some(CyberAccessProgram::DaybreakBlue)),
        (STANDARD_CAPABLE, Some(CyberAccessProgram::DaybreakRed)),
        (STANDARD_CAPABLE, Some(CyberAccessProgram::Standard)),
        (STANDARD_CAPABLE, None),
        (UNKNOWN, None),
    ];
    for (model, program) in choices {
        let completed = submit(&test, Some(model), program, "hello").await?;
        assert!(
            completed.error.is_none(),
            "unexpected completion: {completed:?}"
        );
    }
    assert_eq!(
        requests
            .requests()
            .iter()
            .map(|request| (
                request.body_json()["model"].clone(),
                request.body_json().get("access_programs").cloned(),
                request.header(ACTOR),
                request.header(ACCOUNT),
            ))
            .collect::<Vec<_>>(),
        [
            (DAYBREAK_ONLY, Some(json!({"cyber": "daybreak_blue"}))),
            (STANDARD_CAPABLE, Some(json!({"cyber": "daybreak_red"}))),
            (STANDARD_CAPABLE, Some(json!({"cyber": "standard"}))),
            (STANDARD_CAPABLE, None),
            (UNKNOWN, None),
        ]
        .into_iter()
        .map(|(model, program)| (
            json!(model),
            program,
            Some("verified-actor".to_owned()),
            Some("workspace-1".to_owned())
        ))
        .collect::<Vec<_>>()
    );
    test.codex.shutdown_and_wait().await?;
    Ok(())
}

/// An explicit access or sign-in denial ends the turn after the first request.
#[test_case::test_case("access_program_not_enabled", "Program entitlement denied."; "missing_access")]
#[test_case::test_case("daybreak_red_strong_session_required", "Sign in again with SSO."; "strong_session_required")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn actor_program_backend_denial_remains_authoritative(
    code: &'static str,
    message: &'static str,
) -> Result<()> {
    core_test_support::skip_if_no_network!(Ok(()));
    let server = responses::start_mock_server().await;
    let request = responses::mount_response_handler(&server, move |_| {
        wiremock::ResponseTemplate::new(403)
            .insert_header("Retry-After", "300")
            .insert_header("x-request-id", "req-red")
            .set_body_json(json!({
                "error": {"message": message, "type": "invalid_request_error", "code": code}
            }))
    })
    .await;
    let test = test_codex()
        .with_auth(actor_auth())
        .with_config(|config| {
            config.model_provider_id = "local".to_owned();
            config
                .model_provider
                .capabilities
                .get_or_insert_default()
                .cyber_access_programs = Some(true);
        })
        .build_with_auto_env(&server)
        .await?;
    test.codex
        .start_or_steer_turn(
            TurnInputRequest::user_input(vec![UserInput::Text {
                text: "hello".into(),
                text_elements: Vec::new(),
            }])
            .on_start(TurnStartOptions {
                cyber_access_program: Some(CyberAccessProgram::DaybreakRed),
                ..Default::default()
            }),
        )
        .await?;
    let EventMsg::Error(error) = wait_for_event(&test.codex, |event| {
        matches!(event, EventMsg::Error(_) | EventMsg::TurnComplete(_))
    })
    .await
    else {
        panic!("backend denial must fail the turn")
    };
    assert_eq!(
        error.codex_error_info,
        Some(
            codex_protocol::protocol::CodexErrorInfo::HttpConnectionFailed {
                http_status_code: Some(403),
            }
        )
    );
    assert!(error.message.contains(message));
    assert!(error.message.contains("request id: req-red"));
    assert_eq!(
        request.single_request().body_json()["access_programs"],
        json!({"cyber": "daybreak_red"})
    );
    test.codex.shutdown_and_wait().await?;
    Ok(())
}

/// Reusing a WebSocket preserves each request's program and the actor headers.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn actor_program_websocket_reuse_preserves_choices_and_actor() -> Result<()> {
    core_test_support::skip_if_no_network!(Ok(()));
    let server = responses::start_websocket_server(vec![
        (0..5)
            .map(|i| vec![responses::ev_completed(&format!("resp-{i}"))])
            .collect(),
    ])
    .await;
    let base_url = format!("{}/v1", server.uri().replacen("ws://", "http://", 1));
    let test = test_codex()
        .with_auth(actor_auth())
        .with_config(move |config| {
            config.model_provider_id = "local".to_owned();
            config
                .model_provider
                .capabilities
                .get_or_insert_default()
                .cyber_access_programs = Some(true);
            config.model_provider.base_url = Some(base_url);
        })
        .build_with_prewarmed_websocket(&server)
        .await?;
    for program in [
        Some(CyberAccessProgram::DaybreakBlue),
        Some(CyberAccessProgram::DaybreakRed),
        Some(CyberAccessProgram::Standard),
        None,
    ] {
        let completed = submit(&test, /*model*/ None, program, "hello").await?;
        assert!(
            completed.error.is_none(),
            "unexpected completion: {completed:?}"
        );
    }
    assert_eq!(
        server
            .single_connection()
            .iter()
            .map(|request| request.body_json().get("access_programs").cloned())
            .collect::<Vec<_>>(),
        vec![
            None,
            Some(json!({"cyber": "daybreak_blue"})),
            Some(json!({"cyber": "daybreak_red"})),
            Some(json!({"cyber": "standard"})),
            None
        ]
    );
    let handshakes = server.handshakes();
    assert_eq!(
        handshakes
            .iter()
            .map(|handshake| (handshake.header(ACTOR), handshake.header(ACCOUNT)))
            .collect::<Vec<_>>(),
        vec![(
            Some("verified-actor".to_owned()),
            Some("workspace-1".to_owned())
        )]
    );
    test.codex.shutdown_and_wait().await?;
    server.shutdown().await;
    Ok(())
}
