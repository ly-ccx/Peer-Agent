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
    #[cfg(all(
        feature = "local-daily",
        target_os = "macos",
        not(feature = "local-acceptance")
    ))]
    pub(crate) fn supports_continuation(&self) -> bool {
        use peer_contract::delivery_receipt::{CONTINUE_MATTER_WORKER, READ_MATTER_CONTINUATION};
        self.supports_scoped_input()
            && self.inner.initialize_result().is_some_and(|i| {
                [CONTINUE_MATTER_WORKER, READ_MATTER_CONTINUATION]
                    .iter()
                    .all(|m| i.capabilities.domains.iter().any(|d| d == *m))
            })
    }

    #[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
    pub(crate) fn supports_tray(&self, action: peer_contract::delivery_receipt::TrayAction) -> bool {
        use peer_contract::delivery_receipt::QUEUE_CHANGE_READ;
        self.supports_scoped_input() && self.inner.initialize_result().is_some_and(|i| {
            [QUEUE_CHANGE_READ, action.method()].iter().all(|name|
                i.capabilities.domains.iter().any(|d| d == *name))
        })
    }

    #[cfg(feature = "local-acceptance")]
    pub(crate) fn supports_followup(&self, matter: bool) -> bool {
        use peer_contract::delivery_receipt::{
            FOLLOWUP_PLAN, MATTER_FOLLOWUP, MATTER_FOLLOWUP_READ, STANDALONE_FOLLOWUP,
            STANDALONE_FOLLOWUP_READ,
        };
        let endpoints = if matter {
            [FOLLOWUP_PLAN, MATTER_FOLLOWUP_READ, MATTER_FOLLOWUP]
        } else {
            [FOLLOWUP_PLAN, STANDALONE_FOLLOWUP_READ, STANDALONE_FOLLOWUP]
        };
        self.supports_scoped_input() && self.inner.initialize_result().is_some_and(|i| {
            endpoints.iter().all(|name| i.capabilities.domains.iter().any(|d| d == *name))
        })
    }

    pub(crate) fn supports_scoped_input(&self) -> bool {
        use peer_contract::delivery_receipt::{ADMISSION_QUERY, SCOPED_INPUT};
        matches!(self.inner.state(), peer_core_rpc::ConnectionState::Connected { .. })
            && self.inner.initialize_result().is_some_and(|i| {
                [ADMISSION_QUERY, SCOPED_INPUT].iter().all(|name|
                    i.capabilities.domains.iter().any(|d| d == *name))
            })
    }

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

    pub(crate) async fn set_worker_effort(
        &self,
        req: &peer_contract::worker_delivery::SetWorkerEffortRequest,
    ) -> Result<peer_contract::worker_delivery::WorkerEffortView, LocalCoreError> {
        self.call::<peer_contract::registry::SetWorkerEffort>(req)
            .await
    }

    pub async fn worker_queue_action(
        &self,
        req: &QueueActionRequest,
    ) -> Result<QueueActionResponse, LocalCoreError> {
        self.call::<WorkerQueueAction>(req).await
    }
}
