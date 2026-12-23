//! Deterministic rules over host-owned facts. Neither a rule nor its receipt
//! grants execution permission or changes an already-settled tool effect.

use serde::{Deserialize, Serialize};
use std::{
    io,
    path::{Component, Path},
    time::{Duration, Instant},
};

const MAX_RULES: usize = 128;
const MAX_OBJECTS: usize = 256;
const MAX_SCAN_BYTES: usize = 1024 * 1024;
const MAX_HELPER_OUTPUT: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HookPhase {
    PreDispatch,
    PreToolUse,
    PostToolUse,
    PreCommit,
    PreHandoff,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum HookLayer {
    GlobalReadOnly,
    WorkspaceReviewed,
    BotPolicy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HookSource {
    GlobalReadOnly,
    WorkspaceReviewed,
    BotPolicyReviewed,
    Untrusted,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HookDecision {
    Pass,
    Ask,
    Deny,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HookFailure {
    UntrustedSource,
    InvalidSnapshot,
    StaleRevision,
    InvalidFacts,
    SensitivePath,
    DestructiveCommand,
    SecretDetected,
    ScanUnavailable,
    CommitGate,
    RuleDenied,
    Timeout,
    Cancelled,
    HelperCrash,
    HelperExit,
    InvalidHelperOutput,
    AuditUnavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rule {
    RequireApproval,
    Deny,
    /// A host-observed result from a locked helper. There is no arbitrary script
    /// loader in this layer. An absent observation blocks this rule.
    RequireHelperReceipt,
}

#[derive(Clone, Debug)]
pub struct HookDefinition {
    pub id: u32,
    pub layer: HookLayer,
    pub priority: u16,
    pub phase: HookPhase,
    pub rule: Rule,
}

pub struct HookSnapshot {
    revision: u64,
    rules: Vec<HookDefinition>,
}

impl HookSnapshot {
    pub fn reviewed(
        revision: u64,
        layers: impl IntoIterator<Item = (HookSource, Vec<HookDefinition>)>,
    ) -> Result<Self, HookFailure> {
        if revision == 0 {
            return Err(HookFailure::InvalidSnapshot);
        }
        let mut rules = Vec::new();
        let mut ids = std::collections::BTreeSet::new();
        for (source, definitions) in layers {
            let layer = match source {
                HookSource::GlobalReadOnly => HookLayer::GlobalReadOnly,
                HookSource::WorkspaceReviewed => HookLayer::WorkspaceReviewed,
                HookSource::BotPolicyReviewed => HookLayer::BotPolicy,
                HookSource::Untrusted => return Err(HookFailure::UntrustedSource),
            };
            if definitions.len() > MAX_RULES - rules.len() {
                return Err(HookFailure::InvalidSnapshot);
            }
            for definition in definitions {
                if definition.layer != layer || definition.id == 0 || !ids.insert(definition.id) {
                    return Err(HookFailure::InvalidSnapshot);
                }
                rules.push(definition);
            }
        }
        rules.sort_by_key(|rule| (rule.layer, rule.priority, rule.id));
        Ok(Self { revision, rules })
    }
}

#[derive(Clone, Copy, Debug)]
pub enum ObservedHelper<'a> {
    Exited { code: i32, stdout: &'a [u8] },
    TimedOut,
    Crashed,
    Cancelled,
}

#[derive(Clone, Copy, Debug)]
pub enum Action<'a> {
    Dispatch,
    GovernedTool,
    Write {
        normalized_path: &'a Path,
    },
    Execute {
        program: &'a str,
        argv: &'a [&'a str],
        destructive_grant: bool,
    },
    ToolSettled {
        original_receipt_committed: bool,
        output: &'a [u8],
    },
    Commit {
        candidate: ScanInput<'a>,
        gate_verified: bool,
    },
    Handoff {
        candidate: ScanInput<'a>,
    },
}

#[derive(Clone, Copy, Debug)]
pub enum ScanInput<'a> {
    Frozen(&'a [&'a [u8]]),
    Unavailable,
}

/// The host freezes these facts under its Claim and associates helper
/// observations with the same revision, effect and action digest.
pub struct HookFacts<'a> {
    pub run_id: u128,
    pub attempt_id: u64,
    pub lease_epoch: u64,
    pub effect_id: u64,
    pub action_digest: [u8; 32],
    pub policy_revision: u64,
    pub action: Action<'a>,
    pub helper_receipts: &'a [(u32, ObservedHelper<'a>)],
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct HookAuditEvent {
    pub phase: HookPhase,
    pub run_id: u128,
    pub attempt_id: u64,
    pub lease_epoch: u64,
    pub effect_id: u64,
    pub action_digest: [u8; 32],
    pub policy_revision: u64,
    pub decision: HookDecision,
    pub rule_id: Option<u32>,
    pub failure: Option<HookFailure>,
    pub original_receipt_committed: bool,
}

