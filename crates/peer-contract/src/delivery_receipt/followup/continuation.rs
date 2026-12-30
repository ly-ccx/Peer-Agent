//! A reservation receipt acknowledges the new input and a specific new run.
//! It makes no claim about engine startup, answers or external effects.
use super::*;

pub const CONTINUE_MATTER_WORKER: &str = "deliveryReceipt.continueMatterWorker";
pub const READ_MATTER_CONTINUATION: &str = "deliveryReceipt.readMatterContinuation";

impl FollowupKey {
    /// Unlike a live round-zero insertion, a continuation has a predecessor.
    pub fn predecessor_epoch(&self) -> Option<u64> {
        let n = self.epoch.parse::<u64>().ok()?;
        (self.has_address()
            && n.to_string() == self.epoch
            && n < i64::MAX as u64
            && self.operation_id.len() <= 160)
            .then_some(n)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ContinuationOrigin {
    pub key: FollowupKey,
    pub sender: FollowupSender,
    pub content_sha256: String,
    pub input_instance: String,
    pub draft_revision: String,
}

impl ContinuationOrigin {
    pub fn valid(&self) -> bool {
        self.key.predecessor_epoch().is_some()
            && self.sender.valid()
            && matches!(self.sender, FollowupSender::Desktop { .. })
            && digest(&self.content_sha256)
            && positive(&self.input_instance)
            && (self.draft_revision == "0" || positive(&self.draft_revision))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MatterContinuation {
    pub origin: ContinuationOrigin,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ContinuationReceipt {
    pub original: ContinuationOrigin,
    pub reserved_run_id: String,
    pub reserved_epoch: String,
    pub queue_seq: String,
}

impl ContinuationReceipt {
    pub fn matches(&self, key: &FollowupKey) -> bool {
        self.original.valid()
            && self.original.key == *key
            && token(&self.reserved_run_id)
            && self.reserved_run_id != key.run_id
            && self.reserved_run_id != key.session_id
            && positive(&self.queue_seq)
            && key
                .predecessor_epoch()
                .is_some_and(|e| self.reserved_epoch == (e + 1).to_string())
    }
}
pub struct ContinueMatterWorker;
impl crate::RpcEndpoint for ContinueMatterWorker {
    const METHOD: &'static str = CONTINUE_MATTER_WORKER;
    type Request = MatterContinuation;
    type Response = ContinuationReceipt;
}
pub struct ReadMatterContinuation;
impl crate::RpcEndpoint for ReadMatterContinuation {
    const METHOD: &'static str = READ_MATTER_CONTINUATION;
    type Request = FollowupKey;
    type Response = ContinuationReceipt;
}
