//! Strongly typed RPC facade for worker follow-up delivery and running-turn
//! message queue controls (zero untyped JSON references).

#![forbid(unsafe_code)]

use super::PeerRpcClient;
use peer_contract::{
    registry::{WorkerDeliverySend, WorkerQueueAction, WorkerQueueList},
    worker_delivery::{
        QueueActionRequest, QueueActionResponse, QueueListRequest, QueueListResponse,
        WorkerSendRequest, WorkerSendResponse,
    },
};
use peer_core_rpc::LocalCoreError;

impl PeerRpcClient {
    pub(crate) async fn read_delivery_receipt(
        &self,
        req: &peer_contract::delivery_receipt::ReceiptQuery,
    ) -> Result<peer_contract::delivery_receipt::AdmissionReceipt, LocalCoreError> {
        self.call::<peer_contract::registry::ReadDeliveryReceipt>(req).await
    }

    pub async fn worker_delivery_send(
        &self,
        req: &WorkerSendRequest,
    ) -> Result<WorkerSendResponse, LocalCoreError> {
        self.call::<WorkerDeliverySend>(req).await
    }

    pub async fn worker_queue_list(
        &self,
        req: &QueueListRequest,
    ) -> Result<QueueListResponse, LocalCoreError> {
        self.call::<WorkerQueueList>(req).await
    }

    pub async fn worker_queue_action(
        &self,
        req: &QueueActionRequest,
    ) -> Result<QueueActionResponse, LocalCoreError> {
        self.call::<WorkerQueueAction>(req).await
    }
}
