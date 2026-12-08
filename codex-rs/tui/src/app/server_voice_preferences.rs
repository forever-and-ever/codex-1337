//! Connection-owned account voice settings and acknowledgement read-back.
use super::App;
use super::AppServerRequestHandle;
use super::ClientRequest;
use super::ConnectionMutation;
use super::OperationReceipt;
use super::PendingSubmission;
use super::Result;
use super::ServerOperation;
use super::SubmissionRequest;
use super::ThreadId;
use super::TypedRequestError;
use super::Uuid;
use codex_app_server_protocol as api;

#[derive(Clone)]
pub(in crate::app) enum VoicePreferenceOperation {
    Open { origin: Option<ThreadId> },
    Save { voice: api::AccountVoiceOption },
    Confirm { voice: api::AccountVoiceOption },
}

impl VoicePreferenceOperation {
    pub(super) fn is_read_only(&self) -> bool {
        matches!(self, Self::Open { .. } | Self::Confirm { .. })
    }
}

#[derive(Debug)]
pub(in crate::app) enum VoicePreferenceReceipt {
    Choices(api::AccountVoiceSettingsReadResponse),
    Saved,
    Confirmed(api::AccountVoiceSettingsReadResponse),
}

pub(super) async fn send(
    handle: AppServerRequestHandle,
    id: Uuid,
    operation: VoicePreferenceOperation,
) -> Result<OperationReceipt, TypedRequestError> {
    let request_id = api::RequestId::String(format!("tui-voice-settings-{id}"));
    let receipt = match operation {
        VoicePreferenceOperation::Open { .. } => VoicePreferenceReceipt::Choices(
            handle
                .request_typed(ClientRequest::AccountVoiceSettingsRead {
                    request_id,
                    params: None,
                })
                .await?,
        ),
        VoicePreferenceOperation::Save { voice, .. } => {
            let _: api::AccountVoiceSettingsWriteResponse = handle
                .request_typed(ClientRequest::AccountVoiceSettingsWrite {
                    request_id,
                    params: api::AccountVoiceSettingsWriteParams { voice: voice.voice },
                })
                .await?;
            VoicePreferenceReceipt::Saved
        }
        VoicePreferenceOperation::Confirm { .. } => VoicePreferenceReceipt::Confirmed(
            handle
                .request_typed(ClientRequest::AccountVoiceSettingsRead {
                    request_id,
                    params: None,
                })
                .await?,
        ),
    };
    Ok(OperationReceipt::VoicePreference(receipt))
}

impl App {
    pub(super) fn continue_voice_preference(active: &mut PendingSubmission) -> bool {
        let SubmissionRequest::Operation(operation) = &mut active.request else {
            return false;
        };
        let ServerOperation::Connection(ConnectionMutation::Voice(preference)) = &mut **operation
        else {
            return false;
        };
        let VoicePreferenceOperation::Save { voice } = preference else {
            return false;
        };
        *preference = VoicePreferenceOperation::Confirm {
            voice: voice.clone(),
        };
        true
    }

    pub(super) fn finish_voice_preference(
        &mut self,
        operation: &VoicePreferenceOperation,
        receipt: VoicePreferenceReceipt,
    ) {
        match (operation, receipt) {
            (
                VoicePreferenceOperation::Open { origin },
                VoicePreferenceReceipt::Choices(settings),
            ) if *origin == self.current_displayed_thread_id() => {
                self.chat_widget.open_realtime_voices(settings);
            }
            (
                VoicePreferenceOperation::Confirm { voice, .. },
                VoicePreferenceReceipt::Confirmed(settings),
            ) => {
                if settings.selected == voice.voice {
                    self.chat_widget
                        .add_info_message(format!("Voice set to {}.", voice.name), None);
                } else {
                    self.chat_widget.add_error_message("Voice preference was saved but the server did not confirm the selected voice.".into());
                }
            }
            (_, VoicePreferenceReceipt::Saved) => {
                unreachable!("acknowledged preference write must advance to confirmation")
            }
            _ => {}
        }
    }
}
