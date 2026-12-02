use super::*;
use crate::{SessionSupervisor, provider::TurnExecutionState};
use peer_protocol::memory::MemoryRef;

pub(crate) const CAPABILITIES: [&str; 6] = [
    "local.matter.create_matter",
    "local.matter.update_matter",
    "local.matter.comment_matter",
    "local.matter.dispatch_matter_run",
    "local.matter.list_matters",
    "local.matter.read_matter",
];

#[derive(Clone, Debug, Default)]
pub(crate) struct TurnMatterAuthorization {
    pub(crate) source: Option<String>,
    pub(crate) target: Option<(String, u64)>,
    pub(crate) can_create: bool,
    pub(crate) memory_refs: Vec<MemoryRef>,
}

pub(crate) fn manifests() -> Vec<(String, Value)> {
    let text = json!({"type":"string"});
    let revision = json!({"type":"integer","minimum":1});
    let object = json!({"type":"object"});
    let definitions = [
        (
            "create_matter",
            "Create a Matter for an explicitly requested or independently verifiable deliverable. Supply brief with title, goal, constraints and doneMeans.",
            json!({"brief":object}),
            &["brief"][..],
        ),
        (
            "update_matter",
            "Update the current Matter. Supply patch with an optional brief, waiting source, status, decision, delivery, or userReceiptRef. Brief edits require briefRevision.",
            json!({"matterId":text,"revision":revision,"briefRevision":revision,"patch":object}),
            &["matterId", "revision", "patch"],
        ),
        (
            "comment_matter",
            "Record a comment on the current Matter. A comment does not authorize execution.",
            json!({"matterId":text,"revision":revision,"body":text}),
            &["matterId", "revision", "body"],
        ),
        (
            "dispatch_matter_run",
            "Dispatch work for the current Matter via the host. For a blocked isolation binding, retry with its sessionId and expectedEpoch and supply the corrected targetRepo or baseRef. Concurrent review requires reviewCommit.",
            json!({"matterId":text,"revision":revision,"run":{
                "type":"object","additionalProperties":false,"required":["executionMode","instruction"],
                "properties":{
                    "executionMode":{"type":"string","enum":["write","read_only_review","read_only_research"]},
                    "instruction":text,
                    "requiredCapabilities":{"type":"array","items":text,"maxItems":24},
                    "sessionId":text,"expectedEpoch":{"type":"integer","minimum":0},
                    "reviewCommit":text,
                    "isolation":{"type":"string","enum":["auto","none","worktree"],"default":"auto"},
                    "targetRepo":{"type":"string","description":"Host-authorized checkout key from the candidate list."},
                    "baseRef":{"type":"string","description":"Locally available named Git ref for a write run. Defaults to the selected checkout HEAD."}
                }
            }}),
            &["matterId", "revision", "run"],
        ),
        (
            "list_matters",
            "Read a bounded directory of active Matters in this workspace.",
            json!({}),
            &[],
        ),
        (
            "read_matter",
            "Read the title and status of a Matter in this workspace.",
            json!({"matterId":text}),
            &["matterId"],
        ),
    ];
    definitions.into_iter().zip(CAPABILITIES).map(|((name, description, properties, required), id)| {
        (name.to_owned(), json!({
            "capabilityId":id, "displayName":name, "description":description, "sideEffectLevel":"L1",
            "modeScopes":["project_agent"],
            "inputSchema":{"type":"object","additionalProperties":false,"properties":properties,"required":required},
        }))
    }).collect()
}

impl MatterService {
    pub(crate) fn execute_tool(
        &self,
        supervisor: &SessionSupervisor,
        state: &mut TurnExecutionState,
        capability: &str,
        call_id: &str,
        args: &Value,
    ) -> Result<Value> {
        let string = |name| args[name].as_str().ok_or_else(invalid);
        match capability {
            "local.matter.list_matters" => {
                return Ok(json!({"ok":true,"items":self.safe_catalog(&state.workspace_id)?}));
            }
            "local.matter.read_matter" => {
                return Ok(
                    json!({"ok":true,"matter":self.safe_item(&state.workspace_id, string("matterId")?)?}),
                );
            }
            _ => {}
        }
        let workspace = state.workspace_id.clone();
        let authorization = state.matter.clone();
        let source = authorization
            .source
            .as_deref()
            .ok_or(MatterError::Rejected("CURRENT_SOURCE_REQUIRED"))?;
        self.admits_memory(&authorization.memory_refs)?;
        let operation_id = format!(
            "turn:{}",
            crate::sha256_hex(format!("{}:{source}:{call_id}", state.turn_id).as_bytes())
        );
        let op = Operation {
            scope: &workspace,
            id: &operation_id,
            actor: Actor::MainBot(source),
            memory_refs: &authorization.memory_refs,
        };
        let result = if capability == "local.matter.create_matter" {
            if !authorization.can_create || authorization.target.is_some() {
                return Err(MatterError::Rejected("MATTER_TARGET_FROZEN"));
            }
            self.create_with_operation(&op, parse(args["brief"].clone())?)?
        } else {
            let id = string("matterId")?;
            let revision = args["revision"].as_u64().ok_or_else(invalid)?;
            if !authorization
                .target
                .as_ref()
                .is_some_and(|(target, frozen)| target == id && *frozen == revision)
            {
                return Err(MatterError::Rejected("MATTER_TARGET_FROZEN"));
            }
            let versions = MatterVersions {
                revision,
                brief_revision: args["briefRevision"].as_u64(),
            };
            match capability {
                "local.matter.update_matter" => {
                    self.update(supervisor, op, id, versions, parse(args["patch"].clone())?)?
                }
                "local.matter.comment_matter" => {
                    self.comment(op, id, Some(versions), string("body")?)?
                }
                "local.matter.dispatch_matter_run" => self.dispatch_run(
                    supervisor,
                    state,
                    &op,
                    id,
                    versions,
                    parse(args["run"].clone())?,
                )?,
                _ => return Err(invalid()),
            }
        };
        let id = result.receipt["matterId"]
            .as_str()
            .ok_or_else(invalid)?
            .to_owned();
        let revision = result.receipt["revision"].as_u64().ok_or_else(invalid)?;
        state.matter.target = Some((id, revision));
        state.matter_changes.push(result.receipt.clone());
        Ok(result.receipt)
    }
}
