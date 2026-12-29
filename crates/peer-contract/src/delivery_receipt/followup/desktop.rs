//! The desktop observes an already running receiver. No response contains
//! its writer, lease, launch token, native admission or permission to send.
use super::*;

pub const FOLLOWUP_PLAN: &str = "deliveryReceipt.followupPlan";
pub const STANDALONE_FOLLOWUP: &str = "deliveryReceipt.standaloneFollowup";
pub const STANDALONE_FOLLOWUP_READ: &str = "deliveryReceipt.standaloneFollowupRead";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum FollowupTarget {
    MatterRun { matter_id: String, run_id: String },
    StandaloneWorker,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FollowupSubject {
    pub workspace_id: String,
    pub registration_id: String,
    pub logical_conversation_id: String,
    pub session_id: String,
    pub epoch: String,
    pub target: FollowupTarget,
}

impl FollowupSubject {
    pub fn valid(&self) -> bool {
        self.epoch == "0"
            && [
                &self.workspace_id,
                &self.registration_id,
                &self.logical_conversation_id,
                &self.session_id,
            ]
            .iter()
            .all(|s| token(s))
            && match &self.target {
                FollowupTarget::MatterRun { matter_id, run_id } => {
                    token(matter_id) && run_id == &self.session_id
                }
                FollowupTarget::StandaloneWorker => true,
            }
    }

    pub fn read_method(&self) -> &'static str {
        match self.target {
            FollowupTarget::MatterRun { .. } => MATTER_FOLLOWUP_READ,
            FollowupTarget::StandaloneWorker => STANDALONE_FOLLOWUP_READ,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum FollowupVersion {
    MatterRun {
        matter_revision: String,
        brief_revision: String,
        checkpoint_version: String,
    },
    StandaloneWorker {
        plan_sha256: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FollowupPlan {
    pub subject: FollowupSubject,
    pub plan_id: String,
    pub attempt_id: String,
    pub execution_generation: String,
    pub conversation_id: String,
    pub version: FollowupVersion,
}

impl FollowupPlan {
    pub fn matches(&self, subject: &FollowupSubject) -> bool {
        self.subject == *subject
            && subject.valid()
            && [
                &self.plan_id,
                &self.attempt_id,
                &self.execution_generation,
                &self.conversation_id,
            ]
            .iter()
            .all(|s| token(s))
            && match (&subject.target, &self.version) {
                (
                    FollowupTarget::MatterRun { .. },
                    FollowupVersion::MatterRun {
                        matter_revision,
                        brief_revision,
                        checkpoint_version,
                    },
                ) => [matter_revision, brief_revision, checkpoint_version]
                    .iter()
                    .all(|s| positive(s)),
                (
                    FollowupTarget::StandaloneWorker,
                    FollowupVersion::StandaloneWorker { plan_sha256 },
                ) => digest(plan_sha256),
                _ => false,
            }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StandaloneKey {
    pub subject: FollowupSubject,
    pub operation_id: String,
}

impl StandaloneKey {
    pub fn valid(&self) -> bool {
        self.subject.valid()
            && self.subject.target == FollowupTarget::StandaloneWorker
            && token(&self.operation_id)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StandaloneOrigin {
    pub plan: FollowupPlan,
    pub sender: FollowupSender,
    pub operation_id: String,
    pub input_instance: String,
    pub draft_revision: String,
    pub content_sha256: String,
}

impl StandaloneOrigin {
    pub fn key(&self) -> StandaloneKey {
        StandaloneKey {
            subject: self.plan.subject.clone(),
            operation_id: self.operation_id.clone(),
        }
    }
    pub fn valid(&self) -> bool {
        self.plan.subject.target == FollowupTarget::StandaloneWorker
            && self.plan.matches(&self.plan.subject)
            && matches!(&self.sender, FollowupSender::Desktop { .. })
            && self.sender.valid()
            && token(&self.operation_id)
            && token(&self.input_instance)
            && positive(&self.draft_revision)
            && digest(&self.content_sha256)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StandaloneFollowup {
    pub origin: StandaloneOrigin,
    pub text: String,
    pub attachments: Vec<FollowupImage>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StandaloneReceipt {
    pub origin: StandaloneOrigin,
    pub decision: FollowupDecision,
}

impl StandaloneReceipt {
    pub fn matches(&self, key: &StandaloneKey) -> bool {
        self.origin.valid()
            && self.origin.key() == *key
            && self.decision.valid_for(&key.operation_id)
    }
}

pub struct ReadFollowupPlan;
impl crate::RpcEndpoint for ReadFollowupPlan {
    const METHOD: &'static str = FOLLOWUP_PLAN;
    type Request = FollowupSubject;
    type Response = FollowupPlan;
}

pub struct QueueStandaloneFollowup;
impl crate::RpcEndpoint for QueueStandaloneFollowup {
    const METHOD: &'static str = STANDALONE_FOLLOWUP;
    type Request = StandaloneFollowup;
    type Response = StandaloneReceipt;
}

pub struct ReadStandaloneFollowup;
impl crate::RpcEndpoint for ReadStandaloneFollowup {
    const METHOD: &'static str = STANDALONE_FOLLOWUP_READ;
    type Request = StandaloneKey;
    type Response = StandaloneReceipt;
}