pub struct PeerLifecycleHooks;

impl PeerLifecycleHooks {
    pub fn evaluate(
        phase: HookPhase,
        facts: &HookFacts<'_>,
        snapshot: &HookSnapshot,
        budget: Duration,
        mut audit: impl FnMut(&HookAuditEvent) -> io::Result<()>,
    ) -> HookAuditEvent {
        let ceiling = if matches!(phase, HookPhase::PreCommit | HookPhase::PreHandoff) {
            Duration::from_secs(2)
        } else {
            Duration::from_millis(250)
        };
        let deadline = Instant::now() + budget.min(ceiling);
        let mut event = HookAuditEvent {
            phase,
            run_id: facts.run_id,
            attempt_id: facts.attempt_id,
            lease_epoch: facts.lease_epoch,
            effect_id: facts.effect_id,
            action_digest: facts.action_digest,
            policy_revision: facts.policy_revision,
            decision: HookDecision::Pass,
            rule_id: None,
            failure: None,
            original_receipt_committed: matches!(
                facts.action,
                Action::ToolSettled {
                    original_receipt_committed: true,
                    ..
                }
            ),
        };
        let outcome = evaluate(phase, facts, snapshot, deadline, &mut event);
        if let Err(failure) = outcome {
            event.decision = HookDecision::Deny;
            event.failure = Some(failure);
        }
        if audit(&event).is_err() {
            event.decision = HookDecision::Deny;
            event.failure = Some(HookFailure::AuditUnavailable);
        }
        event
    }
}

fn evaluate(
    phase: HookPhase,
    facts: &HookFacts<'_>,
    snapshot: &HookSnapshot,
    deadline: Instant,
    event: &mut HookAuditEvent,
) -> Result<(), HookFailure> {
    use HookFailure::*;
    check_deadline(deadline)?;
    if facts.policy_revision != snapshot.revision {
        return Err(StaleRevision);
    }
    if facts.run_id == 0
        || facts.attempt_id == 0
        || facts.lease_epoch == 0
        || facts.effect_id == 0
        || facts.action_digest == [0; 32]
        || facts.helper_receipts.len() > MAX_RULES
    {
        return Err(InvalidFacts);
    }
    let mut receipts = std::collections::BTreeMap::new();
    for &(id, receipt) in facts.helper_receipts {
        if receipts.insert(id, receipt).is_some() {
            return Err(InvalidFacts);
        }
    }
    evaluate_guards(phase, facts.action, deadline)?;
    for rule in snapshot.rules.iter().filter(|rule| rule.phase == phase) {
        check_deadline(deadline)?;
        let result = match rule.rule {
            Rule::RequireApproval => Ok(HookDecision::Ask),
            Rule::Deny => Ok(HookDecision::Deny),
            Rule::RequireHelperReceipt => parse_helper(receipts.remove(&rule.id)),
        };
        match result {
            Ok(HookDecision::Deny) => {
                event.rule_id = Some(rule.id);
                return Err(RuleDenied);
            }
            Ok(decision) if decision > event.decision => {
                event.decision = decision;
                event.rule_id = Some(rule.id);
            }
            Ok(_) => {}
            Err(failure) => {
                event.rule_id = Some(rule.id);
                return Err(failure);
            }
        }
    }
    if !receipts.is_empty() {
        return Err(InvalidFacts);
    }
    check_deadline(deadline)
}

fn check_deadline(deadline: Instant) -> Result<(), HookFailure> {
    if Instant::now() >= deadline {
        return Err(HookFailure::Timeout);
    }
    Ok(())
}

