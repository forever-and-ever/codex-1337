use super::OutgoingEnvelope;
use super::OutgoingMessageSender;
use crate::request_serialization::RequestSerializationQueues;
use futures::future::BoxFuture;
use futures::future::pending;
use tokio::sync::oneshot;

#[derive(Default)]
pub(crate) enum ClientDisconnect {
    #[default]
    Open,
    Rejecting(BoxFuture<'static, ()>),
    Ready,
    Flushing(BoxFuture<'static, ()>),
    Closed,
}

impl ClientDisconnect {
    pub(crate) fn reject_queued(&mut self, queues: &RequestSerializationQueues) {
        if matches!(self, Self::Open) {
            let queues = queues.clone();
            *self = Self::Rejecting(Box::pin(async move {
                queues.reject_waiting_starts().await;
            }));
        }
    }

    pub(crate) fn flush(&mut self, outgoing: &OutgoingMessageSender) {
        if !matches!(self, Self::Ready) {
            return;
        }
        let sender = outgoing.sender.clone();
        *self = Self::Flushing(Box::pin(async move {
            let (write_complete_tx, written) = oneshot::channel();
            if sender
                .send(OutgoingEnvelope::DisconnectAll { write_complete_tx })
                .await
                .is_ok()
            {
                // A dropped receipt means the router or transport already closed.
                let _ = written.await;
            }
        }));
    }

    pub(crate) async fn advance(&mut self) {
        *self = match self {
            Self::Rejecting(rejections) => {
                rejections.await;
                Self::Ready
            }
            Self::Flushing(receipt) => {
                receipt.await;
                Self::Closed
            }
            Self::Open | Self::Ready | Self::Closed => pending().await,
        };
    }

    pub(crate) fn closed(&self) -> bool {
        matches!(self, Self::Closed)
    }
}
