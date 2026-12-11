//! Captures one model response on an inherited ephemeral fork before Core can act on it.
//! Opt-in text deltas are provisional. An owned task retains startup and cleanup.

use crate::connection_rpc_gate::ConnectionRpcGate;
#[path = "thread_sample_batch.rs"]
mod batch;
use crate::error_code::internal_error;
use crate::error_code::invalid_request;
use crate::outgoing_message::ConnectionRequestId;
use crate::outgoing_message::OutgoingMessageSender;
use crate::request_processors::build_legacy_api_turns_from_rollout_items;
pub(crate) use batch::SampleHandle;
use codex_app_server_protocol::JSONRPCErrorError;
use codex_app_server_protocol::ServerNotification;
use codex_app_server_protocol::ThreadSampleParams;
use codex_app_server_protocol::ThreadSampleResponse;
use codex_app_server_protocol::ThreadSampleTextDeltaNotification;
use codex_app_server_protocol::TurnStatus;
use codex_core::CodexThread;
use codex_core::ForkSnapshot;
use codex_core::ThreadManager;
use codex_core::config::Config;
use codex_extension_api::ModelRequestContributor;
use codex_extension_api::ModelRequestInput;
use codex_extension_api::ModelRequestKind;
use codex_extension_api::ModelResponseInterceptor;
use codex_extension_api::ModelResponseStream;
use codex_extension_api::ResponseEvent;
use codex_features::Feature;
use codex_model_provider_info::ModelProviderAdapter;
use codex_models_manager::manager::RefreshStrategy;
use codex_otel::auth_storage::AuthStorageOriginator;
use codex_protocol::models::ContentItem;
use codex_protocol::models::MessagePhase;
use codex_protocol::models::ResponseItem;
use codex_protocol::openai_models::CatalogModel;
use codex_protocol::openai_models::ModelOrigin;
use codex_protocol::protocol::AdditionalContextEntry;
use codex_protocol::protocol::AdditionalContextKind;
use codex_protocol::protocol::AgentStatus;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::SessionSource;
use codex_protocol::protocol::ThreadHistoryMode;
use codex_protocol::protocol::ThreadSettingsOverrides;
use codex_protocol::protocol::ThreadSource;
use codex_protocol::protocol::W3cTraceContext;
use codex_protocol::turn_input::StartIfIdleSubmission;
use codex_protocol::turn_input::TurnInputRequest;
use codex_protocol::turn_input::TurnStartOptions;
use codex_protocol::user_input::UserInput;
use codex_rollout::InitialHistory;
use codex_rollout::ResumedHistory;
use codex_thread_store::ListTurnsParams;
use codex_thread_store::LoadThreadHistoryParams;
use codex_thread_store::SortDirection;
use codex_thread_store::StoredTurnItemsView;
use codex_thread_store::StoredTurnStatus;
use codex_thread_store::ThreadStore;
use futures::StreamExt;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::sync::oneshot;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

const SAMPLE_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_OUTPUT_BYTES: usize = 64 * 1024;
const THREAD_SNAPSHOT_NOTE: &str = concat!(
    "\nThis snapshot is a copy of the source thread’s history taken while its turn was still running. ",
    "Making the copy did not stop the source turn. ",
    "A tool call that was pending at capture may appear as \"aborted\" in this copy.\n",
);
type SampleResult = Result<ThreadSampleResponse, JSONRPCErrorError>;

/// Marks private sample children from startup through cleanup.
pub(crate) struct SampleThread;

pub(crate) struct SampleTask {
    pub(crate) manager: Arc<ThreadManager>,
    pub(crate) store: Arc<dyn ThreadStore>,
    pub(crate) parent: Arc<CodexThread>,
    pub(crate) samples: Arc<SampleResponseRegistry>,
    pub(crate) params: ThreadSampleParams,
    pub(crate) trace: Option<W3cTraceContext>,
    pub(crate) cancellation: CancellationToken,
}

