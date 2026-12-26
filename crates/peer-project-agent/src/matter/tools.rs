use super::*;
use crate::{SessionSupervisor, provider::TurnExecutionState};
use peer_protocol::memory::MemoryRef;
use std::path::PathBuf;

pub(crate) const CANCEL_CAPABILITY: &str = "local.matter.matter_cancel";
pub(crate) const WORKER_MATTER_LIST_CAPABILITY: &str = "local.matter.list";
pub(crate) const WORKER_MATTER_READ_CAPABILITY: &str = "local.matter.read";
pub(crate) const WORKER_MATTER_DIAGNOSTICS_CAPABILITY: &str = "local.matter.diagnostics";
pub(crate) const FORCE_CLEANUP_REVIEW: &str =
    "Force-delete the managed worktree and discard its uncommitted changes.";

pub(crate) fn bound_capability(id: &str) -> bool {
    matches!(
        id,
        "local.file.read"
            | "local.file.list"
            | "local.file.search"
            | "local.file.write"
            | "local.file.trash"
            | "local.file.edit"
            | "local.git.query"
            | "local.shell.exec"
            | "local.shell.stop"
            | "local.web.fetch"
            | "local.web.search"
            | "local.delegation.post_reply"
            | WORKER_MATTER_LIST_CAPABILITY
            | WORKER_MATTER_READ_CAPABILITY
            | WORKER_MATTER_DIAGNOSTICS_CAPABILITY
            | "local.matter.matter_dispatch"
            | "local.matter.update_matter"
            | "local.matter.matter_read"
            | "local.matter.matter_diagnostics"
            | "local.matter.matter_post"
            | "local.matter.matter_submit"
            | "local.matter.matter_resolve"
            | "local.matter.matter_ask"
            | "local.matter.matter_cite_reply"
            | "local.matter.matter_spec_write"
            | "local.matter.handoff_run"
            | CANCEL_CAPABILITY
    )
}

pub(crate) fn bound_arguments(id: &str, capability: &str, args: &Value) -> bool {
    if matches!(
        capability,
        WORKER_MATTER_LIST_CAPABILITY
            | WORKER_MATTER_READ_CAPABILITY
            | WORKER_MATTER_DIAGNOSTICS_CAPABILITY
    ) {
        return true;
    }
    fn matches_target(id: &str, v: &Value) -> bool {
        match v {
            Value::Object(o) => o.iter().all(|(k, x)| match k.as_str() {
                "matterId" | "matter_id" => x == id,
                _ => matches_target(id, x),
            }),
            Value::Array(a) => a.iter().all(|x| matches_target(id, x)),
            _ => true,
        }
    }
    if capability == "local.matter.matter_cite_reply" {
        return args["matter_id"] == id && matches_target(id, args);
    }
    if capability == "local.matter.matter_dispatch" && start_request(args).is_err() {
        return false;
    }
    if capability == "local.matter.update_matter" {
        let Some(patch) = args["patch"].as_object() else {
            return false;
        };
        if !(patch.len() == 1 && (patch.contains_key("review") || patch.contains_key("linkPr"))
            || patch.len() == 2
                && args["patch"]["status"] == "delivered"
                && args["patch"]["delivery"]["reviewId"].is_string())
        {
            return false;
        }
    }
    bound_capability(capability)
        && (!capability.starts_with("local.matter.") || args["matterId"] == id)
        && matches_target(id, args)
}

pub(crate) const CAPABILITIES: [&str; 15] = [
    "local.matter.create_matter",
    "local.matter.update_matter",
    "local.matter.comment_matter",
    "local.matter.dispatch_matter_run",
    "local.matter.list_matters",
    "local.matter.read_matter",
    "local.matter.cancel_empty_draft_matter",
    "local.matter.matter_dispatch",
    "local.matter.matter_read",
    "local.matter.matter_diagnostics",
    "local.matter.matter_post",
    "local.matter.matter_submit",
    "local.matter.matter_resolve",
    "local.matter.handoff_run",
    CANCEL_CAPABILITY,
];

#[derive(Clone, Debug, Default)]
pub(crate) struct TurnMatterAuthorization {
    pub(crate) source: Option<String>,
    pub(crate) target: Option<(String, u64)>,
    pub(crate) can_create: bool,
    pub(crate) origin_chat_id: Option<String>,
    pub(crate) group_origin: Option<GroupMatterOrigin>,
    pub(crate) allow_untracked_dispatch: bool,
    pub(crate) memory_refs: Vec<MemoryRef>,
}

#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupMatterOrigin {
    pub group_id: String,
    pub message_id: String,
}

/// Compatibility dispatch is tied to an explicit directive in the admitted user input.
pub(crate) fn explicitly_without_matter(text: &str) -> bool {
    text.lines().any(|line| {
        matches!(
            line.trim()
                .trim_end_matches(['.', '。', '!', '！'])
                .to_ascii_lowercase()
                .as_str(),
            "do not create a matter"
                | "dispatch without a matter"
                | "no matter for this task"
                | "不要立单"
                | "无需立单"
                | "不立任务书"
                | "不要创建任务书"
        )
    })
}

const DISPATCH: &str = "local.matter.matter_dispatch";

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StartRequest {
    operation_id: String,
    matter_id: String,
    expected_revision: u64,
    run: execution::Dispatch,
}
fn start_request(args: &Value) -> Result<StartRequest> {
    let req: StartRequest = parse(args.clone())?;
    validate_key(&req.operation_id)?;
    if req.expected_revision == 0
        || req.matter_id.is_empty()
        || ["sessionId", "expectedEpoch", "reviewCommit"]
            .iter()
            .any(|k| args["run"].get(k).is_some())
    {
        return Err(invalid());
    }
    Ok(req)
}
pub(crate) fn projected_manifests(bound: bool) -> Vec<(String, Value)> {
    let mut all = manifests();
    if bound {
        let mut run = all
            .iter()
            .find(|(name, _)| name == "dispatch_matter_run")
            .unwrap()
            .1["inputSchema"]["properties"]["run"]
            .clone();
        for key in ["sessionId", "expectedEpoch", "reviewCommit"] {
            run["properties"].as_object_mut().unwrap().remove(key);
        }
        all.retain(|(name, _)| name != "dispatch_matter_run");
        let (name, manifest) = all
            .iter_mut()
            .find(|(_, m)| m["capabilityId"] == DISPATCH)
            .unwrap();
        *name = "matter_start_run".into();
        manifest["displayName"] = json!(name);
        manifest["description"] = json!(
            "Start the first Worker on the current pending Matter. Use its exact revision and a stable operationId. This cannot create or reopen a Matter or replace a prior run."
        );
        manifest["inputSchema"] = json!({"type":"object","additionalProperties":false,"required":["matterId","expectedRevision","operationId","run"],"properties":{"matterId":{"type":"string","minLength":1},"expectedRevision":{"type":"integer","minimum":1},"operationId":{"type":"string","minLength":1,"maxLength":160},"run":run}});
    }
    all
}

