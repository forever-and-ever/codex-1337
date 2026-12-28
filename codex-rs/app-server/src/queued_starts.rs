//! A request waiting for its serialization key is not running work.
//! On drain, refuse it even if the request ahead of it never returns.

use std::sync::Arc;

use codex_app_server_protocol::ClientRequest;
use codex_app_server_protocol::JSONRPCErrorError;

use super::BoxFutureUnit;
use super::QueuedInitializedRequest;
use super::RequestSerializationQueues;
use crate::error_code::server_draining_error;
use crate::outgoing_message::ConnectionRequestId;
use crate::outgoing_message::OutgoingMessageSender;
use crate::turn_admission::TurnAdmission;

pub(super) struct WaitingStart {
    admission: TurnAdmission,
    outgoing: Arc<OutgoingMessageSender>,
    id: ConnectionRequestId,
}

impl QueuedInitializedRequest {
    pub(crate) fn needs_admission(request: &ClientRequest) -> bool {
        matches!(
            request,
            ClientRequest::ServerRolloverCall { .. }
                | ClientRequest::ThreadStart { .. }
                | ClientRequest::ThreadFarm { .. }
                | ClientRequest::ThreadFork { .. }
                | ClientRequest::ThreadResume { .. }
                | ClientRequest::ThreadBranchesCheckout { .. }
                | ClientRequest::ThreadRevert { .. }
                | ClientRequest::ThreadSettingsUpdate { .. }
                | ClientRequest::ThreadExtensionAttach { .. }
                | ClientRequest::ThreadExtensionDetach { .. }
                | ClientRequest::ThreadEnvironmentAttach { .. }
                | ClientRequest::TurnSettingsUpdate { .. }
                | ClientRequest::ThreadDelete { .. }
                | ClientRequest::ThreadRetire { .. }
                | ClientRequest::ThreadArchive { .. }
                | ClientRequest::ThreadUnload { .. }
                | ClientRequest::ThreadSample { .. }
                | ClientRequest::ThreadSampleStart { .. }
                | ClientRequest::ThreadGuardianReview { .. }
                | ClientRequest::TurnStart { .. }
                | ClientRequest::TurnSteer { .. }
                | ClientRequest::ReviewStart { .. }
                | ClientRequest::ThreadCompactStart { .. }
                | ClientRequest::ThreadShellCommand { .. }
                | ClientRequest::ThreadQueueStart { .. }
                | ClientRequest::ThreadRealtimeStart { .. }
        )
    }

    pub(crate) fn guard_start(
        mut self,
        admission: &TurnAdmission,
        outgoing: &Arc<OutgoingMessageSender>,
        id: ConnectionRequestId,
    ) -> Result<Self, JSONRPCErrorError> {
        admission.ensure_open()?;
        self.start = Some(WaitingStart {
            admission: admission.clone(),
            outgoing: Arc::clone(outgoing),
            id,
        });
        Ok(self)
    }
}

impl WaitingStart {
    pub(super) async fn run(self, work: BoxFutureUnit) {
        match self.admission.admit() {
            Ok(_permit) => work.await,
            Err(error) => self.outgoing.send_error(self.id, error).await,
        }
    }
}

impl RequestSerializationQueues {
    pub(crate) async fn reject_waiting_starts(&self) {
        let mut refused = Vec::new();
        {
            let mut queues = self.inner.lock().await;
            for queue in queues.values_mut() {
                let previous = queue.requests.len();
                queue.requests.retain_mut(|entry| {
                    let Some(start) = entry.request.start.take() else {
                        return true;
                    };
                    refused.push(start);
                    false
                });
                if queue.requests.len() != previous {
                    queue.changed.notify_one();
                }
            }
        }
        for start in refused {
            start
                .outgoing
                .send_error(start.id, server_draining_error())
                .await;
        }
    }
}