async fn resolve_sample_model(
    thread: &CodexThread,
    config: &Config,
    inherited: &str,
    requested: Option<&str>,
) -> Result<CatalogModel, JSONRPCErrorError> {
    let alternate = requested.filter(|requested| *requested != inherited);
    if alternate.is_some()
        && config.model_provider.adapter != ModelProviderAdapter::OpenaiCompatible
    {
        return Err(invalid_request(
            "this source provider does not support sampling with a different model",
        ));
    }
    let models = thread
        .models_manager(config)
        .await
        .map_err(invalid_request)?;
    let models_config = config.to_models_manager_config();
    let source_model = models.get_model_info(inherited, &models_config).await;
    let Some(requested) = alternate else {
        return Ok(source_model);
    };
    // Metadata lookup accepts generic or prefix matches; only exact entries in the
    // auth-filtered catalog with admitted provenance can authorize an override.
    let available = models
        .list_models(RefreshStrategy::Offline, config.http_client_factory())
        .await;
    let target = models.get_model_info(requested, &models_config).await;
    if !available.iter().any(|preset| preset.model == requested)
        || !matches!(
            target.origin,
            ModelOrigin::Provider | ModelOrigin::ExplicitConfig
        )
    {
        return Err(invalid_request(
            "sample model is not available for the source provider and account",
        ));
    }
    if target.use_responses_lite != source_model.use_responses_lite {
        return Err(invalid_request(
            "sample model uses a different request protocol from the source model",
        ));
    }
    Ok(target)
}

pub(crate) async fn generate_sample(
    task: SampleTask,
    tasks: &TaskTracker,
    rpc_gate: Arc<ConnectionRpcGate>,
    outgoing: &OutgoingMessageSender,
    request_id: &ConnectionRequestId,
) -> SampleResult {
    if task
        .parent
        .thread_settings_snapshot()
        .await
        .openrouter_transport
        == codex_protocol::openrouter::OpenRouterTransport::Batch
    {
        return Err(invalid_request(
            "Use thread/sample/start and thread/sample/read for a batch sample.",
        ));
    }
    let deadline = Instant::now() + SAMPLE_TIMEOUT;
    if task.params.expected_turn_id.trim().is_empty() || task.params.prompt.trim().is_empty() {
        return Err(invalid_request(
            "thread/sample requires a nonblank expectedTurnId and prompt",
        ));
    }
    let (sender, receiver) = oneshot::channel();
    let (delta_sender, deltas) = task
        .params
        .stream
        .then(|| mpsc::channel(/*buffer*/ 16))
        .unzip();
    let cancellation = task.cancellation.clone();
    let originator = AuthStorageOriginator::current();
    tasks.spawn(async move {
        rpc_gate
            .run(originator.scope(async move {
                let result = Box::pin(task.run(deadline, SampleDelivery::Live(delta_sender))).await;
                let _ = sender.send(result);
            }))
            .await;
    });
    // The request owns delivery so deltas are queued before its final reply and stop on timeout.
    tokio::time::timeout_at(deadline, async {
        if let Some(mut deltas) = deltas {
            cancellation
                .run_until_cancelled(async {
                    while let Some(delta) = deltas.recv().await {
                        outgoing
                            .send_server_notification_to_connections(
                                &[request_id.connection_id],
                                ServerNotification::ThreadSampleTextDelta(
                                    ThreadSampleTextDeltaNotification {
                                        request_id: request_id.request_id.clone(),
                                        delta,
                                    },
                                ),
                            )
                            .await;
                    }
                })
                .await;
        }
        receiver
            .await
            .map_err(|_| internal_error("sample task stopped"))?
    })
    .await
    .map_err(|_| internal_error("sample timed out"))?
}

enum SampleDelivery<'a> {
    Live(Option<mpsc::Sender<String>>),
    Durable(&'a SampleHandle),
}