fn parse_helper(receipt: Option<ObservedHelper<'_>>) -> Result<HookDecision, HookFailure> {
    use HookFailure::*;
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Report {
        decision: HookDecision,
    }

    match receipt {
        Some(ObservedHelper::Exited { code: 0, stdout }) if stdout.len() <= MAX_HELPER_OUTPUT => {
            serde_json::from_slice::<Report>(stdout)
                .map(|report| report.decision)
                .map_err(|_| InvalidHelperOutput)
        }
        Some(ObservedHelper::Exited { code: 0, .. }) => Err(InvalidHelperOutput),
        Some(ObservedHelper::Exited { .. }) => Err(HelperExit),
        Some(ObservedHelper::TimedOut) => Err(Timeout),
        Some(ObservedHelper::Cancelled) => Err(Cancelled),
        Some(ObservedHelper::Crashed) | None => Err(HelperCrash),
    }
}

fn evaluate_guards(
    phase: HookPhase,
    action: Action<'_>,
    deadline: Instant,
) -> Result<(), HookFailure> {
    use HookFailure::*;
    match (phase, action) {
        (HookPhase::PreDispatch, Action::Dispatch)
        | (HookPhase::PreToolUse, Action::GovernedTool) => Ok(()),
        (HookPhase::PreToolUse, Action::Write { normalized_path }) => {
            let mut previous_git = false;
            if !normalized_path.is_absolute() || normalized_path.as_os_str().len() > 4096 {
                return Err(InvalidFacts);
            }
            for component in normalized_path.components() {
                match component {
                    Component::ParentDir | Component::CurDir => return Err(InvalidFacts),
                    Component::Normal(name) => {
                        let name = name.to_str().ok_or(InvalidFacts)?;
                        if matches!(
                            name.to_lowercase().as_str(),
                            ".ssh"
                                | ".aws"
                                | ".gnupg"
                                | ".kube"
                                | ".netrc"
                                | ".env"
                                | "keychains"
                                | "cookies"
                                | "login data"
                                | "local state"
                                | "key4.db"
                                | "logins.json"
                        ) || name.eq_ignore_ascii_case("soul.md")
                            || previous_git && name.eq_ignore_ascii_case("hooks")
                        {
                            return Err(SensitivePath);
                        }
                        previous_git = name.eq_ignore_ascii_case(".git");
                    }
                    _ => {}
                }
            }
            Ok(())
        }
        (
            HookPhase::PreToolUse,
            Action::Execute {
                program,
                argv,
                destructive_grant,
            },
        ) => {
            if program.len() > 4096 || argv.len() > 256 || argv.iter().any(|arg| arg.len() > 4096) {
                return Err(InvalidFacts);
            }
            let executable = program.rsplit(['/', '\\']).next().unwrap_or_default();
            let executable = executable.to_ascii_lowercase();
            let executable = executable.strip_suffix(".exe").unwrap_or(&executable);
            let has = |argument: &str| argv.contains(&argument);
            let force_push = executable == "git"
                && has("push")
                && argv.iter().any(|arg| {
                    arg.starts_with('+')
                        || arg.starts_with("--force")
                        || arg
                            .strip_prefix('-')
                            .is_some_and(|flags| !flags.starts_with('-') && flags.contains('f'))
                });
            let root_removal = executable == "rm"
                && argv.iter().any(|arg| matches!(*arg, "/" | "/*" | "\\"))
                && argv.iter().any(|arg| {
                    *arg == "--recursive"
                        || arg
                            .strip_prefix('-')
                            .is_some_and(|flags| flags.contains(['r', 'R']))
                });
            let unchecked_shell = matches!(
                executable,
                "sh" | "bash" | "zsh" | "dash" | "fish" | "pwsh" | "powershell" | "cmd"
            );
            if matches!(
                executable,
                "sudo" | "su" | "doas" | "pkexec" | "runas" | "rm" | "diskutil"
            ) || force_push
                || root_removal
                || unchecked_shell
                || executable == "git" && has("reset") && has("--hard") && !destructive_grant
            {
                return Err(DestructiveCommand);
            }
            Ok(())
        }
        (
            HookPhase::PostToolUse,
            Action::ToolSettled {
                original_receipt_committed: true,
                output,
            },
        ) => scan(ScanInput::Frozen(&[output]), deadline),
        (
            HookPhase::PreCommit,
            Action::Commit {
                candidate,
                gate_verified,
            },
        ) => {
            scan(candidate, deadline)?;
            if !gate_verified {
                return Err(CommitGate);
            }
            Ok(())
        }
        (HookPhase::PreHandoff, Action::Handoff { candidate }) => scan(candidate, deadline),
        _ => Err(InvalidFacts),
    }
}

