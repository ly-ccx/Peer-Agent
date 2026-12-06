//! ADR 151. Caller input and host-attested records use separate wire types.
use super::bounded_json::{JsonDecodeError, JsonLimits, decode_json_bounded};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::sync::Mutex;

pub const PACKET_BYTES: usize = 65_536;
pub const REPLY_BYTES: usize = 16_384;
pub const INVALID: &str = "BUS_INVALID_REQUEST";
pub const TOO_LARGE: &str = "BUS_PAYLOAD_TOO_LARGE";
pub const LOOP: &str = "BUS_LOOP_DETECTED";
pub const DEFAULT_TTL_MS: u64 = 600_000;

pub fn new_id() -> Result<String, &'static str> {
    static IDS: Mutex<ulid::Generator> = Mutex::new(ulid::Generator::new());
    IDS.lock()
        .map_err(|_| "BUS_ID_UNAVAILABLE")?
        .generate()
        .map(|id| id.to_string())
        .map_err(|_| "BUS_ID_UNAVAILABLE")
}

pub fn decode<T: DeserializeOwned>(bytes: &[u8], limit: usize) -> Result<T, &'static str> {
    let limit = limit.min(PACKET_BYTES);
    let parsed = decode_json_bounded(
        bytes,
        JsonLimits {
            bytes: limit,
            nodes: limit,
            depth: 16,
            string_bytes: limit,
        },
    )
    .map_err(|err| match err {
        JsonDecodeError::LimitExceeded => TOO_LARGE,
        JsonDecodeError::InvalidJson => INVALID,
    })?;
    serde_json::from_value(parsed.value).map_err(|_| INVALID)
}

