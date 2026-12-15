use serde::{Deserialize, Serialize};
pub const QUIET_FEED_SCHEMA_VERSION: u32 = 1;
pub mod quiet_feed_rank {
    pub const CROSS_BOT_MAIL_IN: u8 = 10;
    pub const SILENT_TURN: u8 = 20;
    pub const WORKER_HANDOFF: u8 = 30;
    pub const WORKER_STATUS: u8 = 40;
    pub const WORKER_DELIVERY: u8 = 50;
    pub const CROSS_BOT_MAIL_OUT: u8 = 60;
    pub const EVENT_WAIT_SETTLED: u8 = 70;
    pub const COORDINATION_EVENT: u8 = 80;
}
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuietFeedSortKey {
    pub occurred_at_ms: i64,
    pub source_rank: u8,
    #[serde(with = "source_sequence")]
    pub source_seq: u64,
    pub stable_id: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum QuietTurnDisposition {
    #[serde(rename = "quiet_settled", alias = "quietSettled")]
    QuietSettled,
    Deferred,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuietStepPreview {
    pub category: String,
    pub label: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuietTurnSummary {
    pub schema_version: u32,
    pub disposition: QuietTurnDisposition,
    pub duration_ms: u64,
    pub command_count: u32,
    pub tool_count: u32,
    pub trigger_kind: String,
    #[serde(default)]
    pub trigger_refs: Vec<String>,
    #[serde(default)]
    pub steps_preview: Vec<QuietStepPreview>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuietFeedSource {
    Turns,
    Bus,
    Matters,
    Waits,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuietActorRef {
    pub kind: String,
    pub id: String,
    pub display_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub avatar_seed: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all_fields = "camelCase",
    rename_all = "snake_case"
)]
pub enum QuietTimelinePayload {
    CrossBotMail {
        direction: String,
        message_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        delivery_id: Option<String>,
        peer_bot: QuietActorRef,
        subject: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        preview: Option<String>,
        mail_kind: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        correlation_id: Option<String>,
        delivery_state: String,
    },
    SilentTurn {
        turn_id: String,
        turn_kind: String,
        summary: QuietTurnSummary,
        #[serde(skip_serializing_if = "Option::is_none")]
        causal_mail_id: Option<String>,
    },
    WorkerHandoff {
        #[serde(skip_serializing_if = "Option::is_none")]
        matter_id: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        matter_number: Option<u64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
        executor: QuietActorRef,
        target_title: String,
        instruction_preview: String,
        action: String,
    },
    WorkerStatus {
        #[serde(skip_serializing_if = "Option::is_none")]
        matter_id: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        matter_number: Option<u64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
        executor: QuietActorRef,
        target_title: String,
        status_text: String,
        phase: String,
    },
    WorkerDelivery {
        #[serde(skip_serializing_if = "Option::is_none")]
        matter_id: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        matter_number: Option<u64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
        executor: QuietActorRef,
        target_title: String,
        outcome: String,
        summary: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        pr_number: Option<u64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        review_phase: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        reply_message_id: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        verification_receipt_id: Option<String>,
    },
    EventWaitSettled {
        wait_id: String,
        provider: QuietActorRef,
        wait_kind: String,
        title: String,
        final_status: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        outcome_summary: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        matter_id: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        external_url: Option<String>,
    },
    CoordinationEvent {
        event_kind: String,
        actor: QuietActorRef,
        title: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        matter_id: Option<String>,
    },
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuietTimelineItem {
    pub id: String,
    pub occurred_at: String,
    pub sort_key: QuietFeedSortKey,
    pub payload: QuietTimelinePayload,
    pub inspect_target: QuietInspectTarget,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all_fields = "camelCase",
    rename_all = "snake_case"
)]
pub enum QuietInspectTarget {
    SilentTurn {
        turn_id: String,
    },
    CrossBotMail {
        message_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        delivery_id: Option<String>,
    },
    Matter {
        matter_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
    },
    WorkSession {
        session_id: String,
    },
    EventWait {
        wait_id: String,
    },
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveWaitItem {
    pub wait_id: String,
    pub wait_kind: String,
    pub provider: QuietActorRef,
    pub title: String,
    pub status: String,
    pub created_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deadline_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub matter_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub external_url: Option<String>,
    pub version: u64,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuietFeedPage {
    pub schema_version: u32,
    pub feed_version: String,
    pub items: Vec<QuietTimelineItem>,
    #[serde(default)]
    pub active_waits: Vec<LiveWaitItem>,
    pub truncated: bool,
    #[serde(default)]
    pub degraded_sources: Vec<QuietFeedSource>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum QuietItemDetail {
    SilentTurn {
        turn_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        trace_ref: Option<String>,
        summary: QuietTurnSummary,
    },
    CrossBotMail {
        message_id: String,
        delivery_id: String,
        sender: QuietActorRef,
        correlation_id: String,
        delivery_state: String,
        subject: String,
        body: String,
    },
    Matter {
        matter_id: String,
        title: String,
        status: String,
        summary: String,
    },
    WorkSession {
        session_id: String,
        title: String,
        status: String,
        summary: String,
    },
    EventWait {
        wait_id: String,
        wait_kind: String,
        created_at: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        deadline_at: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        external_url: Option<String>,
        title: String,
        status: String,
        summary: String,
    },
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum InlineEntityKind {
    Matter,
    Session,
    Mail,
    Wait,
}
fn segment(s: &str) -> bool {
    !s.is_empty()
        && !matches!(s, "." | "..")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}
pub fn parse_inline_entity_href(raw: &str) -> Option<(InlineEntityKind, &str)> {
    let (scheme, id) = raw.split_once(':')?;
    if !segment(id) || id.len() > 96 || id.contains("..") {
        return None;
    }
    Some((
        match scheme {
            "matter" => InlineEntityKind::Matter,
            "session" => InlineEntityKind::Session,
            "mail" => InlineEntityKind::Mail,
            "wait" => InlineEntityKind::Wait,
            _ => return None,
        },
        id,
    ))
}
pub fn safe_wait_external_url<'a>(wait_kind: &str, url: &'a str) -> Option<&'a str> {
    let mut parts = url.strip_prefix("https://github.com/")?.split('/');
    if !segment(parts.next()?) || !segment(parts.next()?) {
        return None;
    }
    let num =
        |s: &str| !s.is_empty() && !s.starts_with('0') && s.bytes().all(|b| b.is_ascii_digit());
    match (wait_kind, parts.collect::<Vec<_>>().as_slice()) {
        ("pr", ["pull", n]) | ("workflow_run", ["actions", "runs", n]) if num(n) => Some(url),
        ("workflow_run", ["actions", "runs", n, "attempts", m]) if num(n) && num(m) => Some(url),
        _ => None,
    }
}
// Preserve u64 ordering through JSON.parse without changing ordinary numeric keys.
mod source_sequence {
    use serde::{Deserialize, Deserializer, Serializer};
    pub fn serialize<S: Serializer>(n: &u64, s: S) -> Result<S::Ok, S::Error> {
        if *n > 9_007_199_254_740_991 {
            s.serialize_str(&n.to_string())
        } else {
            s.serialize_u64(*n)
        }
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Seq {
            Number(u64),
            Decimal(String),
        }
        match Seq::deserialize(d)? {
            Seq::Number(n) => Ok(n),
            Seq::Decimal(n) => n.parse().map_err(serde::de::Error::custom),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, from_value, json};
    #[test]
    fn shared_contract() {
        let f: Value = serde_json::from_str(include_str!(
            "../../../packages/protocol/contracts/native-cli/quiet-feed.json"
        ))
        .unwrap();
        let page: QuietFeedPage = from_value(f["page"].clone()).unwrap();
        assert_eq!(json!(page), f["page"]);
        let details: Vec<QuietItemDetail> = from_value(f["details"].clone()).unwrap();
        assert_eq!(json!(details), f["details"]);
        let keys: Vec<QuietFeedSortKey> = from_value(f["keys"].clone()).unwrap();
        assert_eq!(json!(keys), f["keys"]);
        let empty: QuietFeedPage = from_value(f["minimalPage"].clone()).unwrap();
        assert!(empty.active_waits.is_empty() && empty.degraded_sources.is_empty());
        let minimal: QuietItemDetail = from_value(f["minimalDetail"].clone()).unwrap();
        assert_eq!(json!(minimal), f["minimalDetail"]);
        assert!(keys.windows(2).all(|k| k[0] < k[1]));
        for x in f["hrefs"].as_array().unwrap() {
            assert_eq!(
                parse_inline_entity_href(x[0].as_str().unwrap()).is_some(),
                x[1]
            );
        }
        for x in f["urls"].as_array().unwrap() {
            assert_eq!(
                safe_wait_external_url(x[0].as_str().unwrap(), x[1].as_str().unwrap()).is_some(),
                x[2]
            );
        }
    }
}
