//! Realtime signaling carries the producing attempt through preparation and delivery.

use super::App;
use super::ClientRequest;
use super::OperationReceipt;
use super::Result;
use super::SubmissionFailure;
use super::ThreadId;
use super::TypedRequestError;
use super::Uuid;
use codex_app_server_client::AppServerRequestHandle;
use codex_app_server_protocol as api;

#[derive(Clone, Copy, Debug)]
pub(in crate::app) struct RealtimeIdentity {
    pub(in crate::app) attempt_id: u64,
    pub(in crate::app) input_generation: u64,
}

#[derive(Clone)]
pub(in crate::app) enum RealtimeOperation {
    Start {
        identity: RealtimeIdentity,
        params: Box<api::ThreadRealtimeStartParams>,
    },
    Speech {
        identity: RealtimeIdentity,
        delivery_id: u64,
        text: String,
    },
}

impl RealtimeOperation {
    pub(super) fn identity(&self) -> RealtimeIdentity {
        match self {
            Self::Start { identity, .. } | Self::Speech { identity, .. } => *identity,
        }
    }

    pub(super) fn label(&self) -> &'static str {
        match self {
            Self::Start { .. } => "Starting voice mode",
            Self::Speech { .. } => "Delivering voice response",
        }
    }
}

pub(super) async fn send(
    handle: AppServerRequestHandle,
    thread_id: ThreadId,
    id: Uuid,
    operation: RealtimeOperation,
) -> Result<OperationReceipt, TypedRequestError> {
    let request_id = api::RequestId::String(format!("tui-operation-{id}"));
    match operation {
        RealtimeOperation::Start { params, .. } => {
            let _: api::ThreadRealtimeStartResponse = handle
                .request_typed(ClientRequest::ThreadRealtimeStart {
                    request_id,
                    params: *params,
                })
                .await?;
            Ok(OperationReceipt::RealtimeStarted)
        }
        RealtimeOperation::Speech { text, .. } => {
            let _: api::ThreadRealtimeAppendSpeechResponse = handle
                .request_typed(ClientRequest::ThreadRealtimeAppendSpeech {
                    request_id,
                    params: api::ThreadRealtimeAppendSpeechParams {
                        thread_id: thread_id.to_string(),
                        text,
                    },
                })
                .await?;
            Ok(OperationReceipt::RealtimeSpeechAccepted)
        }
    }
}

pub(in crate::app) fn start_params(
    thread_id: ThreadId,
    offer_sdp: String,
    model: Option<String>,
) -> api::ThreadRealtimeStartParams {
    api::ThreadRealtimeStartParams {
        thread_id: thread_id.to_string(),
        client_managed_handoffs: Some(true),
        delegation_ack_filler: None,
        flush_transcript_tail_on_session_end: None,
        codex_responses_as_items: None,
        codex_response_item_prefix: None,
        codex_response_handoff_mode: None,
        backend_reasoning_status: false,
        codex_response_handoff_channel_prefixes: None,
        model,
        output_modality: codex_protocol::protocol::RealtimeOutputModality::Audio,
        include_startup_context: Some(false),
        initial_items: None,
        realtime_start_instructions: None,
        realtime_end_instructions: None,
        prompt: None,
        realtime_session_id: None,
        transport: Some(api::ThreadRealtimeStartTransport::Webrtc { sdp: offer_sdp }),
        version: Some(codex_protocol::protocol::RealtimeConversationVersion::V3),
        voice_session_id: None,
    }
}

impl App {
    pub(super) fn realtime_operation_is_current(
        &mut self,
        thread_id: ThreadId,
        operation: &RealtimeOperation,
    ) -> bool {
        let Some(widget) = self.voice_widget_for_thread(thread_id) else {
            return false;
        };
        let identity = operation.identity();
        match operation {
            RealtimeOperation::Start { .. } => widget.is_starting_realtime_attempt(
                thread_id,
                identity.attempt_id,
                identity.input_generation,
            ),
            RealtimeOperation::Speech { delivery_id, .. } => {
                widget.has_pending_realtime_speech(*delivery_id)
                    && widget.is_current_realtime_attempt(
                        thread_id,
                        identity.attempt_id,
                        identity.input_generation,
                    )
            }
        }
    }

    pub(super) fn cancel_unsent_realtime_operation(
        &mut self,
        thread_id: ThreadId,
        operation: &RealtimeOperation,
    ) {
        let Some(widget) = self.voice_widget_for_thread(thread_id) else {
            return;
        };
        match operation {
            RealtimeOperation::Speech { delivery_id, .. } => {
                widget.restore_undelivered_realtime_speech(*delivery_id);
            }
            RealtimeOperation::Start { identity, .. } => {
                widget.reject_unsent_realtime_start(
                    thread_id,
                    identity.attempt_id,
                    "Voice preparation canceled before signaling was sent.".into(),
                );
            }
        }
    }

    pub(super) fn reject_realtime_operation(
        &mut self,
        thread_id: ThreadId,
        operation: &RealtimeOperation,
        failure: &SubmissionFailure,
    ) {
        let current = self.realtime_operation_is_current(thread_id, operation);
        let Some(widget) = self.voice_widget_for_thread(thread_id) else {
            return;
        };
        let mut message = match failure {
            SubmissionFailure::Rejected(error) => format!("{} failed: {error}", operation.label()),
            SubmissionFailure::Uncertain(error) => format!(
                "{} outcome is unknown: {error}. No retry was sent.",
                operation.label()
            ),
            SubmissionFailure::TimedOut | SubmissionFailure::Cancelled => format!(
                "{} acknowledgement timed out; no retry was sent.",
                operation.label()
            ),
        };
        if !matches!(failure, SubmissionFailure::Rejected(_)) {
            message.push_str(" Close and reopen this TUI to resynchronize voice status; the earlier request may still complete. A stop acknowledgement cannot settle the earlier unknown signal.");
        }
        match operation {
            RealtimeOperation::Speech { delivery_id, .. } => {
                if matches!(failure, SubmissionFailure::Rejected(_)) {
                    widget.restore_undelivered_realtime_speech(*delivery_id);
                } else {
                    widget.mark_realtime_speech_uncertain(*delivery_id);
                }
                if current && let SubmissionFailure::Rejected(error) = failure {
                    widget.on_realtime_error(
                        format!("thread/realtime/appendSpeech failed in TUI: {error}"),
                        crate::chatwidget::RealtimeFailureCause::SpeechDelivery,
                    );
                } else {
                    widget.add_error_message(message);
                }
            }
            RealtimeOperation::Start { identity, .. }
                if matches!(failure, SubmissionFailure::Rejected(_)) =>
            {
                let SubmissionFailure::Rejected(error) = failure else {
                    unreachable!()
                };
                widget.reject_unsent_realtime_start(
                    thread_id,
                    identity.attempt_id,
                    format!("thread/realtime/start failed in TUI: {error}"),
                );
            }
            // Do not reset a possibly-started session as though it were definitively unsent.
            RealtimeOperation::Start { .. } => widget.add_error_message(message),
        }
    }
}
