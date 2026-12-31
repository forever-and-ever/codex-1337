//! Each backend owns an independent app-server connection and UI socket. Dropping a
//! UI connection (including on reload) does not detach that app-server connection.
//!
//! Requests admitted by an old connection run to completion; they are never replayed.
//! Replies return to their originating connection; temporary config/history connections
//! coexist with the main UI. Notifications fan out through bounded, nonblocking queues:
//! a stalled connection is dropped alone and can reattach to hydrate history.
//! Pending server requests are retained until explicitly answered. The supervisor, not
//! this asynchronous transport, owns the reload deadline.

use super::control;
use codex_app_server_client::AppServerEvent;
use codex_app_server_client::RemoteAppServerClient;
use codex_app_server_client::RemoteAppServerConnectArgs;
use codex_app_server_client::RemoteAppServerEndpoint;
use codex_app_server_client::SshAlias;
use codex_app_server_client::SshConnectionFailure;
use codex_app_server_client::ssh_connection_failure;
use codex_app_server_protocol::ClientNotification;
use codex_app_server_protocol::JSONRPCError;
use codex_app_server_protocol::JSONRPCErrorError;
use codex_app_server_protocol::JSONRPCMessage;
use codex_app_server_protocol::JSONRPCResponse;
use codex_app_server_protocol::RequestId;
use codex_app_server_protocol::ServerNotification;
use futures::SinkExt;
use futures::StreamExt;
use serde_json::Value;
use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::time::Duration;
use tokio::net::UnixListener;
use tokio::sync::mpsc;
use tokio::sync::oneshot;
use tokio::task::JoinSet;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_util::sync::CancellationToken;
use tokio_util::sync::DropGuard;

const MAILBOX: usize = 256;

pub(super) struct Connect {
    pub(super) endpoint: RemoteAppServerEndpoint,
    pub(super) reply: oneshot::Sender<control::Response>,
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum RouteKey {
    Primary,
    Ssh(SshAlias),
}

#[derive(Clone, Copy)]
enum Socket {
    Primary,
    Ssh(u64),
}

impl Socket {
    fn name(self) -> String {
        match self {
            Self::Primary => "server.sock".into(),
            Self::Ssh(slot) => ssh_socket_name(slot),
        }
    }