impl SampleTask {
    async fn run(self, deadline: Instant, delivery: SampleDelivery<'_>) -> SampleResult {
        let (durable, delta_sender) = match delivery {
            SampleDelivery::Live(sender) => (None, sender),
            SampleDelivery::Durable(handle) => (Some(handle), None),
        };
        let Self {
            manager,
            store,
            parent,
            samples,
            params,
            trace,
            cancellation,
        } = self;
        let id = parent.startup_metadata().thread_id;
        if !params.allow_in_progress_turn && parent.agent_status().await == AgentStatus::Running {
            return Err(invalid_request("sample source must be idle"));
        }
        let snapshot = parent.config_snapshot().await;
        if snapshot.ephemeral || snapshot.session_source.is_non_root_agent() {
            return Err(invalid_request(
                "sample source must be a persistent root thread",
            ));
        }
        let parent_history = parent.conversation_history_snapshot().await;
        let unchanged = (durable.is_some() && !params.allow_in_progress_turn)
            .then(|| SampleHandle::source_stamp(parent_history.as_ref()))
            .transpose()?;
        let revision = parent_history.history_version();
        parent
            .flush_rollout()
            .await
            .map_err(|error| internal_error(error.to_string()))?;
        let history = store
            .load_latest_model_context(LoadThreadHistoryParams {
                thread_id: id,
                include_archived: false,
            })
            .await
            .map_err(|error| invalid_request(error.to_string()))?;
        let latest_turn_in_progress = match snapshot.history_mode {
            ThreadHistoryMode::Legacy => build_legacy_api_turns_from_rollout_items(&history.items)
                .last()
                .filter(|turn| turn.id == params.expected_turn_id)
                .map(|turn| turn.status == TurnStatus::InProgress),
            // Paginated context can omit the turn start. Use the status observed at admission.
            ThreadHistoryMode::Paginated => store
                .list_turns(ListTurnsParams {
                    thread_id: id,
                    include_archived: false,
                    cursor: None,
                    page_size: 1,
                    sort_direction: SortDirection::Desc,
                    items_view: StoredTurnItemsView::NotLoaded,
                })
                .await
                .map_err(|error| invalid_request(error.to_string()))?
                .turns
                .first()
                .filter(|turn| turn.turn_id == params.expected_turn_id)
                .map(|turn| turn.status == StoredTurnStatus::InProgress),
        };
        let Some(source_in_progress) =
            latest_turn_in_progress.filter(|running| !running || params.allow_in_progress_turn)
        else {
            return Err(invalid_request(if params.allow_in_progress_turn {
                "sample source turn must be the latest turn"
            } else {
                "sample source turn must be the latest finished turn"
            }));
        };
        let (mut options, settings) = Box::pin(async {
            manager
                .fork_options_from_parent(id)
                .await
                .map(|(options, settings)| (Box::new(options), Box::new(settings)))
        })
        .await
        .map_err(|error| internal_error(error.to_string()))?;
        let inherited = options.config.model.clone().unwrap_or(snapshot.model);
        let model = resolve_sample_model(
            &parent,
            &options.config,
            &inherited,
            params.model.as_deref(),
        )
        .await?;
        options.config.ephemeral = true;
        if matches!(&params.thread_source, Some(codex_app_server_protocol::ThreadSource::Feature(name)) if name == "composer_predictions")
            && params.turn_trigger.as_deref() == Some("composer_predictions")
            && options
                .config
                .features
                .enabled(Feature::DaybreakProgramPropagation)
            && parent.daybreak_program_propagation_enrolled()
            && let Some(metadata) = &params.responsesapi_client_metadata
        {
            let thread_id = metadata.get("prediction_source_thread_id");
            let turn_id = metadata.get("prediction_source_turn_id");
            if thread_id.is_some() || turn_id.is_some() {
                if thread_id != Some(&params.thread_id) || turn_id != Some(&params.expected_turn_id)
                {
                    return Err(invalid_request(
                        "prediction source must match sample source",
                    ));
                }
                codex_core::cyber_access_program::prepare_prediction(
                    &parent,
                    &params.expected_turn_id,
                    &model.slug,
                    &mut options,
                )
                .await
                .map_err(|error| invalid_request(error.to_string()))?;
            }
        }
        if params.allow_in_progress_turn {
            // Mid-turn copy receives a custom interruption marker THREAD_SNAPSHOT_NOTE
            // instead of default interrupt message
            options.config.agent_interrupt_message_enabled = false;
        }
        options
            .config
            .features
            .enable(Feature::ReasoningEffortOverride)
            .map_err(|error| invalid_request(error.to_string()))?;
        if let Some(interrupt_on_cancel) = params.interrupt_on_cancel {
            options
                .config
                .features
                .set_enabled(Feature::InterruptOnCancel, interrupt_on_cancel)
                .map_err(|error| invalid_request(error.to_string()))?;
        }
        options
            .thread_extension_init
            .insert(codex_core::compact::AutoCompactionDisabled);
        if params.disable_mcp
            && model.use_responses_lite
            && parent_history
                .items()
                .any(|item| matches!(item, ResponseItem::AdditionalTools { .. }))
        {
            options
                .thread_extension_init
                .insert(codex_core::McpServersDisabled);
        }
        options.thread_extension_init.insert(SampleThread);
        if durable.is_some() {
            options
                .thread_extension_init
                .insert(codex_core::OpenRouterSample(id));
        }
        let is_openai = options.config.model_provider.is_openai();
        options.session_source = Some(SessionSource::Custom("thread_sample".to_string()));
        options.thread_source = Some(
            params
                .thread_source
                .map(Into::into)
                .unwrap_or_else(|| ThreadSource::Feature("thread_sample".to_string())),
        );
        options.parent_trace = trace.clone();
        if cancellation.is_cancelled() {
            return Err(internal_error("sample canceled"));
        }
        if Instant::now() >= deadline {
            return Err(internal_error("sample timed out"));
        }
        // Do not cancel startup by dropping it: the owner must reclaim a partially initialized fork.
        let fork = Box::pin(manager.fork_thread_from_history(
            ForkSnapshot::Interrupted,
            *options,
            InitialHistory::Resumed(ResumedHistory {
                history_revision: history.revision,
                conversation_id: id,
                history: Arc::new(history.items),
                rollout_path: None,
            }),
        ))
        .await
        .map_err(|error| internal_error(format!("sample fork failed: {error}")))?;
        let (sender, mut receiver) = oneshot::channel();
        samples
            .captures
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(
                fork.thread_id.to_string(),
                Arc::new(SampleCapture {
                    result: Mutex::new(Some(sender)),
                    deltas: delta_sender,
                }),
            );
        let sample = async {
            if let Some(handle) = durable {
                handle.bind(fork.thread_id, unchanged)?;
            }
            Box::pin(fork.thread.restore_thread_settings(*settings))
                .await
                .map_err(|error| internal_error(error.to_string()))?;
            let model = if let Some(requested) = params.model.as_deref().filter(|m| *m != inherited)
            {
                // The parent can switch accounts after capture. The fork has the frozen
                // credentials that will actually send the sample.
                let config = fork.thread.config().await;
                let target =
                    resolve_sample_model(&fork.thread, &config, &inherited, Some(requested))
                        .await?;
                if target.use_responses_lite != model.use_responses_lite {
                    return Err(invalid_request(
                        "sample model request protocol changed during startup",
                    ));
                }
                target
            } else {
                model
            };
            let mut input = TurnInputRequest::user_input(vec![UserInput::Text {
                text: params.prompt,
                text_elements: Vec::new(),
            }])
            .with_thread_settings(ThreadSettingsOverrides {
                model: params.model,
                openrouter_transport: durable
                    .map(|_| codex_protocol::openrouter::OpenRouterTransport::Batch),
                effort: params
                    .effort
                    .filter(|_| model.supports_reasoning_effort_updates && is_openai)
                    .map(Some),
                ..Default::default()
            })
            .on_start(TurnStartOptions {
                turn_trigger: params.turn_trigger,
                ..Default::default()
            })
            .with_responses_metadata(params.responsesapi_client_metadata)
            .with_trace(trace);
            if source_in_progress {
                input.additional_context.get_or_insert_default().insert(
                    "thread_snapshot".to_string(),
                    AdditionalContextEntry::new(
                        THREAD_SNAPSHOT_NOTE.to_string(),
                        AdditionalContextKind::Application,
                    ),
                );
            }
            if !matches!(
                fork.thread
                    .start_turn_if_idle(input)
                    .await
                    .map_err(|error| internal_error(error.to_string()))?,
                StartIfIdleSubmission::Started { .. }
            ) {
                return Err(internal_error("sample turn was not admitted"));
            }
            loop {
                let event = tokio::select! {
                    biased;
                    result = &mut receiver => {
                        return result.map_err(|_| internal_error("sample request stopped"))?;
                    }
                    event = fork.thread.next_event() => {
                        event.map_err(|error| internal_error(error.to_string()))?
                    }
                };
                match event.msg {
                    EventMsg::TurnComplete(turn) => {
                        return Err(internal_error(turn.error.map_or_else(
                            || "sample completed without a response".to_string(),
                            |error| error.message,
                        )));
                    }
                    EventMsg::TurnAborted(_) | EventMsg::ShutdownComplete => {
                        return Err(internal_error("sample turn stopped"));
                    }
                    EventMsg::ExecApprovalRequest(_)
                    | EventMsg::ApplyPatchApprovalRequest(_)
                    | EventMsg::RequestPermissions(_)
                    | EventMsg::RequestUserInput(_)
                    | EventMsg::DynamicToolCallRequest(_)
                    | EventMsg::ElicitationRequest(_) => {
                        return Err(internal_error("sample turn requires client interaction"));
                    }
                    _ => {}
                }
            }
        };
        let result = tokio::select! {
            biased;
            _ = cancellation.cancelled() => Err(internal_error("sample canceled")),
            _ = tokio::time::sleep_until(deadline) => Err(internal_error("sample timed out")),
            result = sample => result,
        };
        let cleanup = fork.thread.shutdown_and_wait().await;
        manager
            .remove_thread_if_matches(&fork.thread_id, &fork.thread)
            .await;
        samples
            .captures
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&fork.thread_id.to_string());
        let mut response = result?;
        cleanup.map_err(|error| internal_error(error.to_string()))?;
        if !params.allow_in_progress_turn
            && parent
                .conversation_history_snapshot()
                .await
                .history_version()
                != revision
        {
            return Err(invalid_request("sample source changed"));
        }
        response.source_turn_id = params.expected_turn_id;
        Ok(response)
    }
}

