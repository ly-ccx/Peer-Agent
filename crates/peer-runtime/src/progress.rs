//! Progress decisions from settled host observations. Persist the detector with
//! the owning run so a provider retry or cooperative yield cannot reset it.
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::VecDeque, sync::OnceLock};

pub const STALLED: &str = "execution_stalled";
const WINDOW: usize = 128;
const CALL_REPEATS: u8 = 3;
const FAILURE_ROUNDS: u8 = 5;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProgressFact {
    tool: String,
    call_id: String,
    signature: String,
    result: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    object: Option<String>,
    failure: Option<String>,
}

impl ProgressFact {
    pub fn settled(tool: &str, args: &Value, result: &Value, call_id: &str) -> Option<Self> {
        let output = result.get("output").unwrap_or(result);
        let waiting = [result, output].into_iter().any(|value| {
            ["status", "state"].iter().any(|key| {
                matches!(
                    value[key].as_str(),
                    Some(
                        "dialog_pending"
                            | "awaiting_approval"
                            | "waiting_permission"
                            | "waiting_user"
                            | "waiting_children"
                            | "queued"
                            | "running"
                    )
                )
            })
        });
        if matches!(tool, "read_tool_result" | "local.tool-result.read")
            || waiting
            || result["evidence"]["dispatchOutcome"] == "unknown"
        {
            return None;
        }
        let failure = (result["status"]
            .as_str()
            .is_some_and(|status| status != "success")
            || output["ok"] == false
            || output["success"] == false
            || output["exitCode"].as_i64().is_some_and(|code| code != 0))
        .then(|| {
            let value = [
                result["error"]["reasonCode"].as_str(),
                result["error"]["code"].as_str(),
                output["error"]["reasonCode"].as_str(),
                output["error"]["code"].as_str(),
                output["error"].as_str(),
                output["code"].as_str(),
            ]
            .into_iter()
            .flatten()
            .next()
            .unwrap_or("tool_failed");
            // Only retain machine category codes, never commands or diagnostics.
            if value.len() <= 80
                && value
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_')
            {
                value.to_owned()
            } else {
                "tool_failed".into()
            }
        });
        let signature = fingerprint(&json!([tool, canonical(args, 0)]));
        let result = failure.as_ref().map_or_else(
            || fingerprint(&canonical(output, 0)),
            |code| fingerprint(&json!(code)),
        );
        let object = ["path", "workspaceId", "routineId", "targetId", "sessionId"]
            .into_iter()
            .find_map(|key| {
                output[key]
                    .as_str()
                    .map(|identity| fingerprint(&json!([key, identity])))
            });
        Some(Self {
            tool: tool.to_owned(),
            call_id: call_id.to_owned(),
            signature,
            result,
            object,
            failure,
        })
    }

    pub(crate) fn computer_use(
        receipt: &peer_computer_use::ActionReceipt,
        target: &peer_computer_use::WindowStamp,
        action: &peer_computer_use::DesktopAction,
    ) -> Option<Self> {
        use peer_computer_use::{DesktopAction, Outcome, ReasonCode};
        if receipt.dispatch_unknown
            || !receipt.quiesced
            || matches!(
                receipt.reason_code,
                ReasonCode::Cancelled | ReasonCode::Stopped
            )
        {
            return None;
        }
        let tool = crate::computer_use_provider::ALIAS;
        let object = fingerprint(&json!([
            target.app.bundle_id,
            target.app.executable_sha256,
            target.window
        ]));
        let intent = match action {
            DesktopAction::TypeText { text, .. } => json!(fingerprint(&json!(text))),
            DesktopAction::PressKey { key, .. } => json!(key),
            DesktopAction::Scroll { lines, .. } => json!(lines.signum()),
            _ => Value::Null,
        };
        let signature = fingerprint(&json!([tool, object, action.kind(), intent]));
        let (failure, result) = match receipt.outcome {
            Outcome::Confirmed if receipt.observed_change_hash.is_some() => {
                (None, fingerprint(&json!(receipt.observed_change_hash)))
            }
            _ => {
                let code = serde_json::to_value(receipt.reason_code)
                    .ok()?
                    .as_str()?
                    .to_owned();
                (Some(code.clone()), fingerprint(&json!(code)))
            }
        };
        Some(Self {
            tool: tool.into(),
            call_id: receipt.call.id.clone(),
            signature,
            result,
            object: Some(object),
            failure,
        })
    }