    fn response(self) -> control::Response {
        match self {
            Self::Primary => control::Response::Ok,
            Self::Ssh(slot) => control::Response::Connected(slot),
        }
    }
}

pub(super) fn ssh_socket_name(slot: u64) -> String {
    format!("s{slot}.sock")
}

pub(super) async fn route(
    directory: PathBuf,
    codex_home: PathBuf,
    explicit_ssh: Option<SshAlias>,
    mut requests: mpsc::Receiver<Connect>,
) {
    let mut routes = HashMap::<RouteKey, mpsc::Sender<Command>>::new();
    let mut tasks = JoinSet::new();
    let shutdown = CancellationToken::new();
    let mut slots = 0;
    loop {
        tokio::select! {
            Some(result) = tasks.join_next() => {
                match result {
                    Ok((key, Some(error))) => {
                        routes.remove(&key);
                        tracing::warn!(%error, "UI broker listener stopped");
                    }
                    Ok((_, None)) => {}
                    Err(error) => tracing::warn!(%error, "UI broker task stopped"),
                }
            }
            request = requests.recv() => {
                let Some(request) = request else { break };
                let key = match &request.endpoint {
                    RemoteAppServerEndpoint::Ssh { alias } => {
                        if explicit_ssh.as_ref() != Some(alias) {
                            match crate::ssh_backends::user_ssh_aliases(&codex_home) {
                                Ok(aliases) if aliases.contains(alias) => {}
                                Ok(_) => {
                                    let _ = request.reply.send(control::Response::SshActionRequired(
                                        format!("SSH backend @{alias} is not configured"),
                                    ));
                                    continue;
                                }
                                Err(error) => {
                                    let _ = request.reply.send(control::Response::SshActionRequired(
                                        format!("Unable to read configured SSH backends: {error}"),
                                    ));
                                    continue;
                                }
                            }
                        }
                        RouteKey::Ssh(alias.clone())
                    }
                    _ => RouteKey::Primary,
                };
                let commands = match routes.entry(key.clone()) {
                    std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                    std::collections::hash_map::Entry::Vacant(entry) => {
                        let socket = match key {
                            RouteKey::Primary => Socket::Primary,
                            RouteKey::Ssh(_) => {
                                slots += 1;
                                Socket::Ssh(slots)
                            }
                        };
                        let name = match &key {
                            RouteKey::Ssh(alias) => alias.land_socket_name(),
                            RouteKey::Primary => None,
                        }.unwrap_or_else(|| socket.name());
                        let listener = match UnixListener::bind(directory.join(name)) {
                            Ok(listener) => listener,
                            Err(error) => {
                                let _ = request.reply.send(control::Response::Error(format!(
                                    "Unable to bind app-server broker socket: {error}"
                                )));
                                continue;
                            }
                        };
                        entry.insert(spawn_route(
                            &mut tasks, key, socket, listener, shutdown.clone(),
                        ))
                    }
                };
                if let Err(error) = commands.try_send(Command::Connect(request)) {
                    let Command::Connect(request) = error.into_inner() else { unreachable!() };
                    let _ = request.reply.send(control::Response::Error(
                        "App-server broker unavailable".into()
                    ));
                }
            }
        }
    }
    shutdown.cancel();
    while tasks.join_next().await.is_some() {}
}

fn spawn_route(
    tasks: &mut JoinSet<(RouteKey, Option<io::Error>)>,
    key: RouteKey,
    socket: Socket,
    listener: UnixListener,
    shutdown: CancellationToken,
) -> mpsc::Sender<Command> {
    let (commands, inbound) = mpsc::channel(MAILBOX);
    let connections = commands.clone();
    tasks.spawn(async move {
        let mut upstream = None;
        let error = tokio::select! {
            biased;
            () = shutdown.cancelled() => None,
            result = listen(listener, connections) => {
                result.err()
            }
            () = run(socket, inbound, &mut upstream) => {
                Some(io::Error::other("broker command receiver stopped"))
            }
        };
        if let Some(client) = upstream {
            // The CLI exits the host process immediately afterwards. Give the
            // owner a chance to close its transport and reap the SSH child first.
            let _ = tokio::time::timeout(Duration::from_secs(/*secs*/ 4), client.shutdown()).await;
        }
        (key, error)
    });
    commands
}

struct Connection {
    initialized: bool,
    writer: mpsc::Sender<Message>,
    close: oneshot::Sender<CloseFrame>,
    _disconnect: DropGuard,
}

enum Command {
    Connect(Connect),
    Attach(u64, Connection),
    Input(u64, JSONRPCMessage),
    Detach(u64),
}

async fn listen(listener: UnixListener, commands: mpsc::Sender<Command>) -> io::Result<()> {
    let mut connection = 0;
    let mut peers = JoinSet::new();
    loop {
        let (stream, _) = tokio::select! {
            Some(_) = peers.join_next() => continue,
            stream = listener.accept() => stream?,
        };
        connection += 1;
        let commands = commands.clone();
        peers.spawn(async move {
            let Ok(socket) = tokio_tungstenite::accept_async(stream).await else {
                return;
            };
            let (mut sink, mut source) = socket.split();
            let (output, mut writes) = mpsc::channel(MAILBOX);
            let (close, mut closing) = oneshot::channel();
            let disconnect = CancellationToken::new();
            let writer = Connection {
                initialized: false,
                writer: output,
                close,
                _disconnect: disconnect.clone().drop_guard(),
            };
            if commands
                .send(Command::Attach(connection, writer))
                .await
                .is_err()
            {
                return;
            }
            let forwarding = async {
                loop {
                    tokio::select! {
                        message = writes.recv() => match message {
                            Some(message) => { if sink.send(message).await.is_err() { break } },
                            _ => break,
                        },
                        message = source.next() => match message {
                            Some(Ok(Message::Text(text))) => {
                                let Ok(message) = serde_json::from_str(&text) else { break };
                                if commands.send(Command::Input(connection, message)).await.is_err() {
                                    break;
                                }
                            }
                            Some(Ok(Message::Ping(bytes))) => {
                                if sink.send(Message::Pong(bytes)).await.is_err() { break }
                            }
                            Some(Ok(Message::Pong(_))) => {},
                            _ => break,
                        }
                    }
                }
            };
            tokio::select! {
                biased;
                () = disconnect.cancelled() => {
                    if let Ok(close) = closing.try_recv() {
                        let _ = tokio::time::timeout(
                            Duration::from_secs(/*secs*/ 1),
                            sink.send(Message::Close(Some(close))),
                        ).await;
                    }
                },
                () = forwarding => {},
            }
            let _ = commands.send(Command::Detach(connection)).await;
        });
    }
}

async fn run(
    socket: Socket,
    mut commands: mpsc::Receiver<Command>,
    upstream: &mut Option<RemoteAppServerClient>,
) {
    let mut connected_endpoint = None;
    let mut ui = HashMap::<u64, Connection>::new();
    let mut account: Option<codex_app_server_protocol::AccountUpdatedNotification> = None;
    let mut pending = HashMap::<RequestId, Value>::new();
    let mut request_sequence: u64 = 0;
    let (results, mut replies) = mpsc::channel::<(u64, JSONRPCMessage)>(MAILBOX);
    let mut in_flight = JoinSet::new();
    loop {
        tokio::select! {
            command = commands.recv() => match command {
                Some(Command::Connect(Connect { endpoint, mut reply })) => {
                    if connected_endpoint.as_ref().is_some_and(|connected| connected != &endpoint) {
                        let _ = reply.send(control::Response::Error(
                            "A reload cannot change this terminal's primary app server".into(),
                        ));
                        continue;
                    }
                    if upstream.is_some() {
                        let _ = reply.send(socket.response());
                        continue;
                    }
                    let connecting = RemoteAppServerClient::connect(RemoteAppServerConnectArgs {
                        endpoint: endpoint.clone(),
                        client_name: "codex-tui".into(),
                        client_version: env!("CARGO_PKG_VERSION").into(),
                        experimental_api: true,
                        mcp_server_openai_form_elicitation: false,
                        required_human_approval: true,
                        opt_out_notification_methods: Vec::new(),
                        channel_capacity: MAILBOX,
                    });
                    let result = tokio::select! {
                        () = reply.closed() => continue,
                        result = connecting => result,
                    };
                    match result {
                        Ok(client) => {
                            account = None;
                            *upstream = Some(client);
                            connected_endpoint = Some(endpoint);
                            let _ = reply.send(socket.response());
                        }
                        Err(error) => {
                            let response = match socket {
                                // WebSocket endpoints can carry credentials.
                                Socket::Primary => control::Response::Error(
                                    "Unable to connect to app server".into(),
                                ),
                                Socket::Ssh(_) if ssh_connection_failure(&error)
                                    == Some(SshConnectionFailure::ActionRequired) =>
                                {
                                    control::Response::SshActionRequired(error.to_string())
                                }
                                Socket::Ssh(_) => control::Response::Error(error.to_string()),
                            };
                            let _ = reply.send(response);
                        }
                    }
                }
                Some(Command::Attach(connection, writer)) => {
                    ui.insert(connection, writer);
                }
                Some(Command::Detach(connection)) => {
                    ui.remove(&connection);
                }
                Some(Command::Input(connection, message)) => {
                    if !ui.contains_key(&connection) {
                        continue;
                    }
                    let Some(client) = upstream.as_ref() else { continue };
                    match message {
                        JSONRPCMessage::Request(request) if request.method == "initialize" => {
                            send(&mut ui, &Audience::Connection(connection), &JSONRPCMessage::Response(JSONRPCResponse {
                                id: request.id,
                                result: serde_json::json!({
                                    "userAgent": "codex-ui-host",
                                    "serverVersion": client.server_version(),
                                    "threadCoordination": client.supports_thread_coordination(),
                                    "serverBuildRevision": client.server_build_revision(),
                                    "codexHome": client.codex_home(),
                                    "platformFamily": client.platform_family(),
                                    "platformOs": client.platform_os(),
                                }),
                            }));
                        }
                        JSONRPCMessage::Request(mut request) => {
                            let id = request.id.clone();
                            request_sequence += 1;
                            request.id = RequestId::String(format!("ui-host-{request_sequence}"));
                            let handle = client.request_handle();
                            let results = results.clone();
                            in_flight.spawn(async move {
                                let result = handle.request_json_rpc(request).await;
                                let message = match result {
                                    Ok(Ok(result)) => JSONRPCMessage::Response(JSONRPCResponse { id, result }),
                                    Ok(Err(error)) => JSONRPCMessage::Error(JSONRPCError { id, error }),
                                    Err(error) => JSONRPCMessage::Error(JSONRPCError {
                                        id,
                                        error: JSONRPCErrorError {
                                            code: -32000,
                                            message: error.to_string(),
                                            data: None,
                                        },
                                    }),
                                };
                                let _ = results.send((connection, message)).await;
                            });
                        }
                        JSONRPCMessage::Notification(notification) => {
                            if notification.method == "initialized" {
                                if let Some(peer) = ui.get_mut(&connection)
                                    && !std::mem::replace(&mut peer.initialized, true)
                                    && let Some(snapshot) = &account
                                {
                                    send(&mut ui, &Audience::Connection(connection), &ServerNotification::AccountUpdated(snapshot.clone()));
                                }
                                for request in pending.values() { send(&mut ui, &Audience::Connection(connection), request); }
                            } else if let Ok(notification) = serde_json::to_value(notification)
                                .and_then(serde_json::from_value::<ClientNotification>) {
                                let _ = client.notify(notification).await;
                            }
                        }
                        JSONRPCMessage::Response(response) => {
                            if pending.contains_key(&response.id)
                                && client.resolve_server_request(response.id.clone(), response.result).await.is_ok()
                            {
                                pending.remove(&response.id);
                            }
                        }
                        JSONRPCMessage::Error(error) => {
                            if pending.contains_key(&error.id)
                                && client.request_handle().reject_server_request(error.id.clone(), error.error).await.is_ok()
                            {
                                pending.remove(&error.id);
                            }
                        }
                    }
                }
                None => break,
            },
            event = async {
                match upstream {
                    Some(client) => client.next_event().await,
                    None => std::future::pending().await,
                }
            } => match event {
                Some(AppServerEvent::ServerNotification(notification)) => {
                    if let ServerNotification::AccountUpdated(update) = notification.as_ref() {
                        send(&mut ui, &Audience::Initialized, &notification);
                        // New UIs need the current login, not the reason it last changed.
                        let mut snapshot = update.clone();
                        snapshot.reason = None;
                        account = Some(snapshot);
                    } else {
                        if let ServerNotification::ServerRequestResolved(value) = notification.as_ref() {
                            pending.remove(&value.request_id);
                        }
                        send(&mut ui, &Audience::All, &notification);
                    }
                }
                Some(AppServerEvent::ServerRequest(request)) => {
                    if let Ok(value) = serde_json::to_value(&request)
                        && let Some(id) = value.get("id").and_then(|id| serde_json::from_value(id.clone()).ok()) {
                            pending.insert(id, value.clone());
                            send(&mut ui, &Audience::All, &value);
                        }
                }
                Some(AppServerEvent::Disconnected { message }) => {
                    if matches!(socket, Socket::Ssh(_)) {
                        close(&mut ui, &message);
                    }
                    ui.clear();
                    *upstream = None;
                    pending.clear();
                }
                Some(AppServerEvent::Lagged { .. }) | None => {
                    ui.clear();
                    *upstream = None;
                    pending.clear();
                }
            },
            Some(_) = in_flight.join_next() => {},
            Some((connection, message)) = replies.recv() => {
                send(&mut ui, &Audience::Connection(connection), &message);
            }

        }
    }
}

fn close(ui: &mut HashMap<u64, Connection>, reason: &str) {
    // The close frame's 125-byte limit includes its two-byte code.
    let mut reason = reason.replace(char::is_control, " ");
    reason.truncate(reason.floor_char_boundary(123));
    let frame = CloseFrame {
        code: CloseCode::Away,
        reason: reason.into(),
    };
    for (_, peer) in ui.drain() {
        let _ = peer.close.send(frame.clone());
    }
}

enum Audience {
    Connection(u64),
    Initialized,
    All,
}

fn send(ui: &mut HashMap<u64, Connection>, audience: &Audience, value: &impl serde::Serialize) {
    let text = match serde_json::to_string(value) {
        Ok(text) => text,
        Err(error) => {
            tracing::warn!(%error, "Failed to serialize UI broker message");
            return;
        }
    };
    let message = Message::Text(text.into());
    ui.retain(|connection, peer| {
        if matches!(audience, Audience::Connection(target) if connection != target)
            || matches!(audience, Audience::Initialized) && !peer.initialized
        {
            return true;
        }
        peer.writer.try_send(message.clone()).is_ok()
    });
}

#[cfg(test)]
#[path = "broker_tests.rs"]
mod tests;