#[derive(Debug, Default)]
pub(crate) struct SampleResponseRegistry {
    captures: Mutex<HashMap<String, Arc<SampleCapture>>>,
}

#[derive(Debug)]
struct SampleCapture {
    result: Mutex<Option<oneshot::Sender<SampleResult>>>,
    deltas: Option<mpsc::Sender<String>>,
}

impl ModelRequestContributor for SampleResponseRegistry {
    fn request(&self, input: ModelRequestInput<'_>) -> Option<Box<dyn ModelResponseInterceptor>> {
        if input.kind != ModelRequestKind::Generation {
            return None;
        }
        self.captures
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(input.thread_id)
            .cloned()
            .map(|capture| {
                Box::new(SampleInterceptor { capture }) as Box<dyn ModelResponseInterceptor>
            })
    }
}

struct SampleInterceptor {
    capture: Arc<SampleCapture>,
}

impl ModelResponseInterceptor for SampleInterceptor {
    fn intercept(self: Box<Self>, upstream: ModelResponseStream) -> ModelResponseStream {
        Box::pin(futures::stream::once(async move {
            let result = collect_response(upstream, self.capture.deltas.as_ref()).await;
            if let Some(sender) = self
                .capture
                .result
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
            {
                let _ = sender.send(result);
            }
            // Completion permits Stop hooks; EOF triggers stream recovery. Wait for owner cleanup.
            std::future::pending().await
        }))
    }
}