    fn same_observation(&self, other: &Self) -> bool {
        self.signature == other.signature && self.result == other.result
    }

    fn same_progress(&self, other: &Self) -> bool {
        self.same_observation(other)
            || (self.object.is_some()
                && self.object == other.object
                && self.tool == other.tool
                && self.result == other.result)
    }
}

fn fingerprint(value: &Value) -> String {
    format!("{:x}", Sha256::digest(value.to_string().as_bytes()))
}

fn canonical(value: &Value, depth: usize) -> Value {
    if depth >= 24 {
        return Value::Null;
    }
    match value {
        Value::Object(fields) => {
            let fields: std::collections::BTreeMap<_, _> = fields
                .iter()
                .filter(|(key, _)| {
                    let key = key.to_ascii_lowercase().replace(['_', '-'], "");
                    !matches!(
                        key.as_str(),
                        "id" | "callid"
                            | "toolcallid"
                            | "requestid"
                            | "operationid"
                            | "temporaryid"
                            | "tempid"
                            | "randomid"
                            | "correlationid"
                            | "nonce"
                            | "evidenceref"
                            | "duration"
                            | "durationms"
                            | "elapsedms"
                            | "timestamp"
                            | "createdat"
                            | "updatedat"
                            | "startedat"
                            | "endedat"
                            | "now"
                            | "time"
                    )
                })
                .map(|(key, value)| {
                    let stable_identity = matches!(
                        key.as_str(),
                        "workspaceId" | "routineId" | "targetId" | "botId" | "planId" | "sessionId"
                    );
                    (
                        key.as_str(),
                        if stable_identity && value.is_string() {
                            value.clone()
                        } else {
                            canonical(value, depth + 1)
                        },
                    )
                })
                .collect();
            json!(fields)
        }
        Value::Array(values) => Value::Array(
            values
                .iter()
                .take(4096)
                .map(|v| canonical(v, depth + 1))
                .collect(),
        ),
        Value::String(s) => {
            static VOLATILE: OnceLock<Regex> = OnceLock::new();
            let pattern = VOLATILE.get_or_init(|| Regex::new(
                r"(?i)\b(?:[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}|\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?(?:Z|[+-]\d\d:\d\d))\b"
            ).expect("valid volatile value pattern"));
            let normalized = pattern.replace_all(s, "<volatile>");
            json!(normalized.trim())
        }
        _ => value.clone(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProgressDecision {
    Continue,
    Remind,
    Stalled,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct StallDetector {
    recent: VecDeque<ProgressFact>,
    last_progress: Option<ProgressFact>,
    last: Option<ProgressFact>,
    repeats: u8,
    failure_class: Option<String>,
    failure_rounds: u8,
    reminded: bool,
    stalled: bool,
}

impl StallDetector {
    pub fn reminder_pending(&self) -> bool {
        self.reminded && !self.stalled
    }

    pub fn stalled(&self) -> bool {
        self.stalled
    }

    /// Empty rounds and pure supplement reads leave the detector untouched.
    pub fn settle_round(
        &mut self,
        facts: impl IntoIterator<Item = ProgressFact>,
    ) -> ProgressDecision {
        if self.stalled {
            return ProgressDecision::Stalled;
        }
        let mut progressed = false;
        let mut repeated = false;
        let mut class = None;
        for fact in facts {
            self.repeats = if self
                .last
                .as_ref()
                .is_some_and(|last| last.same_observation(&fact))
            {
                self.repeats.saturating_add(1)
            } else {
                1
            };
            self.last = Some(fact.clone());
            repeated |= self.repeats >= CALL_REPEATS;
            let novel = fact.failure.is_none()
                && !self
                    .recent
                    .iter()
                    .any(|previous| previous.same_progress(&fact));
            if novel {
                progressed = true;
                repeated = false;
                self.last_progress = Some(fact.clone());
                if self.recent.len() >= WINDOW {
                    self.recent.pop_front();
                }
                self.recent.push_back(fact.clone());
            }
            class = Some(fact.failure.unwrap_or_else(|| "unchanged_result".into()));
        }
        let Some(class) = class else {
            return ProgressDecision::Continue;
        };
        if progressed {
            self.failure_rounds = 0;
            self.failure_class = None;
            self.reminded = false;
        } else {
            let same = self.failure_class.as_ref() == Some(&class);
            self.failure_rounds = if same {
                self.failure_rounds.saturating_add(1)
            } else {
                1
            };
            self.failure_class = Some(class);
            if self.reminded {
                self.stalled = true;
                return ProgressDecision::Stalled;
            }
        }
        if repeated || self.failure_rounds >= FAILURE_ROUNDS {
            self.reminded = true;
            ProgressDecision::Remind
        } else {
            ProgressDecision::Continue
        }
    }

    /// Diagnostic fields are host-assigned identities and digests only.
    pub fn diagnostic(&self) -> Value {
        json!({"code":STALLED, "phase":if self.stalled {"stopped"} else {"reminder"},
            "repeatedCall":self.last, "lastProgress":self.last_progress,
            "sameFailureRounds":self.failure_rounds, "consecutiveCalls":self.repeats})
    }

    pub fn reminder(&self) -> String {
        format!(
            "Host execution progress notice. Change the investigation path or conclude honestly from confirmed facts. The host will stop this execution branch if there is still no progress. {}",
            self.diagnostic(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn observation(input: Value, output: Value, status: &str, id: &str) -> ProgressFact {
        ProgressFact::settled(
            "read_file",
            &input,
            &json!({"status":status,"output":output}),
            id,
        )
        .unwrap()
    }

    #[test]
    fn three_matching_calls_warn_once_then_stop_across_serialization() {
        let mut state = StallDetector::default();
        let run = |state: &mut StallDetector, nth| {
            state.settle_round([observation(
                json!({"path":"src/lib.rs","requestId":nth,"timestamp":"2026-12-05T12:00:00Z"}),
                json!({"content":"same contents","createdAt":nth}),
                "success",
                &format!("call-{nth}"),
            )])
        };
        assert_eq!(run(&mut state, 1), ProgressDecision::Continue);
        assert_eq!(run(&mut state, 2), ProgressDecision::Continue);
        assert_eq!(run(&mut state, 3), ProgressDecision::Remind);
        assert!(state.reminder_pending());
        let mut state: StallDetector = serde_json::from_value(json!(state)).unwrap();
        assert_eq!(state.settle_round([]), ProgressDecision::Continue);
        assert_eq!(run(&mut state, 4), ProgressDecision::Stalled);
        assert_eq!(state.diagnostic()["lastProgress"]["callId"], "call-1");
        assert_eq!(state.diagnostic()["repeatedCall"]["callId"], "call-4");
    }

    #[test]
    fn changing_args_and_supplement_reads_do_not_clear_repeated_failure() {
        let mut state = StallDetector::default();
        for i in 1..=6 {
            let failed = observation(
                json!({"path":format!("absent-{i}")}),
                json!({"error":"file_not_found","message":format!("attempt {i}")}),
                "failed",
                "read",
            );
            let supplement = ProgressFact::settled(
                "read_tool_result",
                &json!({"ref":i}),
                &json!({"content":i}),
                "supplement",
            );
            assert!(supplement.is_none());
            assert_eq!(state.settle_round(supplement), ProgressDecision::Continue);
            assert_eq!(
                state.settle_round([failed]),
                match i {
                    1..=4 => ProgressDecision::Continue,
                    5 => ProgressDecision::Remind,
                    _ => ProgressDecision::Stalled,
                }
            );
        }
    }

    #[test]
    fn actual_read_target_prevents_argument_aliases_from_counting_as_progress() {
        let mut state = StallDetector::default();
        for i in 0..7 {
            let result = state.settle_round([observation(
                json!({"path":format!("{}src/lib.rs", "./".repeat(i))}),
                json!({"path":"src/lib.rs","content":"host returned the same file"}),
                "success",
                &format!("read-{i}"),
            )]);
            assert_eq!(
                result,
                match i {
                    0..=4 => ProgressDecision::Continue,
                    5 => ProgressDecision::Remind,
                    _ => ProgressDecision::Stalled,
                }
            );
        }
        assert_eq!(state.diagnostic()["lastProgress"]["callId"], "read-0");
    }
}