pub fn bounded<T: Serialize>(value: &T, limit: usize) -> Result<Vec<u8>, &'static str> {
    let bytes = serde_json::to_vec(value).map_err(|_| INVALID)?;
    if bytes.len() > limit {
        Err(TOO_LARGE)
    } else {
        Ok(bytes)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MailKind {
    Question,
    Handoff,
    Reply,
    Status,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub enum BroadcastTopic {
    #[serde(rename = "host.gpu.exclusive")]
    GpuExclusive,
    #[serde(rename = "host.compute.heavy_build")]
    HeavyBuild,
    #[serde(rename = "host.audio.exclusive")]
    AudioExclusive,
    #[serde(rename = "host.port.conflict")]
    PortConflict,
    #[serde(rename = "host.env.changed")]
    EnvChanged,
    #[serde(rename = "repo.shared.updated")]
    SharedRepo,
    #[serde(rename = "release.train.status")]
    ReleaseTrain,
    #[serde(rename = "host.lease.released")]
    LeaseReleased,
}

impl BroadcastTopic {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::GpuExclusive => "host.gpu.exclusive",
            Self::HeavyBuild => "host.compute.heavy_build",
            Self::AudioExclusive => "host.audio.exclusive",
            Self::PortConflict => "host.port.conflict",
            Self::EnvChanged => "host.env.changed",
            Self::SharedRepo => "repo.shared.updated",
            Self::ReleaseTrain => "release.train.status",
            Self::LeaseReleased => "host.lease.released",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BroadcastSeverity {
    Advisory,
    Coordination,
    Urgent,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestedAction {
    InformOnly,
    ReportEta,
    PauseHeavyWorkers,
    DrainAndAck,
    ResumeQueued,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotActivityPredicate {
    Idle,
    RunningHeavyWorker,
    RunningAnyWorker,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct BroadcastFilter {
    pub activity_states: Vec<BotActivityPredicate>,
    pub resource_tags_any: Vec<String>,
    pub team_ids: Vec<String>,
    pub include_bot_ids: Vec<String>,
    pub exclude_bot_ids: Vec<String>,
    pub include_global_bot: bool,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostResourceKind {
    GpuExclusive,
    HeavyBuildSlots,
    AudioRealtime,
    LocalPort(u16),
    DesktopForeground,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LeaseState {
    Draining,
    Active,
    Released,
    Expired,
    DrainTimedOut,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LeaseRef {
    pub lease_id: String,
    pub resource_kind: HostResourceKind,
    pub fencing_token: u64,
    pub window_start_ms: i64,
    pub expires_at_ms: i64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LeaseContext {
    pub lease_id: String,
    pub resource_kind: HostResourceKind,
    pub fencing_token: u64,
    pub state: LeaseState,
    pub expires_at_ms: i64,
    pub scheduler_gate_active: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BroadcastPublishRequest {
    pub topic: BroadcastTopic,
    pub severity: BroadcastSeverity,
    pub correlation_id: Option<String>,
    pub idempotency_key: String,
    pub target_filter: BroadcastFilter,
    pub requested_action: RequestedAction,
    /// Lookup key only. The host resolves the attested lease snapshot.
    pub lease_ref: Option<String>,
    pub title: String,
    pub summary: String,
    pub structured_payload: Option<Value>,
    #[serde(default)]
    pub artifact_refs: Vec<String>,
    pub expects_reply: bool,
    pub reply_deadline_ms: Option<i64>,
    #[serde(default = "default_ttl")]
    pub ttl_ms: u64,
}
fn default_ttl() -> u64 {
    DEFAULT_TTL_MS
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BroadcastRecord {
    pub broadcast_id: String,
    pub schema_version: u16,
    pub topic: BroadcastTopic,
    pub severity: BroadcastSeverity,
    pub issuer_bot_id: String,
    pub issuer_run_id: Option<String>,
    pub correlation_id: String,
    pub idempotency_key: String,
    pub target_filter: BroadcastFilter,
    pub requested_action: RequestedAction,
    pub lease_ref: Option<LeaseRef>,
    pub title: String,
    pub summary: String,
    pub structured_payload: Option<Value>,
    pub artifact_refs: Vec<String>,
    pub expects_reply: bool,
    pub reply_deadline_ms: Option<i64>,
    pub ttl_ms: u64,
    pub hop_count: u8,
    pub created_at_ms: i64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnvelopeKind {
    DirectMail,
    Broadcast,
    LeaseSystemNotice,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum SenderBotKind {
    Global,
    Project,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum SenderTrustTier {
    SameOwnerLocalBot,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VerifiedSender {
    pub bot_id: String,
    pub display_name: String,
    pub bot_kind: SenderBotKind,
    pub team_name: Option<String>,
    pub run_id: Option<String>,
    pub trust_tier: SenderTrustTier,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecipientLocalSnapshot<Workers = Vec<ActiveWorkerSnapshot>> {
    pub active_workers: Workers,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActiveWorkerSnapshot<Text = String, Tags = Vec<String>> {
    pub run_id: Text,
    pub task_title: Text,
    pub elapsed_sec: u64,
    pub resource_tags: Tags,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum ContentTrustBoundary {
    UntrustedInterBotData,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplyDisposition {
    AcceptedImmediate,
    YieldingWithEta,
    BusyCannotYield,
    Answered,
    DeclinedPolicy,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReplyContract {
    pub expects_reply: bool,
    pub reply_deadline_ms: Option<i64>,
    pub allowed_dispositions: Vec<ReplyDisposition>,
    pub max_reply_bytes: u32,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BotBusDeliveryEnvelope {
    pub delivery_id: String,
    pub envelope_kind: EnvelopeKind,
    pub mail_kind: MailKind,
    pub verified_sender: VerifiedSender,
    pub recipient_bot_id: String,
    pub recipient_snapshot: RecipientLocalSnapshot,
    pub topic: Option<BroadcastTopic>,
    pub correlation_id: String,
    pub in_reply_to: Option<String>,
    pub requested_action: RequestedAction,
    pub lease_context: Option<LeaseContext>,
    pub reply_contract: ReplyContract,
    pub content_trust: ContentTrustBoundary,
    pub title: String,
    pub summary: String,
    pub structured_payload: Option<Value>,
    pub artifact_refs: Vec<String>,
    pub coalesced_count: u32,
    pub attempt: u8,
    pub received_at_ms: i64,
    pub expires_at_ms: i64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BotBusAckAndReply {
    pub delivery_id: String,
    pub disposition: ReplyDisposition,
    pub eta_ms: Option<u64>,
    pub local_resources_clear: Option<bool>,
    pub fencing_token_acked: Option<u64>,
    pub summary: String,
    pub structured_payload: Option<Value>,
    #[serde(default)]
    pub artifact_refs: Vec<String>,
}

pub fn validate_hops(hops: u8, max: u8) -> Result<(), &'static str> {
    if max > 5 || hops > max {
        Err(LOOP)
    } else {
        Ok(())
    }
}
pub fn valid_key(s: &str) -> bool {
    (1..=128).contains(&s.len()) && s.is_ascii()
}
pub fn valid_id(s: &str) -> bool {
    ulid::Ulid::from_string(s).is_ok()
}
pub fn clean_title(title: &mut String) -> Result<(), &'static str> {
    title.retain(|c| !c.is_control() && !matches!(c, '\u{061c}'|'\u{200e}'|'\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}'));
    if title.trim().is_empty() || title.chars().count() > 120 {
        return Err(INVALID);
    }
    Ok(())
}
pub fn validate_content(
    summary: &str,
    limit: usize,
    payload: Option<&Value>,
    refs: &[String],
) -> Result<(), &'static str> {
    if summary.trim().is_empty() || summary.len() > limit || refs.len() > 8 {
        return Err(INVALID);
    }
    if refs.iter().any(|r| {
        let Some((scheme, id)) = r.split_once("://") else {
            return true;
        };
        !matches!(
            scheme,
            "evidence" | "local-web-ui-artifact" | "local-shell-artifact" | "artifact"
        ) || id.is_empty()
            || id.contains("..")
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-._/:".contains(&b))
    }) {
        return Err(INVALID);
    }
    if let Some(payload) = payload {
        let bytes = bounded(payload, REPLY_BYTES)?;
        decode_json_bounded(
            &bytes,
            JsonLimits {
                bytes: REPLY_BYTES,
                nodes: REPLY_BYTES,
                depth: 6,
                string_bytes: REPLY_BYTES,
            },
        )
        .map_err(|_| INVALID)?;
    }
    Ok(())
}

impl BroadcastPublishRequest {
    pub fn validate(&mut self) -> Result<(), &'static str> {
        bounded(self, PACKET_BYTES)?;
        clean_title(&mut self.title)?;
        validate_content(
            &self.summary,
            2048,
            self.structured_payload.as_ref(),
            &self.artifact_refs,
        )?;
        if self.topic == BroadcastTopic::LeaseReleased
            || !valid_key(&self.idempotency_key)
            || self.target_filter.include_bot_ids.len() > 32
            || self.correlation_id.as_ref().is_some_and(|id| !valid_id(id))
            || !(10_000..=3_600_000).contains(&self.ttl_ms)
            || self.lease_ref.as_ref().is_some_and(|id| !valid_id(id))
        {
            return Err(INVALID);
        }
        if self.severity == BroadcastSeverity::Advisory {
            self.expects_reply = false;
            self.reply_deadline_ms = None;
        }
        if self.expects_reply && self.reply_deadline_ms.is_none() {
            self.reply_deadline_ms = Some(self.ttl_ms.min(90_000) as i64);
        }
        if self
            .reply_deadline_ms
            .is_some_and(|d| !(5000..=900_000).contains(&d) || d > self.ttl_ms as i64)
        {
            return Err(INVALID);
        }
        Ok(())
    }
}
impl BotBusAckAndReply {
    pub fn validate(&self) -> Result<(), &'static str> {
        bounded(self, REPLY_BYTES)?;
        if !valid_id(&self.delivery_id)
            || (self.disposition == ReplyDisposition::YieldingWithEta && self.eta_ms.is_none())
        {
            return Err(INVALID);
        }
        validate_content(
            &self.summary,
            4096,
            self.structured_payload.as_ref(),
            &self.artifact_refs,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn adr151_wire_limits_and_authority() {
        let request = json!({"topic":"host.gpu.exclusive","severity":"urgent","idempotencyKey":"at-most-once","targetFilter":{},"requestedAction":"report_eta","title":"a\n\u{202e}b","summary":"ETA?","expectsReply":true});
        let mut parsed: BroadcastPublishRequest =
            decode(&bounded(&request, PACKET_BYTES).unwrap(), PACKET_BYTES).unwrap();
        parsed.validate().unwrap();
        assert_eq!(parsed.title, "ab");
        assert_eq!(parsed.reply_deadline_ms, Some(90000));
        for forged in [
            "issuerBotId",
            "verifiedSender",
            "schemaVersion",
            "hopCount",
            "createdAtMs",
            "broadcastId",
        ] {
            let mut invalid = request.clone();
            invalid[forged] = json!("forged");
            assert_eq!(
                decode::<BroadcastPublishRequest>(
                    &bounded(&invalid, PACKET_BYTES).unwrap(),
                    PACKET_BYTES
                )
                .unwrap_err(),
                INVALID
            );
        }
        assert_eq!(
            decode::<Value>(&vec![b' '; PACKET_BYTES + 1], PACKET_BYTES).unwrap_err(),
            TOO_LARGE
        );
        for (key, v) in [
            ("title", json!("x".repeat(121))),
            ("summary", json!("好".repeat(683))),
            ("ttlMs", json!(9999)),
            ("ttlMs", json!(3600001)),
            ("replyDeadlineMs", json!(4999)),
            ("replyDeadlineMs", json!(900001)),
            ("topic", json!("host.lease.released")),
            ("correlationId", json!("bad")),
            ("artifactRefs", json!(["file:///tmp/secret"])),
        ] {
            let mut invalid = request.clone();
            invalid[key] = v;
            let mut req: BroadcastPublishRequest = serde_json::from_value(invalid).unwrap();
            assert!(req.validate().is_err(), "{key}");
        }
        let mut deep = json!(1);
        for _ in 0..6 {
            deep = json!([deep]);
        }
        assert!(validate_content("ok", 2048, Some(&deep), &[]).is_ok());
        assert!(validate_content("ok", 2048, Some(&json!([deep])), &[]).is_err());
        assert_eq!(
            validate_content("ok", 2048, Some(&json!("a".repeat(REPLY_BYTES))), &[]),
            Err(TOO_LARGE)
        );
        let id = new_id().unwrap();
        let ack:BotBusAckAndReply=serde_json::from_value(json!({"deliveryId":id,"disposition":"answered","summary":"x".repeat(4096),"structuredPayload":"a".repeat(13000)})).unwrap();
        assert_eq!(ack.validate(), Err(TOO_LARGE));
    }
}