async fn collect_response(
    mut upstream: ModelResponseStream,
    deltas: Option<&mpsc::Sender<String>>,
) -> SampleResult {
    let mut text = String::new();
    let mut text_only = true;
    let mut streamed_items = HashMap::new();
    let mut streamed_bytes = 0usize;
    while let Some(event) = upstream.next().await {
        let event = event.map_err(|error| internal_error(format!("sample failed: {error}")))?;
        let mut delta = String::new();
        let mut append_to = None;
        match event {
            ResponseEvent::OutputItemAdded(ResponseItem::Message {
                id: Some(id),
                role,
                phase,
                content,
                ..
            }) if deltas.is_some()
                && text_only
                && role == "assistant"
                && phase != Some(MessagePhase::Commentary) =>
            {
                streamed_items.insert(id.clone(), String::new());
                append_to = Some(id);
                delta = content
                    .into_iter()
                    .filter_map(|item| match item {
                        ContentItem::OutputText { text, .. } => Some(text),
                        _ => None,
                    })
                    .collect();
            }
            ResponseEvent::OutputTextDelta {
                item_id,
                delta: part,
            } if streamed_items.contains_key(&item_id) => {
                append_to = Some(item_id);
                delta = part;
            }
            ResponseEvent::OutputItemDone(ResponseItem::Message {
                id,
                phase: Some(MessagePhase::Commentary),
                ..
            }) => {
                if let Some(id) = id {
                    streamed_items.remove(&id);
                }
            }
            ResponseEvent::OutputItemDone(ResponseItem::Message {
                id, role, content, ..
            }) if role == "assistant" => {
                let prefix = id.and_then(|id| streamed_items.remove(&id));
                let start = text.len();
                for item in content {
                    match item {
                        ContentItem::OutputText { text: part, .. } => {
                            if text.len().saturating_add(part.len()) > MAX_OUTPUT_BYTES {
                                return Err(internal_error("sample output exceeds limit"));
                            }
                            text.push_str(&part);
                        }
                        _ => text_only = false,
                    }
                }
                // A provider can supply the whole message only when its item finishes.
                if text_only
                    && deltas.is_some()
                    && let Some(tail) =
                        text[start..].strip_prefix(prefix.as_deref().unwrap_or_default())
                {
                    delta = tail.to_owned();
                }
            }
            ResponseEvent::OutputItemDone(ResponseItem::Reasoning { .. }) => {}
            ResponseEvent::OutputItemDone(_)
            | ResponseEvent::OutputItemAdded(
                ResponseItem::FunctionCall { .. }
                | ResponseItem::CustomToolCall { .. }
                | ResponseItem::LocalShellCall { .. }
                | ResponseItem::ToolSearchCall { .. },
            ) => text_only = false,
            ResponseEvent::Completed {
                response_id,
                token_usage,
                ..
            } => {
                return Ok(ThreadSampleResponse {
                    source_turn_id: String::new(),
                    response_id,
                    text: (text_only && !text.trim().is_empty()).then_some(text),
                    input_tokens: token_usage.as_ref().map(|usage| usage.input_tokens),
                    cached_input_tokens: token_usage
                        .as_ref()
                        .map(|usage| usage.cached_input_tokens),
                    output_tokens: token_usage.as_ref().map(|usage| usage.output_tokens),
                });
            }
            _ => {}
        }
        if let Some(deltas) = deltas
            && !delta.is_empty()
        {
            streamed_bytes = streamed_bytes.saturating_add(delta.len());
            if streamed_bytes > MAX_OUTPUT_BYTES {
                return Err(internal_error("sample output exceeds limit"));
            }
            if let Some(item) = append_to.and_then(|id| streamed_items.get_mut(&id)) {
                item.push_str(&delta);
            }
            let _ = deltas.send(delta).await;
        }
    }
    Err(internal_error("sample stream ended before completion"))
}