// The ASCII identifier boundary is the same as (?-u:\b) before a word prefix.
fn credential_starts_at(text: &str, start: usize) -> bool {
    start == 0 || {
        let previous = text.as_bytes()[start - 1];
        !previous.is_ascii_alphanumeric() && previous != b'_'
    }
}

fn contains_prefixed_credential(line: &str) -> bool {
    [
        "sk-",
        "sk_live_",
        "rk_live_",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "xoxb-",
        "xoxp-",
        "AIza",
        "AKIA",
        "ASIA",
    ]
    .into_iter()
    .any(|prefix| {
        line.match_indices(prefix).any(|(start, _)| {
            credential_starts_at(line, start)
                && line.as_bytes()[start + prefix.len()..]
                    .iter()
                    .take_while(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
                    .take(16)
                    .count()
                    >= 16
        })
    })
}

fn scan(input: ScanInput<'_>, deadline: Instant) -> Result<(), HookFailure> {
    let ScanInput::Frozen(objects) = input else {
        return Err(HookFailure::ScanUnavailable);
    };
    if objects.len() > MAX_OBJECTS {
        return Err(HookFailure::ScanUnavailable);
    }
    let mut remaining = MAX_SCAN_BYTES;
    for object in objects {
        check_deadline(deadline)?;
        remaining = remaining
            .checked_sub(object.len())
            .ok_or(HookFailure::ScanUnavailable)?;
        let text = std::str::from_utf8(object).map_err(|_| HookFailure::ScanUnavailable)?;
        if text.contains('\0') {
            return Err(HookFailure::ScanUnavailable);
        }
        for line in text.lines() {
            check_deadline(deadline)?;
            let line_lower = line.to_ascii_lowercase();
            if line.contains("-----BEGIN ") && line.contains("PRIVATE KEY-----")
                || [
                    "postgres://",
                    "postgresql://",
                    "mysql://",
                    "mongodb://",
                    "mongodb+srv://",
                    "redis://",
                ]
                .iter()
                .any(|scheme| {
                    line_lower.split_once(scheme).is_some_and(|(_, value)| {
                        value.split('/').next().is_some_and(|authority| {
                            authority
                                .split_once('@')
                                .is_some_and(|(user_info, _)| user_info.contains(':'))
                        })
                    })
                })
                || contains_prefixed_credential(line)
                || line_lower.match_indices("bearer ").any(|(start, prefix)| {
                    credential_starts_at(&line_lower, start)
                        && line_lower[start + prefix.len()..]
                            .trim_start()
                            .bytes()
                            .take_while(|byte| {
                                byte.is_ascii_alphanumeric() || b"._~+/=-".contains(byte)
                            })
                            .take(16)
                            .count()
                            >= 16
                })
            {
                return Err(HookFailure::SecretDetected);
            }
        }
    }
    check_deadline(deadline)
}

#[cfg(test)]
mod credential_boundaries {
    use super::*;

    #[test]
    fn post_tool_scan_uses_an_ascii_identifier_boundary() {
        for text in [
            "PeerAgent/task/task-b0b7afae640a1d10",
            "PeerAgent/task/task-ead11f777c170a12",
            "disk-1234567890abcdef",
            "desk-1234567890abcdef",
            "mask-0123456789abcdef",
            "_sk-0123456789abcdef",
        ] {
            assert!(
                scan(
                    ScanInput::Frozen(&[text.as_bytes()]),
                    Instant::now() + Duration::from_secs(1)
                )
                .is_ok(),
                "{text}"
            );
        }
        for text in [
            "sk-0123456789abcdef",
            "\"sk-0123456789abcdef\"",
            "(sk-0123456789abcdef)",
            "OPENAI_API_KEY=sk-proj-0123456789abcdef",
            "Authorization: Bearer sk-0123456789abcdef",
            "中文sk-ant-0123456789abcdef",
            "path/ghp_0123456789abcdef",
            ",github_pat_0123456789abcdef",
            "AWS:AKIA0123456789ABCDEF",
            "-----BEGIN PRIVATE KEY-----",
        ] {
            assert_eq!(
                scan(
                    ScanInput::Frozen(&[text.as_bytes()]),
                    Instant::now() + Duration::from_secs(1)
                ),
                Err(HookFailure::SecretDetected)
            );
        }
    }
}
