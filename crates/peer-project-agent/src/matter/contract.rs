use super::*;
pub(super) use peer_protocol::projection::DeliveryContract;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ExecutionMode {
    ReadOnlyResearch,
    Write,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Isolation {
    None,
    Auto,
    Worktree,
}
impl Isolation {
    pub fn name(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Auto => "auto",
            Self::Worktree => "worktree",
        }
    }
}
fn unique<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<BTreeSet<String>, D::Error> {
    let values = Vec::<String>::deserialize(d)?;
    let n = values.len();
    let set: BTreeSet<_> = values.into_iter().collect();
    if set.len() != n {
        return Err(serde::de::Error::custom("duplicate capability"));
    }
    Ok(set)
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ExecutionContract {
    #[serde(
        default,
        rename = "deliveryContract",
        skip_serializing_if = "Option::is_none",
        deserialize_with = "required_delivery"
    )]
    pub delivery_contract: Option<DeliveryContract>,
    pub(super) execution_mode: ExecutionMode,
    pub read_only: bool,
    pub kind: String,
    pub(super) isolation: Isolation,
    #[serde(deserialize_with = "serde::Deserialize::deserialize")]
    pub target_repo: Option<String>,
    #[serde(deserialize_with = "serde::Deserialize::deserialize")]
    pub base_ref: Option<String>,
    #[serde(deserialize_with = "unique")]
    pub capability_ceiling: BTreeSet<String>,
    pub grant_origin: String,
}
pub(super) fn required_delivery<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Option<DeliveryContract>, D::Error> {
    DeliveryContract::deserialize(d).map(Some)
}
impl ExecutionContract {
    pub(crate) fn resolve_binding(&mut self, binding: &Value) {
        self.target_repo = binding["repoKey"].as_str().map(str::to_owned);
        self.base_ref = binding["baselineCommit"].as_str().map(str::to_owned);
        self.isolation = if binding["executionIsolation"] == "worktree" {
            Isolation::Worktree
        } else {
            Isolation::None
        };
        self.delivery_contract = Some(self.delivery());
    }
    pub fn delivery(&self) -> DeliveryContract {
        self.delivery_contract.unwrap_or(
            if self.read_only && matches!(self.kind.as_str(), "research" | "review") {
                DeliveryContract::ResearchReport
            } else {
                DeliveryContract::CodePatch
            },
        )
    }
    pub fn validate_delivery(&self, managed: bool) -> Result<()> {
        match self.delivery() {
            DeliveryContract::ResearchReport => Ok(()),
            DeliveryContract::ConditionalFix if self.read_only => Ok(()),
            _ if !self.read_only && managed && self.isolation != Isolation::None => Ok(()),
            _ => Err(MatterError::Rejected(
                "delivery_requires_authorized_worktree",
            )),
        }
    }

    pub fn mode(&self) -> &'static str {
        if self.read_only {
            "read_only_research"
        } else {
            "write"
        }
    }
    pub fn root(read_only: bool, isolation: &str, operation: &str) -> Result<Self> {
        Ok(Self {
            delivery_contract: Some(if read_only {
                DeliveryContract::ResearchReport
            } else {
                DeliveryContract::CodePatch
            }),
            execution_mode: if read_only {
                ExecutionMode::ReadOnlyResearch
            } else {
                ExecutionMode::Write
            },
            read_only,
            kind: if read_only { "research" } else { "code" }.into(),
            isolation: serde_json::from_value(json!(isolation))
                .map_err(|_| MatterError::Rejected("invalid_isolation"))?,
            target_repo: None,
            base_ref: None,
            capability_ceiling: BTreeSet::new(),
            grant_origin: format!("dispatch:{}", crate::sha256_json(&json!(operation))),
        })
    }
}
pub(super) struct ValidatedContract(ExecutionContract);
impl ValidatedContract {
    pub fn get(&self) -> &ExecutionContract {
        &self.0
    }
}
pub(super) enum ContractRequest {
    Dispatch(ExecutionContract),
    Inherit,
    Narrow {
        drop_capabilities: Vec<String>,
        force_read_only: bool,
    },
}
pub(super) fn build_contract(
    parent: Option<&ExecutionContract>,
    request: ContractRequest,
    holds_lease: bool,
) -> Result<ValidatedContract> {
    let invalid = || MatterError::Rejected("invalid_execution_contract");
    let mut c = match (parent, request) {
        (None, ContractRequest::Dispatch(c)) => c,
        (Some(c), ContractRequest::Inherit) => c.clone(),
        (
            Some(c),
            ContractRequest::Narrow {
                drop_capabilities,
                force_read_only,
            },
        ) => {
            let mut next = c.clone();
            for id in drop_capabilities {
                if !next.capability_ceiling.remove(&id) {
                    return Err(invalid());
                }
            }
            if force_read_only {
                next.read_only = true;
                next.execution_mode = ExecutionMode::ReadOnlyResearch;
                next.kind = "research".into()
            }
            next
        }
        _ => return Err(invalid()),
    };
    if !holds_lease
        || c.read_only != (c.execution_mode == ExecutionMode::ReadOnlyResearch)
        || !matches!(c.kind.as_str(), "research" | "code")
        || !c
            .grant_origin
            .strip_prefix("dispatch:")
            .or_else(|| c.grant_origin.strip_prefix("upgrade:"))
            .is_some_and(|v| v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit()))
        || c.base_ref.as_ref().is_some_and(|s| {
            !matches!(s.len(), 40 | 64) || !s.bytes().all(|b| b.is_ascii_hexdigit())
        })
    {
        return Err(invalid());
    }
    if c.read_only {
        c.capability_ceiling.clear()
    }
    Ok(ValidatedContract(c))
}
#[test]
fn readonly_inheritance() {
    let c = ExecutionContract::root(true, "none", "dispatch").unwrap();
    let next = build_contract(Some(&c), ContractRequest::Inherit, true).unwrap();
    assert!(next.get().read_only);
    assert!(build_contract(Some(&c), ContractRequest::Dispatch(c.clone()), true).is_err());
    let mut wire = json!(c);
    wire["capability_ceiling"] = json!(["write", "write"]);
    assert!(serde_json::from_value::<ExecutionContract>(wire).is_err());
}

pub(crate) const REPORT_FORMAT: &str = "For research_report and conditional_fix include a JSON object in a ```peer-delivery or ```json fenced block in report.md. Multiline JSON is supported. Use nonempty string fields. research_report requires scope, method, evidence, counterexamples and uncovered (explicit none or explain why). conditional_fix requires reproduction, environment, expected, actual, evidence and conclusion (no_defect, defect_fixed, defect_blocked with blocker and nextAction, or incomplete). For code_patch write clear Markdown describing changes and test results. The host checks Git and Evidence. If provided, commit must match HEAD.";

#[test]
fn delivery_admission_matrix() {
    for delivery in [
        DeliveryContract::ResearchReport,
        DeliveryContract::ConditionalFix,
        DeliveryContract::CodePatch,
    ] {
        for read in [true, false] {
            for managed in [true, false] {
                let mut c =
                    ExecutionContract::root(read, if managed { "worktree" } else { "none" }, "op")
                        .unwrap();
                c.delivery_contract = Some(delivery);
                let allowed = match delivery {
                    DeliveryContract::ResearchReport => true,
                    DeliveryContract::ConditionalFix => read || managed,
                    DeliveryContract::CodePatch => !read && managed,
                };
                assert_eq!(c.validate_delivery(managed).is_ok(), allowed);
            }
        }
    }
}
