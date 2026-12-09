use super::connection_handling_websocket::connect_websocket;
use super::connection_handling_websocket::read_jsonrpc_message;
use super::connection_handling_websocket::read_notification_for_method;
use super::connection_handling_websocket::read_response_and_notification_for_method;
use super::connection_handling_websocket::read_response_for_id;
use super::connection_handling_websocket::send_initialize_request;
use super::connection_handling_websocket::send_request;
use super::connection_handling_websocket::spawn_websocket_server;
use super::connection_handling_websocket::start_thread;
use anyhow::Result;
use app_test_support::MockResponsesConfig;
use app_test_support::create_final_assistant_message_sse_response;
use app_test_support::create_mock_responses_server_sequence_unchecked;
use codex_app_server_protocol::JSONRPCMessage;
use codex_app_server_protocol::RequestId;
use codex_features::Feature;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_function_call;
use core_test_support::responses::sse;
use pretty_assertions::assert_eq;
use serde_json::json;
use tempfile::TempDir;

#[tokio::test]
async fn pin_updates_reach_only_subscribers_and_survive_unload() -> Result<()> {
    let server = create_mock_responses_server_sequence_unchecked(vec![
        sse(vec![
            ev_function_call("set-pin", "set_pin", r#"{"key":"status","text":"Ready"}"#),
            ev_completed("pin"),
        ]),
        create_final_assistant_message_sse_response("Done.")?,
    ])
    .await;
    let home = TempDir::new()?;
    MockResponsesConfig::new(&server.uri())
        .disable_feature(Feature::CodeMode)
        .disable_feature(Feature::CodeModeOnly)
        .with_root_config("thread_unload_delay_secs = 0")
        .write(home.path())?;
    let (mut process, address) = spawn_websocket_server(home.path()).await?;
    let mut owner = connect_websocket(address).await?;
    let mut observer = connect_websocket(address).await?;
    for (client, name) in [(&mut owner, "pin-owner"), (&mut observer, "pin-observer")] {
        send_initialize_request(client, /*id*/ 1, name).await?;
        read_response_for_id(client, /*id*/ 1).await?;
    }
    let thread_id = start_thread(&mut owner, /*id*/ 2).await?;
    let params = json!({"threadId": thread_id});
    send_request(
        &mut observer,
        "thread/pins/read",
        /*id*/ 2,
        Some(params.clone()),
    )
    .await?;
    assert_eq!(
        read_response_for_id(&mut observer, /*id*/ 2).await?.result,
        json!({"board": {"revision": 0, "pins": []}})
    );

    send_request(
        &mut owner,
        "turn/start",
        /*id*/ 3,
        Some(json!({
            "threadId": thread_id,
            "input": [{"type":"text","text":"Pin a status note."}]
        })),
    )
    .await?;
    let board = json!({"revision": 1, "pins": [{"key": "status", "text": "Ready"}]});
    let update = read_notification_for_method(&mut owner, "thread/pins/updated").await?;
    assert_eq!(
        update.params,
        Some(json!({"threadId": thread_id, "board": board}))
    );
    read_notification_for_method(&mut owner, "turn/completed").await?;

    // A read does not subscribe the connection; any leaked push precedes this reply.
    send_request(
        &mut observer,
        "thread/pins/read",
        /*id*/ 3,
        Some(params.clone()),
    )
    .await?;
    let live = loop {
        match read_jsonrpc_message(&mut observer).await? {
            JSONRPCMessage::Response(response) if response.id == RequestId::Integer(3) => {
                break response.result;
            }
            JSONRPCMessage::Notification(notification) => {
                assert_ne!(notification.method, "thread/pins/updated");
            }
            message => anyhow::bail!("unexpected message: {message:?}"),
        }
    };
    assert_eq!(live, json!({"board": board}));

    send_request(
        &mut owner,
        "thread/unsubscribe",
        /*id*/ 4,
        Some(params.clone()),
    )
    .await?;
    let (reply, closed) =
        read_response_and_notification_for_method(&mut owner, /*id*/ 4, "thread/closed").await?;
    assert_eq!(reply.result, json!({"status": "unsubscribed"}));
    assert_eq!(closed.params, Some(params.clone()));
    send_request(
        &mut observer,
        "thread/pins/read",
        /*id*/ 4,
        Some(params),
    )
    .await?;
    assert_eq!(
        read_response_for_id(&mut observer, /*id*/ 4).await?.result,
        live
    );
    process.kill().await?;
    Ok(())
}
