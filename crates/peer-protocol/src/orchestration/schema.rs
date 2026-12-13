//! Wire-name keyed contract shared by Native, HTTP MCP and offline discovery.
use serde_json::{Value, json};
pub const WAIT_KINDS: &[&str] = &[
    "pr",
    "workflow_run",
    "webhook",
    "process_exit",
    "timer_once",
];
pub const WAIT_STATUSES: &[&str] = &["armed", "fired", "expired", "cancelled", "failed"];
pub const PR_EVENTS: &[&str] = &[
    "ci_completed",
    "conflict",
    "merged",
    "closed",
    "review",
    "comment",
];
pub const REF_KINDS: &[&str] = &["pr", "issue", "url"];
pub const SEND_KINDS: &[&str] = &["question", "handoff"];
pub const BOT_STATUSES: &[&str] = &["idle", "busy"];
pub const DISPOSITIONS: &[&str] = &[
    "accepted_immediate",
    "yielding_with_eta",
    "busy_cannot_yield",
    "answered",
    "declined_policy",
];
pub const SAFE: &str = "safe";
pub const STRICT: &str = "strict_no_ignored";
pub const CLEANUP_POLICIES: &[&str] = &[SAFE, STRICT];

pub fn tool_schema(name: &str) -> Value {
    let fields = match name {
        "matter_create" => "!brief !operation_id",
        "bus_list_bots" => "status cursor limit",
        "mail_send" => "!to_bot_id !kind !subject !body idempotency_key matter_id reply_to",
        "mail_inbox" => "cursor limit",
        "mail_reply" => "!delivery_id !disposition !summary eta_ms !operation_id",
        "project_search" => "!query cursor limit",
        "matter_ask" => "!matter_id !revision !context_md !questions !operation_id",
        "worker_list" => "matter_id cursor limit",
        "worker_show" => "!run_id",
        "worker_read" => "!run_id after_seq limit",
        "worker_start" => "!matter_id !revision !spec_ref runtime_spec !operation_id",
        "worker_stop" | "worker_abandon" => "!run_id !expected_version !reason !operation_id",
        "worktree_list" | "worktree_ps" => "cursor limit",
        "worktree_show" | "worktree_ports" => "!worktree_id",
        "worktree_ref_add" => "!worktree_id !expected_version !kind !url !operation_id",
        "worktree_ref_rm" => "!worktree_id !expected_version !normalized_key !operation_id",
        "worktree_cleanup_preview" => "!worktree_id policy",
        "worktree_cleanup_run" => "!worktree_id !preview_id !expected_version !operation_id",
        "wait_list" => "matter_id status cursor limit",
        "wait_show" => "!wait_id",
        "wait_cancel" => "!wait_id !expected_version !operation_id",
        "wait_create" => {
            "!kind filter_json matter_id conversation_id once deadline_at revision !operation_id"
        }
        _ => return Value::Null,
    };
    let mut required = vec![];
    let mut properties = json!({});
    for field in fields.split_whitespace() {
        let k = field.trim_start_matches('!');
        if field.starts_with('!') {
            required.push(k);
        }
        properties[k] = match k {
            "brief" => {
                json!({"type":"object","required":["title","goal","done_means"],"additionalProperties":false,"properties":{"title":{"type":"string"},"goal":{"type":"string"},"constraints":{"type":"array","items":{"type":"string"}},"done_means":{"type":"string"}}})
            }
            "kind" => {
                json!({"type":"string","enum":match name{"wait_create"=>WAIT_KINDS,"mail_send"=>SEND_KINDS,_=>REF_KINDS}})
            }
            "status" => {
                json!({"type":"string","enum":if name=="bus_list_bots"{BOT_STATUSES}else{WAIT_STATUSES}})
            }
            "policy" => {
                json!({"type":"string","enum":CLEANUP_POLICIES,"default":SAFE,"description":"safe permits ignored build output on settled worktrees. strict_no_ignored blocks all ignored files."})
            }
            "worktree_id" => {
                json!({"type":"string","minLength":1,"description":"Managed worktree ID from worktree_list or worktree_ps."})
            }
            "disposition" => json!({"type":"string","enum":DISPOSITIONS}),
            "operation_id" | "idempotency_key" => {
                json!({"type":"string","pattern":"^[a-zA-Z0-9_.-]{1,128}$"})
            }
            "limit" => json!({"type":"integer","minimum":1,"maximum":100}),
            "after_seq" | "eta_ms" => {
                json!({"type":"integer","minimum":0,"maximum":super::MAX_SAFE})
            }
            "revision" | "expected_version" => {
                json!({"type":"integer","minimum":1,"maximum":super::MAX_SAFE})
            }
            "once" => {
                json!({"type":"boolean","default":true,"description":"One-shot only. Omit or set true."})
            }
            "runtime_spec" => crate::runtime_harness::worker_runtime_spec_schema(),
            "filter_json" => {
                json!({"type":"object","description":"Required except for timer_once. Use the fields for the selected kind."})
            }
            "questions" => questions_schema(),
            _ => json!({"type":"string","minLength":1}),
        }
    }
    let mut schema = json!({"type":"object","properties":properties,"required":required,"additionalProperties":false});
    if name == "wait_create" {
        schema["description"] = json!(
            "timer_once requires deadline_at and an empty or absent filter_json. Other kinds require filter_json. Supply matter_id and revision together."
        );
        schema["dependentRequired"] = json!({"matter_id":["revision"],"revision":["matter_id"]});
        // Cross-engine tools forbid oneOf, anyOf, allOf and const.
        let mut branch = &mut schema;
        for kind in WAIT_KINDS {
            branch["if"] = json!({"properties":{"kind":{"type":"string","enum":[kind]}}});
            branch["then"] = wait_variant(kind);
            branch = &mut branch["else"];
        }
        *branch = json!(false);
    } else if name == "mail_reply" {
        schema["description"] = json!("yielding_with_eta requires eta_ms.");
        schema["if"] =
            json!({"properties":{"disposition":{"type":"string","enum":["yielding_with_eta"]}}});
        schema["then"] = json!({"required":["eta_ms"]});
    }
    schema
}