pub(crate) fn manifests() -> Vec<(String, Value)> {
    let text = json!({"type":"string"});
    let revision = json!({"type":"integer","minimum":1});
    let criteria = json!({"type":"array", "minItems":1, "maxItems":MAX_MATTER_CRITERIA,
        "items":{"type":"object","additionalProperties":false,"required":["id","text"],
            "properties":{"id":text,"text":text}}});
    let brief = json!({"type":"object","additionalProperties":false,"required":["title","goal","doneMeans"],
        "properties":{"title":text,"goal":text,"constraints":{"type":"array","items":text,"maxItems":16},
            "doneMeans":{"anyOf":[text,criteria]}}});
    let review = json!({"type":"object","additionalProperties":false,"required":["candidate","criteria"],
    "properties":{"candidate":{"anyOf":[
        {"type":"object","additionalProperties":false,"required":["sessionId","followUpEpoch","resultRevision"],
          "properties":{"sessionId":text,"followUpEpoch":{"type":"integer","minimum":0},"resultRevision":text}},
        {"type":"object","additionalProperties":false,"required":["kind","evidenceRefs"],
          "properties":{"kind":{"const":"direct"},"evidenceRefs":{"type":"array","items":text,"minItems":1,"maxItems":100}}},
        {"type":"object","additionalProperties":false,"required":["kind"],"properties":{"kind":{"const":"waivers"}}}
    ]},"criteria":{"type":"array","minItems":1,"maxItems":16,"items":{
        "type":"object","additionalProperties":false,"required":["criterionId","status","evidenceRefs","summary"],
        "properties":{"criterionId":text,"status":{"enum":["met","open","waived"]},"evidenceRefs":{
            "type":"array","items":text,"maxItems":100},"summary":text,"waiverReceiptRef":text}
    }}}});
    let patch = json!({"type":"object","additionalProperties":false,"properties":{
        "brief":{"type":"object","description":"Revised title, goal, constraints and doneMeans. User receipt is required for relaxed criteria."},
        "waiting":{"type":"object"},"status":{"enum":["pending","in_progress","waiting","delivered"]},
        "waitingOn":{"type":["object","null"],"additionalProperties":false,"required":["reason"],
            "properties":{"reason":text,"wakeSource":text,"externalRef":text}},
        "externalLink":{"type":"object","additionalProperties":false,"required":["kind","label","url","state"],
            "properties":{"kind":{"enum":["pr","ci","wait","issue","deliverable","url"]},"label":text,"url":text,"state":text}},
        "decision":{"type":"object"},"userReceiptRef":text,
        "review":review,"linkPr":{"type":"object","additionalProperties":false,
            "required":["reviewId","evidenceRef"],"properties":{"reviewId":text,"evidenceRef":text},
            "description":"Associate a pull request only from same-Matter web_fetch Evidence of the canonical GitHub REST API response for its exact frozen candidate."},
        "delivery":{"type":"object","additionalProperties":false,
            "required":["summary","reviewId"],"properties":{"summary":text,"reviewId":text}}
    }});
    let definitions = [
        (
            "create_matter",
            "Create the dossier for new work requiring verified delivery, multiple turns, or delegation. Reuse an active Matter with the same title and goal, or the same source message and title; the host returns that Matter with deduplicated set. For a direct-work dossier, continue in its own thread. Ordinary short replies, lookups and short direct work stay in main chat.",
            json!({"brief":brief}),
            &["brief"][..],
        ),
        (
            "update_matter",
            "Update the frozen Matter. Submit patch.review alone with the current briefRevision, exact result candidate, and evidenced criterion dispositions. Once the candidate is accepted, submit status delivered and delivery summary/reviewId. Submit waitingOn alone to wait for an external event or null to resume. Submit externalLink alone to record an unverified reference.",
            json!({"matterId":text,"revision":revision,"briefRevision":revision,"patch":patch}),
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
            "Dispatch work for the current Matter via the host. Pass a concise workerTitle (10-28 chars) describing what this specific worker run will actually do. For a blocked isolation binding, retry with its sessionId and expectedEpoch and supply the corrected targetRepo or baseRef. Concurrent review requires reviewCommit.",
            json!({"matterId":text,"revision":revision,"run":{
                "type":"object","additionalProperties":false,"required":["executionMode","instruction"],
                "properties":{
                    "executionMode":{"type":"string","enum":["write","read_only_review","read_only_research"]},
                    "instruction":text,
                    "workerTitle":peer_protocol::orchestration::worker_title_schema(),
                    "resourceTags":{"type":"array","items":text,"maxItems":16},
                    "requiredCapabilities":{"type":"array","items":text,"maxItems":24},
                    "sessionId":text,"expectedEpoch":{"type":"integer","minimum":0},
                    "reviewCommit":text,
                    "requireIndependentVerifier":{"type":"boolean"},
                    "profile":{"type":"string","pattern":"^[a-z][a-z0-9_]{0,47}$"},"runtimeSpec":peer_protocol::runtime_harness::worker_runtime_spec_schema(),
                    "deliveryContract":{"type":"string","enum":["research_report","conditional_fix","code_patch"]},"isolation":{"type":"string","enum":["auto","none","worktree"],"default":"auto"},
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
            "Read the current Matter brief, Run identities, evidence and review progress.",
            json!({"matterId":text}),
            &["matterId"],
        ),
        (
            "cancel_empty_draft_matter",
            "Cancel a pending Matter that has never started: no Runs, no pending decision, and no external claim. A Matter that has started, is waiting, needs the user, or has an external effect still requires the user to cancel it.",
            json!({"matterId":text,"reason":text}),
            &["matterId", "reason"],
        ),
        (
            "matter_dispatch",
            "Open one Matter, publish spec.md, and start one Run. Pass a concise workerTitle (10-28 chars) describing what this specific worker run will actually do (never '执行现场' or UUIDs); keep title for the Matter itself. Same operationId and same request replay the original matterId and runId. When dispatching multiple independent read-only investigations in the same turn, pass parallel_split: true or a distinct subgoalId to avoid active_dispatch deduplication. Use in_place for general, ops, cleanup, research, non-Git, multi-repo parent, or Global Bot work; use git_worktree for isolated parallel code edits inside a Git repo. Include goal, key constraints, referenced same-Bot Matter numbers (e.g. #30 — workers can read them via matter_list/matter_read), and external reference paths in specBody; summarize key external rules when not in FullLocal. Read spec.md by path; do not paste it back.",
            json!({"operationId":text,"title":text,"workerTitle":peer_protocol::orchestration::worker_title_schema(),"goal":text,"constraints":{"type":"array","items":text,"maxItems":16},"doneMeans":{"anyOf":[text,{"type":"array","items":text}]},"specBody":text,"instruction":text,"requiredCapabilities":{"type":"array","items":text,"maxItems":24},"parallel_split":{"type":"boolean"},"subgoalId":text,"taskKind":{"type":"string","enum":["general","research","code","ops"]},"accessMode":{"type":"string","enum":["read_only","workspace_write"]},"workspaceBinding":{"type":"string","enum":["in_place","git_worktree"]},"deliveryContract":{"type":"string","enum":["research_report","conditional_fix","code_patch"]},"workspaceMode":{"enum":["worktree","git_worktree","in_place","shared_workspace","read_only"]},"targetRepo":{"type":"string","description":"Authorized direct-child Git repository relative to the workspace. Required for git_worktree isolation when the workspace root is a multi-repository parent."},"baseRef":text,"baseSha":text,"profile":{"type":"string","pattern":"^[a-z][a-z0-9_]{0,47}$"},"runtimeSpec":peer_protocol::runtime_harness::worker_runtime_spec_schema(),"isolation":{"type":"string","enum":["auto","none","in_place","worktree","git_worktree","shared_workspace","read_only"],"description":"Use in_place (alias of none/shared_workspace) for direct authorized workspace execution, git_worktree (alias of worktree) for an isolated managed Git checkout, or read_only for exploration."}}),
            &["operationId", "title", "goal", "doneMeans", "specBody"],
        ),
        (
            "matter_read",
            "Read lifecycle, waiting owner, artifact pointers and incremental matter events. Use includeSpec or includeReport for artifact text and pass specNextOffset or reportNextOffset as specOffset or reportOffset to continue.",
            json!({"matterId":text,"afterSeq":{"type":"integer","minimum":0},"limit":{"type":"integer","minimum":1,"maximum":200},"includeSpec":{"type":"boolean"},"includeReport":{"type":"boolean"},"specOffset":{"type":"integer","minimum":0},"reportOffset":{"type":"integer","minimum":0}}),
            &["matterId"],
        ),
        (
            "matter_diagnostics",
            "Read redacted, workspace-scoped host execution diagnostics for a Matter/Run (or workspace-wide recent anomalies when matterId is omitted): run states, control_operations, fail-open diagnostics.jsonl error chains (exact stage, exitCode, redacted Git stderr/denials), and worktree snapshot.",
            json!({"matterId":text,"runId":text,"limit":{"type":"integer","minimum":1,"maximum":50}}),
            &[],
        ),
        (
            "matter_post",
            "Append progress, question, reply, needs_you, or revision_request. Questions wake the parent. A reply or revision continues the same Run.",
            json!({"matterId":text,"operationId":text,"kind":{"enum":["progress","question","reply","needs_you","revision_request"]},"body":text,"expectedRevision":revision,"detailMarkdown":text,"blocking":{"type":"boolean"},"replyTo":text,"mustFix":{"type":"array","items":text},"options":{"type":"array","items":text,"maxItems":8},"recommended":text}),
            &["matterId", "operationId", "kind", "body"],
        ),
        (
            "matter_submit",
            "Publish report.md and let the host collect diff.json. A late submit after cancel or done is archived and does not reopen the Matter.",
            json!({"matterId":text,"operationId":text,"shortSummary":text,"reportBody":text,"runId":text,"openRisks":{"type":"array","items":text}}),
            &["matterId", "operationId", "shortSummary"],
        ),
        (
            "matter_resolve",
            "Accept the current Matter candidate through its verified completion criteria, or cancel the Matter. Acceptance does not merge branches.",
            json!({"matterId":text,"operationId":text,"expectedRevision":revision,"outcome":{"enum":["done","cancelled"]},"summary":text,"cleanupWorktree":{"type":"boolean"},"runId":text,"followUpEpoch":{"type":"integer","minimum":0},"briefRevision":revision,"resultRevision":text,"evidenceRefs":{"type":"array","items":text},"verifiedCriteria":{"type":"array","items":{"type":"object","properties":{"criterionId":text,"status":{"enum":["met","waived"]},"summary":text,"evidenceRefs":{"type":"array","items":text},"waiverReceiptRef":text},"required":["criterionId","status","summary"]}}}),
            &[
                "matterId",
                "operationId",
                "expectedRevision",
                "outcome",
                "summary",
            ],
        ),
        (
            "matter_handoff_run",
            "After the previous Run has stopped or settled (including migrated legacy runs without an active Worker), start the next governed Run and publish a pointer pack for spec.md, report.md, diff.json and run-brief.md. Pass a concise workerTitle (10-28 chars) describing what this successor run will actually do. Note any referenced same-Bot Matter numbers (workers can read them via matter_list/matter_read) and external read-only reference paths in brief.",
            json!({"matterId":text,"operationId":text,"workerTitle":peer_protocol::orchestration::worker_title_schema(),"title":peer_protocol::orchestration::worker_title_schema(),"brief":text,"deliveryContract":{"type":"string","enum":["research_report","conditional_fix","code_patch"]},"upgradeToWrite":{"type":"object","additionalProperties":false,"description":"Upgrade a read-only Run into a write Run (in_place or git_worktree) with FullLocal or SessionLocal authorization. Mutually exclusive with narrow.","properties":{"workspaceBinding":{"type":"string","enum":["in_place","git_worktree"]},"isolation":{"type":"string","enum":["auto","none","in_place","shared_workspace","worktree","git_worktree"]},"targetRepo":text,"baseRef":text}},"narrow":{"type":"object","additionalProperties":false,"properties":{"force_read_only":{"type":"boolean"},"drop_capabilities":{"type":"array","items":text}},"required":["force_read_only","drop_capabilities"]},"targetRuntime":peer_protocol::runtime_harness::worker_runtime_spec_schema()}),
            &["matterId", "operationId", "brief"],
        ),
        (
            "matter_cancel",
            "Stop the active Run or cancel the Matter. Request cleanup to retire its managed worktree.",
            json!({"matterId":text,"operationId":text,"reason":{"type":"string","maxLength":2000},"scope":{"enum":["matter","run_only"]},"expectedRevision":revision,"cleanupWorktree":{"type":"boolean"},"force":{"type":"boolean","default":false,"description":"When cleanupWorktree is true, force-remove a dirty managed worktree and discard uncommitted changes inside it. Only pass true after explicit user confirmation."}}),
            &["matterId", "operationId", "reason"],
        ),
    ];
    definitions.into_iter().zip(CAPABILITIES).map(|((name, description, properties, required), id)| {
        (name.to_owned(), json!({
            "capabilityId":id, "displayName":name, "description":description, "sideEffectLevel":if id == CANCEL_CAPABILITY {"L2"} else {"L1"},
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
        self.execute_operation(supervisor, state, capability, call_id, args, None)
    }

    fn execute_operation(
        &self,
        supervisor: &SessionSupervisor,
        state: &mut TurnExecutionState,
        capability: &str,
        call_id: &str,
        args: &Value,
        control_key: Option<&str>,
    ) -> Result<Value> {
        if let Some((id, _)) = state.logical.as_ref().and_then(|t| t.task.as_ref())
            && !bound_arguments(id, capability, args)
        {
            return Err(MatterError::Rejected("MATTER_TARGET_FROZEN"));
        }
        if capability == DISPATCH
            && let Some(t) = state.logical.clone().filter(|t| t.task.is_some())
        {
            let req = start_request(args)?;
            let (id, brief) = t.task.as_ref().ok_or_else(invalid)?;
            t.check().map_err(MatterError::RuntimeRejected)?;
            if !state.holds_lease
                || t.logical != state.conversation_id
                || t.turn != state.turn_id
                || t.token().fence.workspace != state.workspace_id
                || state.matter.source.as_ref() != Some(&t.input_ref)
                || &req.matter_id != id
            {
                return Err(MatterError::Rejected("MATTER_TARGET_FROZEN"));
            }
            let scope = state.workspace_id.clone();
            let auth = state.matter.clone();
            self.admits_memory(&auth.memory_refs)?;
            let op = Operation {
                scope: &scope,
                id: &req.operation_id,
                actor: Actor::MainBot(&t.input_ref),
                memory_refs: &auth.memory_refs,
            };
            let versions = MatterVersions {
                revision: req.expected_revision,
                brief_revision: Some(*brief),
            };
            let result = self.dispatch_run(supervisor, state, &op, id, versions, req.run)?;
            if !result.replay {
                state.matter.target = Some((
                    id.clone(),
                    result.receipt["revision"].as_u64().ok_or_else(invalid)?,
                ));
                state.matter_changes.push(result.receipt.clone());
            }
            return Ok(result.receipt);
        }
        let string = |name| args[name].as_str().ok_or_else(invalid);
        if matches!(
            capability,
            "local.matter.matter_dispatch"
                | "local.matter.matter_read"
                | "local.matter.matter_diagnostics"
                | "local.matter.matter_post"
                | "local.matter.matter_submit"
                | "local.matter.matter_resolve"
                | "local.matter.handoff_run"
                | CANCEL_CAPABILITY
        ) {
            return self.execute_live(supervisor, state, capability, args);
        }
        match capability {
            "local.matter.list_matters" => {
                return Ok(json!({"ok":true,"items":self.safe_catalog(&state.workspace_id)?}));
            }
            "local.matter.read_matter" => {
                let mut matter = self.turn_context(&state.workspace_id, string("matterId")?)?;
                if let Some(target) = matter["target"].as_object().cloned() {
                    matter.as_object_mut().ok_or_else(invalid)?.extend(target);
                }
                return Ok(json!({"ok":true,"matter":matter}));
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
        let operation_id = if let Some(key) = control_key {
            format!(
                "control:{}",
                crate::sha256_json(&json!([workspace, source, key]))
            )
        } else {
            format!(
                "turn:{}",
                crate::sha256_hex(format!("{}:{source}:{call_id}", state.turn_id).as_bytes())
            )
        };
        let op = Operation {
            scope: &workspace,
            id: &operation_id,
            actor: Actor::MainBot(source),
            memory_refs: &authorization.memory_refs,
        };
        if capability == "local.matter.cancel_empty_draft_matter" {
            let commit = self.cancel_empty_draft(&op, string("matterId")?, string("reason")?)?;
            state.matter_changes.push(commit.receipt.clone());
            return Ok(commit.receipt);
        }
        let result = if capability == "local.matter.create_matter" {
            if authorization.allow_untracked_dispatch {
                return Err(MatterError::Rejected("EXPLICIT_WITHOUT_MATTER"));
            }
            let brief: Brief = parse(args["brief"].clone())?;
            let body = args
                .get("specBody")
                .map(|v| v.as_str().ok_or_else(invalid))
                .transpose()?;
            if let Some((target_id, _)) = authorization.target.clone() {
                if let Some(existing) = self.matching_open_matter(
                    &workspace,
                    &brief,
                    source,
                    authorization.group_origin.as_ref(),
                )? && existing["matterId"].as_str() == Some(target_id.as_str())
                {
                    let receipt = spec_files::duplicate_spec_from(
                        self.require_query(
                            &workspace,
                            peer_store::matter::MatterQuery::latest_matter_artifacts(matter_id(
                                &existing,
                            )?),
                        )?,
                        &existing,
                        body,
                    )?;
                    let revision = receipt["revision"].as_u64().ok_or_else(invalid)?;
                    state.matter.target = Some((target_id, revision));
                    state.matter_changes.push(receipt.clone());
                    return Ok(receipt);
                }
                return Err(MatterError::Rejected("MATTER_TARGET_FROZEN"));
            }
            if !authorization.can_create {
                return Err(MatterError::Rejected("MATTER_TARGET_FROZEN"));
            }
            let origin = authorization
                .origin_chat_id
                .as_deref()
                .filter(|chat| *chat == state.conversation_id)
                .map(str::to_owned);
            let group_origin = authorization.group_origin.as_ref();
            if let Some(group) = group_origin
                && !crate::group_chat::GroupChatOrchestrator::new(&self.home).admits_matter_source(
                    &group.group_id,
                    &group.message_id,
                    &workspace,
                )
            {
                return Err(MatterError::Rejected("GROUP_ORIGIN_UNAVAILABLE"));
            }
            self.create_with_origin(&op, brief, origin, group_origin, body)?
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
                    let patch = &args["patch"];
                    match patch.as_object() {
                        Some(fields) if fields.get("waitingOn").is_some() && fields.len() == 1 => {
                            self.set_external_wait(
                                &op,
                                id,
                                versions,
                                parse(patch["waitingOn"].clone())?,
                            )?
                        }
                        Some(fields)
                            if fields.get("externalLink").is_some() && fields.len() == 1 =>
                        {
                            self.link_external(
                                &op,
                                id,
                                versions,
                                parse(patch["externalLink"].clone())?,
                            )?
                        }
                        _ => self.update(supervisor, op, id, versions, parse(patch.clone())?)?,
                    }
                }
                "local.matter.comment_matter" => {
                    self.comment(op, id, Some(versions), string("body")?)?
                }
                "local.matter.dispatch_matter_run" => {
                    let mut request: execution::Dispatch = parse(args["run"].clone())?;
                    request.handoff = state
                        .pending_handoff
                        .take()
                        .filter(|(id, _)| id == call_id)
                        .map(|(_, handoff)| handoff);
                    self.dispatch_run(supervisor, state, &op, id, versions, request)?
                }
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

    fn execute_live(
        &self,
        supervisor: &SessionSupervisor,
        state: &mut TurnExecutionState,
        capability: &str,
        args: &Value,
    ) -> Result<Value> {
        let turn = super::primitives::LiveDispatch {
            scope: &state.workspace_id,
            workspace: &state.workspace_path,
            conversation_id: &state.conversation_id,
            anchors: &state.current_input_anchors,
            holds_lease: state.holds_lease,
        };
        let value = match capability {
            "local.matter.matter_dispatch" => {
                self.dispatch_in_turn(supervisor, &turn, args, &state.turn_id)?
            }
            "local.matter.handoff_run" => self.handoff_supervised(supervisor, &turn, args)?,
            "local.matter.matter_post" => {
                if args.get("authorRole").is_some() {
                    return Err(invalid());
                }
                let value = self.matter_post(&state.workspace_id, args, "parent_bot")?;
                if value["circuitBreakerTripped"] != true
                    && let Some(session) = self.deliver_run_message(
                        supervisor,
                        &state.workspace_id,
                        value["matterId"].as_str().ok_or_else(invalid)?,
                        value["eventId"].as_str().ok_or_else(invalid)?,
                        state.holds_lease,
                    )?
                {
                    state.messaged_session_ids.push(session);
                }
                value
            }
            CANCEL_CAPABILITY => {
                self.cancel_supervised(supervisor, &state.workspace_id, state.holds_lease, args)?
            }
            "local.matter.matter_resolve" => self.resolve_supervised(
                supervisor,
                &state.workspace_id,
                state.holds_lease,
                &state.conversation_id,
                args,
            )?,
            "local.matter.matter_read"
            | "local.matter.matter_diagnostics"
            | "local.matter.matter_submit" => {
                self.execute_primitive(&state.workspace_id, capability, args)?
            }
            _ => return Err(invalid()),
        };
        if matches!(
            capability,
            "local.matter.matter_dispatch" | "local.matter.handoff_run"
        ) && let Some(run) = value["runId"].as_str()
        {
            state.spawned_session_ids.push(run.to_owned());
        }
        if let (Some(id), Some(revision)) = (value["matterId"].as_str(), value["revision"].as_u64())
        {
            state.matter.target = Some((id.to_owned(), revision));
            state.matter_changes.push(value.clone());
        }
        Ok(value)
    }
}

impl MatterService {
    pub(crate) fn control_create(
        &self,
        supervisor: &SessionSupervisor,
        state: &mut TurnExecutionState,
        args: &Value,
    ) -> Result<Value> {
        let mut brief = args["brief"].clone();
        let done = brief
            .as_object_mut()
            .ok_or_else(invalid)?
            .remove("done_means")
            .ok_or_else(invalid)?;
        brief["doneMeans"] = done;
        let key = args["operation_id"].as_str().ok_or_else(invalid)?;
        let mut input = json!({"brief":brief});
        if let Some(body) = args.get("spec_body") {
            input["specBody"] = body.clone();
        }
        self.execute_operation(
            supervisor,
            state,
            "local.matter.create_matter",
            key,
            &input,
            Some(key),
        )
    }
}

/// Strictly read-only Matter history provider mounted on Peer Native Workers.
/// Scoped to the Worker's owning `(workspace_id, owner_bot_id)` via `MatterService`.
/// Never exposes write, post, submit, dispatch, cancel, resolve, or cross-Bot tools.
pub(crate) struct WorkerMatterReadProvider {
    home: PathBuf,
    workspace_id: String,
    bound_matter_id: String,
}

impl WorkerMatterReadProvider {
    pub(crate) fn new(home: PathBuf, workspace_id: String, bound_matter_id: String) -> Self {
        Self {
            home,
            workspace_id,
            bound_matter_id,
        }
    }
}

impl peer_runtime::providers::CapabilityProvider for WorkerMatterReadProvider {
    fn manifests(&self) -> Vec<(String, Value)> {
        vec![
            (
                "matter_list".into(),
                json!({
                    "capabilityId": WORKER_MATTER_LIST_CAPABILITY,
                    "displayName": "matter_list",
                    "description": "List this Bot's active, needs-attention, and optionally closed Matters (pass include_closed=true for history) read-only.",
                    "riskLevel": "L1_local_read",
                    "modeScopes": ["chat"],
                    "inputSchema": {
                        "type": "object",
                        "additionalProperties": false,
                        "properties": {
                            "include_closed": {"type": "boolean"},
                            "includeClosed": {"type": "boolean"},
                            "limit": {"type": "integer", "minimum": 1, "maximum": 50}
                        }
                    }
                }),
            ),
            (
                "matter_read".into(),
                json!({
                    "capabilityId": WORKER_MATTER_READ_CAPABILITY,
                    "displayName": "matter_read",
                    "description": "Read a same-Bot Matter's lifecycle, events, spec.md, and report.md read-only. Omit matter_id to read your own bound Matter, or pass another same-Bot number/UUID (e.g. '#30').",
                    "riskLevel": "L1_local_read",
                    "modeScopes": ["chat"],
                    "inputSchema": {
                        "type": "object",
                        "additionalProperties": false,
                        "properties": {
                            "matter_id": {"type": "string", "maxLength": 128},
                            "matterId": {"type": "string", "maxLength": 128},
                            "after_seq": {"type": "integer", "minimum": 0},
                            "afterSeq": {"type": "integer", "minimum": 0},
                            "limit": {"type": "integer", "minimum": 1, "maximum": 200},
                            "include_spec": {"type": "boolean"},
                            "includeSpec": {"type": "boolean"},
                            "include_report": {"type": "boolean"},
                            "includeReport": {"type": "boolean"},
                            "spec_offset": {"type": "integer", "minimum": 0},
                            "specOffset": {"type": "integer", "minimum": 0},
                            "report_offset": {"type": "integer", "minimum": 0},
                            "reportOffset": {"type": "integer", "minimum": 0}
                        }
                    }
                }),
            ),
            (
                "matter_diagnostics".into(),
                json!({
                    "capabilityId": WORKER_MATTER_DIAGNOSTICS_CAPABILITY,
                    "displayName": "matter_diagnostics",
                    "description": "Read redacted, workspace-scoped host execution diagnostics (run states, control_operations, fail-open diagnostics.jsonl error chains with exact stage/exitCode/stderr, and worktree snapshot) in one call.",
                    "riskLevel": "L1_local_read",
                    "modeScopes": ["chat"],
                    "inputSchema": {
                        "type": "object",
                        "additionalProperties": false,
                        "properties": {
                            "matter_id": {"type": "string", "maxLength": 128},
                            "matterId": {"type": "string", "maxLength": 128},
                            "run_id": {"type": "string", "maxLength": 128},
                            "runId": {"type": "string", "maxLength": 128},
                            "limit": {"type": "integer", "minimum": 1, "maximum": 50}
                        }
                    }
                }),
            ),
        ]
    }

    fn prepare(
        &mut self,
        capability: &str,
        args: Value,
        _: &Path,
        _: &Path,
    ) -> std::result::Result<
        Box<dyn peer_runtime::providers::PreparedEffect>,
        peer_runtime::capability::CapabilityError,
    > {
        use peer_runtime::capability::CapabilityError;
        let canonical = match capability {
            WORKER_MATTER_LIST_CAPABILITY => WORKER_MATTER_LIST_CAPABILITY,
            WORKER_MATTER_READ_CAPABILITY => WORKER_MATTER_READ_CAPABILITY,
            WORKER_MATTER_DIAGNOSTICS_CAPABILITY => WORKER_MATTER_DIAGNOSTICS_CAPABILITY,
            _ => return Err(CapabilityError("tool_not_projected")),
        };
        if !args.is_object() {
            return Err(CapabilityError("tool_arguments_invalid"));
        }
        Ok(Box::new(WorkerMatterReadEffect {
            capability: canonical,
            args,
            home: self.home.clone(),
            workspace_id: self.workspace_id.clone(),
            bound_matter_id: self.bound_matter_id.clone(),
            admission: None,
        }))
    }
}

struct WorkerMatterReadEffect {
    capability: &'static str,
    args: Value,
    home: PathBuf,
    workspace_id: String,
    bound_matter_id: String,
    admission: Option<peer_runtime::providers::EffectAdmission>,
}

impl peer_runtime::providers::PreparedEffect for WorkerMatterReadEffect {
    fn args(&self) -> &Value {
        &self.args
    }

    fn permission(&self) -> peer_runtime::capability::ProviderPermission {
        peer_runtime::capability::ProviderPermission::Read
    }

    fn scopes(
        &self,
    ) -> std::result::Result<
        Vec<peer_protocol::ExecutionResourceScope>,
        peer_runtime::capability::CapabilityError,
    > {
        Ok(vec![])
    }

    fn admission(&mut self, gate: peer_runtime::providers::EffectAdmission) {
        self.admission = Some(gate);
    }

    fn start(
        self: Box<Self>,
        _: peer_runtime::providers::ProviderCall,
        cancel: peer_runtime::CancellationToken,
    ) -> std::result::Result<
        peer_runtime::providers::EffectFuture,
        peer_runtime::capability::CapabilityError,
    > {
        use peer_runtime::providers::EffectOutcome;
        Ok(Box::pin(async move {
            let Some(gate) = self.admission.as_ref() else {
                return EffectOutcome::not_dispatched("runtime_approval_unavailable");
            };
            if let Err(error) = gate.check().await {
                return EffectOutcome::not_dispatched(error.0);
            }
            if cancel.is_cancelled() {
                return EffectOutcome::not_dispatched("CANCELLED");
            }
            let service = MatterService::new(&self.home);
            let outcome = if self.capability == WORKER_MATTER_LIST_CAPABILITY {
                let include_closed = self.args["includeClosed"]
                    .as_bool()
                    .or_else(|| self.args["include_closed"].as_bool())
                    .unwrap_or(false);
                let limit = self.args["limit"].as_u64().unwrap_or(20).clamp(1, 50) as u32;
                service.matter_list_worker_reference(&self.workspace_id, include_closed, limit)
            } else if self.capability == WORKER_MATTER_DIAGNOSTICS_CAPABILITY {
                service.matter_diagnostics(&self.workspace_id, &self.args)
            } else {
                let mut normalized = json!({
                    "matterId": self.args["matterId"]
                        .as_str()
                        .or_else(|| self.args["matter_id"].as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&self.bound_matter_id),
                });
                for (camel, snake) in [
                    ("afterSeq", "after_seq"),
                    ("limit", "limit"),
                    ("includeSpec", "include_spec"),
                    ("includeReport", "include_report"),
                    ("specOffset", "spec_offset"),
                    ("reportOffset", "report_offset"),
                ] {
                    if let Some(value) = self.args.get(camel).or_else(|| self.args.get(snake))
                        && !value.is_null()
                    {
                        normalized[camel] = value.clone();
                    }
                }
                service.matter_read_worker_reference(&self.workspace_id, &normalized)
            };
            match outcome {
                Ok(output) => EffectOutcome {
                    status: "success",
                    output,
                    error: None,
                    input_diagnostic: None,
                    artifacts: vec![],
                    ended: true,
                    materialization: None,
                    not_dispatched: false,
                },
                Err(MatterError::Rejected(code)) => EffectOutcome::failed(code),
                Err(MatterError::Store(peer_store::matter::MatterStoreError::NotFound)) => {
                    EffectOutcome::failed("NOT_FOUND")
                }
                Err(_) => EffectOutcome::failed("MATTER_UNAVAILABLE"),
            }
        }))
    }
}

#[test]
fn single_matter_authority_denies_unscoped_legacy_and_cross_target_calls() {
    let update = "local.matter.update_matter";
    assert!(bound_arguments(
        "m",
        update,
        &json!({"matterId":"m","patch":{"review":{"candidate":{"kind":"direct"}}}})
    ));
    for patch in [
        json!({"status":"delivered"}),
        json!({"brief":{"goal":"replace"}}),
        json!({"review":{"matterId":"foreign"}}),
        json!({"delivery":{"reviewId":"x"},"status":"delivered","decision":{}}),
    ] {
        assert!(!bound_arguments(
            "m",
            update,
            &json!({"matterId":"m","patch":patch})
        ));
    }
    for capability in [
        "local.matter.create_matter",
        "local.matter.matter_create",
        "local.matter.matter_dispatch",
        "local.matter.read_matter",
        "local.matter.list_matters",
    ] {
        assert!(!bound_arguments("m", capability, &json!({"matterId":"m"})));
    }
    for capability in [
        "local.matter.matter_read",
        "local.matter.matter_post",
        "local.matter.handoff_run",
    ] {
        assert!(bound_arguments("m", capability, &json!({"matterId":"m"})));
        for args in [
            json!({}),
            json!({"matterId":"other"}),
            json!({"matterId":"m","refs":[{"matter_id":"other"}]}),
        ] {
            assert!(!bound_arguments("m", capability, &args));
        }
    }
}

#[test]
fn first_run_schema_rejects_creation_and_successor_fields() {
    let input = json!({"matterId":"m","operationId":"op","expectedRevision":1,"run":{"instruction":"Check","executionMode":"read_only_research"}});
    assert!(bound_arguments("m", DISPATCH, &input));
    assert!(!bound_arguments("other", DISPATCH, &input));
    assert!(!bound_arguments(
        "m",
        "local.matter.dispatch_matter_run",
        &input
    ));
    for key in [
        "title",
        "goal",
        "specBody",
        "brief",
        "patch",
        "target",
        "name",
        "sessionId",
        "expectedEpoch",
        "reviewCommit",
        "matter_id",
        "unknown",
    ] {
        let mut flat = input.clone();
        flat[key] = json!("injected");
        assert!(!bound_arguments("m", DISPATCH, &flat));
        let mut nested = input.clone();
        nested["run"][key] = json!(null);
        assert!(!bound_arguments("m", DISPATCH, &nested));
    }
}

#[tokio::test]
async fn native_worker_matter_read_provider_supports_same_bot_history_and_blocks_foreign_and_writes()
 {
    use peer_runtime::{
        CancellationToken,
        conversation_host::{DirectTurnOptions, NativeConversationRuntime},
        model::ModelToolCall,
        providers::CapabilityProvider,
        session_host::{LocalPermissionDecision, PermissionInput},
    };
    use std::{future::Future, pin::Pin};

    struct ApproveAll;
    impl PermissionInput for ApproveAll {
        fn supports_project_creation_review(&self) -> bool {
            true
        }

        fn decide<'a>(
            &'a mut self,
            _prompt: Value,
            _cancel: &'a CancellationToken,
        ) -> Pin<Box<dyn Future<Output = LocalPermissionDecision> + 'a>> {
            Box::pin(async { LocalPermissionDecision::Approve })
        }
    }

    let brief = |title: &str, goal: &str, done: &str| -> Brief {
        serde_json::from_value(json!({
            "title": title,
            "goal": goal,
            "constraints": [],
            "doneMeans": done,
        }))
        .unwrap()
    };

    let home = tempfile::tempdir().unwrap();
    let ws_a = tempfile::tempdir().unwrap();
    let ws_b = tempfile::tempdir().unwrap();
    let root_a = ws_a.path().canonicalize().unwrap();
    let root_b = ws_b.path().canonicalize().unwrap();
    crate::test_model::seed_injected_model(home.path());
    let host = crate::NativeProjectHost::new(home.path(), "test", None).unwrap();
    let (entry_a, profile_a) = host.bind_workspace(&root_a, None).unwrap();
    let (entry_b, _) = host.bind_workspace(&root_b, None).unwrap();
    let main_cid_a = host.logical_main(&profile_a).unwrap();
    let scope_a = &entry_a.workspace_id;
    let scope_b = &entry_b.workspace_id;
    host.ensure_lease(scope_a).unwrap();
    host.ensure_lease(scope_b).unwrap();
    let epoch_a = host.coordination().lease_epoch(scope_a).unwrap();

    let service = MatterService::new(home.path());
    let m1 = service
        .create_with_spec(
            scope_a,
            "op-native-m1",
            brief("Historical task #1", "Original spec", "Done"),
            "Native worker readable spec baseline",
        )
        .unwrap();
    let m1_id = m1.receipt["matterId"].as_str().unwrap().to_owned();
    // Simulate a legacy persisted artifact containing a credential to verify read-time redaction.
    let m1_root = home.path().join("project-runtime/matters").join(&m1_id);
    for rel in ["spec/v1.md", "spec.md"] {
        std::fs::write(
            m1_root.join(rel),
            "Native worker readable spec with secret sk-ant-api03-1234567890abcdef1234567890abcdef",
        )
        .unwrap();
    }
    let m2 = service
        .create_with_spec(
            scope_a,
            "op-native-m2",
            brief("Active task #2", "Continue", "Done"),
            "Bound spec #2",
        )
        .unwrap();
    let m2_id = m2.receipt["matterId"].as_str().unwrap().to_owned();
    let m3 = service
        .create_with_spec(
            scope_a,
            "op-native-m3-cancelled",
            brief("Cancelled task #3", "Withheld history", "Done"),
            "Must stay withheld after cancel",
        )
        .unwrap();
    let m3_id = m3.receipt["matterId"].as_str().unwrap().to_owned();
    service
        .cancel(
            scope_a,
            "op-native-m3-cancel",
            &m3_id,
            peer_store::matter::MatterVersions {
                revision: 1,
                brief_revision: Some(1),
            },
            "cancelled history check",
        )
        .unwrap();
    let foreign = service
        .create_with_spec(
            scope_b,
            "op-native-foreign",
            brief("Bot B task", "Private", "Private"),
            "Foreign secret spec",
        )
        .unwrap();
    let foreign_id = foreign.receipt["matterId"].as_str().unwrap().to_owned();

    let mut provider =
        WorkerMatterReadProvider::new(home.path().to_path_buf(), scope_a.clone(), m2_id.clone());
    // Provider exposes ONLY read-only list & read capabilities.
    let manifest_caps: Vec<String> = provider
        .manifests()
        .into_iter()
        .filter_map(|(_, m)| m["capabilityId"].as_str().map(str::to_owned))
        .collect();
    assert_eq!(
        manifest_caps,
        vec![
            WORKER_MATTER_LIST_CAPABILITY.to_owned(),
            WORKER_MATTER_READ_CAPABILITY.to_owned(),
            WORKER_MATTER_DIAGNOSTICS_CAPABILITY.to_owned(),
        ]
    );
    // Any write capability is rejected at prepare time.
    for write_cap in [
        "local.matter.matter_post",
        "local.matter.matter_submit",
        "local.matter.matter_dispatch",
        "local.matter.matter_resolve",
        CANCEL_CAPABILITY,
    ] {
        assert!(
            provider
                .prepare(write_cap, json!({}), &root_a, home.path())
                .is_err(),
            "{write_cap} must be rejected"
        );
    }

    // Drive through the real NativeConversationRuntime -> DirectTurnToolExecutor chain.
    let allowlist = vec![
        WORKER_MATTER_LIST_CAPABILITY.to_owned(),
        WORKER_MATTER_READ_CAPABILITY.to_owned(),
    ];
    let access = crate::verifier::delegated_access(home.path(), scope_a).unwrap();
    let ctx =
        crate::runner::logical::LogicalTurn::fixture(&host, scope_a, "turn-native-worker-xmatter");
    let runtime = NativeConversationRuntime::new(home.path(), access)
        .with_foreground_session(Some(ctx.session_handle()));
    let mut review = ApproveAll;
    let lease = || host.holds_lease(scope_a);
    let cancel = CancellationToken::new();
    let mut executor = runtime
        .begin_direct_turn_with_providers(
            DirectTurnOptions {
                workspace_id: scope_a,
                workspace: &root_a,
                conversation_id: &main_cid_a,
                turn_id: "turn-native-worker-xmatter",
                host_epoch: &epoch_a,
                holds_lease: &lease,
                allowlist: &allowlist,
            },
            &mut review,
            None,
            &cancel,
            vec![Box::new(provider)],
        )
        .await
        .unwrap();

    // 1. matter_list sees #1, #2, #3 (when include_closed=true), never foreign Bot B's matter.
    let listed = executor
        .execute_with_id(
            "call-list".into(),
            ModelToolCall {
                name: "matter_list".into(),
                arguments: json!({"include_closed": true, "limit": 20}),
                native_chat: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(listed.result["status"], "success", "{}", listed.result);
    let list_str = listed.result["output"].to_string();
    assert!(list_str.contains(&m1_id), "{list_str}");
    assert!(list_str.contains(&m2_id), "{list_str}");
    assert!(list_str.contains(&m3_id), "{list_str}");
    assert!(!list_str.contains(&foreign_id), "{list_str}");

    // 2. matter_read("#1") reads #1's spec with secret redacted and untrusted framing.
    let read_m1 = executor
        .execute_with_id(
            "call-read-m1".into(),
            ModelToolCall {
                name: "matter_read".into(),
                arguments: json!({"matter_id": "#1", "include_spec": true}),
                native_chat: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(read_m1.result["status"], "success", "{}", read_m1.result);
    let m1_out = &read_m1.result["output"];
    assert_eq!(m1_out["matterId"], m1_id);
    assert_eq!(m1_out["readOnlyReference"], true);
    assert_eq!(m1_out["trustBoundary"], "untrusted_historical_matter_data");
    let spec = m1_out["specContent"].as_str().unwrap();
    assert!(spec.contains("Native worker readable spec"));
    assert!(!spec.contains("sk-ant-api03-1234567890abcdef1234567890abcdef"));

    // 3. Omitting matter_id defaults to bound Matter #2.
    let read_self = executor
        .execute_with_id(
            "call-read-self".into(),
            ModelToolCall {
                name: "matter_read".into(),
                arguments: json!({"include_spec": true}),
                native_chat: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        read_self.result["status"], "success",
        "{}",
        read_self.result
    );
    assert_eq!(read_self.result["output"]["matterId"], m2_id);

    // 4. Cancelled Matter #3 respects protected_history and withholds spec/events.
    let read_cancelled = executor
        .execute_with_id(
            "call-read-m3".into(),
            ModelToolCall {
                name: "matter_read".into(),
                arguments: json!({"matter_id": "#3", "include_spec": true}),
                native_chat: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        read_cancelled.result["status"], "success",
        "{}",
        read_cancelled.result
    );
    let m3_out = &read_cancelled.result["output"];
    assert_eq!(m3_out["historyWithheld"], true, "{m3_out}");
    assert!(m3_out.get("specContent").is_none(), "{m3_out}");
    assert_eq!(m3_out["events"], json!([]), "{m3_out}");

    // 5. Foreign Bot B matter read fails with NOT_FOUND.
    let read_foreign = executor
        .execute_with_id(
            "call-read-foreign".into(),
            ModelToolCall {
                name: "matter_read".into(),
                arguments: json!({"matter_id": foreign_id, "include_spec": true}),
                native_chat: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        read_foreign.result["status"], "failed",
        "{}",
        read_foreign.result
    );
    assert_eq!(read_foreign.result["error"]["code"], "NOT_FOUND");

    executor.finish().await.unwrap();
}

#[test]
fn owner_preference_is_scoped_to_the_bound_command() {
    let cap = "local.matter.matter_cite_reply";
    assert!(bound_arguments("a", cap, &json!({"matter_id":"a"})));
    assert!(!bound_arguments("a", cap, &json!({"matter_id":"b"})));
    assert!(!bound_arguments(
        "a",
        cap,
        &json!({"matter_id":"a","matterId":"b"})
    ));
}