pub fn wait_variant(kind: &str) -> Value {
    let filter = match kind {
        "pr" => {
            json!({
                "if":{"required":["repo"]},
                "then":{"required":["repo","pr","events"]},
                "else":{"required":["repositoryId","number","prId","headSha","events"]},
                "properties":{"events":{"type":["array","string"],"items":{"type":"string","enum":PR_EVENTS},
                    "minItems":1,"maxItems":PR_EVENTS.len(),"description":"Event list or comma-separated event names."}}
            })
        }
        "workflow_run" => json!({
            "if":{"required":["repo"]},
            "then":{"required":["repo","runId","attempt"]},
            "else":{"required":["repositoryId","runId","runAttempt","headSha","workflowId"]}
        }),
        "webhook" => json!({"required":["sourceId","eventType","subjectId"]}),
        "process_exit" => json!({"required":["runId","attemptId","processRef"]}),
        _ => json!({"maxProperties":0}),
    };
    json!({"properties":{"filter_json":filter},"required":[if kind=="timer_once"{"deadline_at"}else{"filter_json"}]})
}

fn questions_schema() -> Value {
    json!({"type":"array","minItems":1,"maxItems":8,"items":{
        "type":"object","additionalProperties":false,"required":["question_id","prompt","options"],
        "properties":{"question_id":{"type":"string","minLength":1},"prompt":{"type":"string","minLength":1,"maxLength":140},
        "allow_free_text":{"type":"boolean","default":true},
        "options":{"type":"array","minItems":2,"maxItems":4,"description":"Recommend exactly one option.",
        "items":{"type":"object","additionalProperties":false,"required":["id","label"],"properties":{
            "id":{"type":"string","minLength":1},"label":{"type":"string","minLength":1},"recommended":{"type":"boolean"}
        }}}}
    }})
}
