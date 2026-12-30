//! Wire-name keyed contract shared by Native, HTTP MCP and offline discovery.
use serde_json::{Value, json};
/// The worker message limit is measured in Unicode scalar values, as in JSON Schema.
pub const WORKER_SEND_MAX_CHARS: usize = 8_000;

pub fn valid_worker_send_text(body: &str) -> bool {
    !body.trim().is_empty() && body.chars().nth(WORKER_SEND_MAX_CHARS).is_none()
}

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

pub const CREATE_DESCRIPTION: &str = "Create a Matter and register spec.md from spec_body or brief. Returns specRef and revision. Optionally revise with matter_spec_write, then pass the latest specRef as spec_ref to worker_start.";
pub const START_DESCRIPTION: &str = "Start a supervised Worker with the latest revision and spec_ref (specRef returned by matter_create or matter_spec_write). Supply a concise worker_title (10-28 chars) stating what this worker run will actually do.";
pub const WORKER_TITLE_DESCRIPTION: &str = "Concise 10-28 char action title describing what THIS specific worker run will do (e.g. '排查登录态失效与竞态', '补充 Windows 打包单测'). Plain text, no UUIDs or status suffixes. Do not repeat a generic label like '执行现场'.";

pub fn worker_title_schema() -> Value {
    json!({
        "type": "string",
        "minLength": 2,
        "maxLength": 120,
        "description": WORKER_TITLE_DESCRIPTION
    })
}
pub const HANDOFF_ACTIONS: &[&str] = &[
    "recheck",
    "merge_to_base_branch",
    "publish_branch_for_pr",
    "mark_already_landed",
];
pub const HOST_RESOURCES: &[&str] = &[
    "gpu_exclusive",
    "heavy_build_slots",
    "audio_realtime",
    "local_port",
];
pub fn tool_schema(name: &str) -> Value {
    let fields = match name {
        "matter_create" => "!brief spec_body !operation_id",
        "matter_spec_write" => "!matter_id !spec_body expected_revision operation_id",
        "worktree_handoff_resolve" => "!matter_id !action cleanup_worktree remote operation_id",
        "host_lease_request" => "!resource port ttl_ms wait operation_id",
        "host_lease_release" => "!lease_id !fencing_token operation_id",
        "host_lease_status" => "resource port",
        "bus_broadcast" => {
            "!topic !severity !requested_action !target_filter !title !summary !expects_reply ttl_ms lease_ref reply_deadline_ms structured_payload idempotency_key"
        }
        "bus_list_bots" => "status cursor limit",
        "mail_send" => "!to_bot_id !kind !subject !body idempotency_key matter_id reply_to",
        "mail_inbox" => "cursor limit",
        "mail_reply" => "!delivery_id !disposition !summary eta_ms !operation_id",
        "project_search" => "!query scope cursor limit",
        "matter_cite_reply" => "!matter_id !gate_id !input_id !expected_version !revision",
        "matter_ask" => "!matter_id !revision !context_md !questions !operation_id",
        "worker_list" => "matter_id cursor limit",
        "worker_show" => "!run_id",
        "worker_read" => "!run_id after_seq limit",
        "group_list" => "cursor limit",
        "group_read" => "!group_id before_cursor after_seq limit",
        "group_create" => "!operation_id !title !member_bot_ids text reply_to_bot_id",
        "group_send" => "!operation_id !group_id !expected_revision !text reply_to_bot_id",
        "bot_roster_list" => "",
        "bot_roster_upsert" => {
            "!id !name !runtime_instance_id !model_id reasoning_effort !description !expected_revision !operation_id"
        }
        "bot_roster_remove" => "!id !expected_revision !operation_id",
        "worker_start" => {
            "!matter_id !revision !spec_ref worker_title profile runtime_spec access_mode workspace_binding delivery_contract !operation_id"
        }
        "worker_send" => "!run_id !text intent expected_epoch !operation_id",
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
            "member_bot_ids" => {
                json!({"type":"array","minItems":1,"maxItems":6,"items":{"type":"string","minLength":1}})
            }
            "operation_id" if name.starts_with("group_") => {
                json!({"type":"string","pattern":"^[A-Za-z0-9][A-Za-z0-9_.-]{0,127}$"})
            }
            "limit" if name.starts_with("group_") => {
                json!({"type":"integer","minimum":1,"maximum":if name=="group_list"{20}else{30}})
            }
            "title" if name == "group_create" => {
                json!({"type":"string","minLength":1,"maxLength":80})
            }
            "text" if name.starts_with("group_") => {
                json!({"type":"string","minLength":1,"maxLength":4096})
            }
            "text" if name == "worker_send" => {
                json!({"type":"string","minLength":1,"maxLength":WORKER_SEND_MAX_CHARS})
            }
            "intent" if name == "worker_send" => {
                json!({"type":"string","enum":["followup","steer","amend","supplement"]})
            }
            "expected_epoch" => {
                json!({"type":"integer","minimum":0,"maximum":super::MAX_SAFE})
            }
            "expected_revision" if name.starts_with("bot_roster_") => {
                json!({"type":"integer","minimum":0,"maximum":super::MAX_SAFE})
            }
            "id" | "profile" => json!({"type":"string","pattern":"^[a-z][a-z0-9_]{0,47}$"}),
            "worker_title" => worker_title_schema(),
            "access_mode" => json!({"type":"string","enum":["read_only","workspace_write"]}),
            "workspace_binding" => {
                json!({"type":"string","enum":["in_place","git_worktree","auto"]})
            }
            "delivery_contract" => {
                json!({"type":"string","enum":["research_report","conditional_fix","code_patch"]})
            }
            "action" => json!({"type":"string","enum":HANDOFF_ACTIONS}),
            "remote" => json!({"type":"string","enum":["origin"]}),
            "resource" => json!({"type":"string","enum":HOST_RESOURCES}),
            "port" => json!({"type":"integer","minimum":1,"maximum":65535}),
            "wait" | "cleanup_worktree" => json!({"type":"boolean","default":false}),
            "expects_reply" => json!({"type":"boolean"}),
            "ttl_ms" if name == "bus_broadcast" => {
                json!({"type":"integer","minimum":10000,"maximum":3600000})
            }
            "ttl_ms" => json!({"type":"integer","minimum":1,"maximum":1800000,"default":600000}),
            "topic" => {
                json!({"type":"string","enum":["host.gpu.exclusive","host.compute.heavy_build","host.audio.exclusive","host.port.conflict","host.env.changed","repo.shared.updated","release.train.status"]})
            }
            "severity" => json!({"type":"string","enum":["advisory","coordination","urgent"]}),
            "requested_action" => {
                json!({"type":"string","enum":["inform_only","report_eta","pause_heavy_workers","drain_and_ack","resume_queued"]})
            }
            "target_filter" => broadcast_filter(),
            "structured_payload" => json!({"type":"object"}),
            "spec_body" => json!({"type":"string","minLength":1,"maxLength":32768}),
            "scope" => {
                json!({"type":"string","enum":["all","conversations","files"],"default":"all"})
            }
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
            "revision" | "expected_version" | "expected_revision" | "fencing_token"
            | "reply_deadline_ms" => {
                json!({"type":"integer","minimum":1,"maximum":super::MAX_SAFE})
            }
            "once" => {
                json!({"type":"boolean","default":true,"description":"One-shot only. Omit or set true."})
            }
            "runtime_spec" => crate::runtime_harness::control_runtime_schema(),
            "filter_json" => {
                json!({"type":"object","description":"Required except for timer_once. Use the fields for the selected kind."})
            }
            "questions" => questions_schema(),
            _ => json!({"type":"string","minLength":1}),
        }
    }
    let mut schema = json!({"type":"object","properties":properties,"required":required,"additionalProperties":false});
    match name {
        "matter_create" => schema["description"] = json!(CREATE_DESCRIPTION),
        "worker_start" => schema["description"] = json!(START_DESCRIPTION),
        "host_lease_request" | "host_lease_status" => {
            schema["if"] = json!({"required":["resource"],"properties":{"resource":{"type":"string","enum":["local_port"]}}});
            schema["then"] = json!({"required":["port"]});
            schema["else"] = json!({"properties":{"port":false}});
        }
        "worktree_handoff_resolve" => {
            schema["if"] = json!({"required":["cleanup_worktree"]});
            schema["then"] = json!({"properties":{"action":{"type":"string","enum":["mark_already_landed"]},"remote":false}});
            schema["else"] = json!({"if":{"required":["remote"]},"then":{"properties":{"action":{"type":"string","enum":["publish_branch_for_pr"]}}}});
        }
        _ => (),
    }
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

fn broadcast_filter() -> Value {
    let ids = json!({"type":"array","items":{"type":"string"}});
    json!({"type":"object","additionalProperties":false,"properties":{
        "activity_states":{"type":"array","items":{"type":"string","enum":["idle","running_heavy_worker","running_any_worker"]}},
        "resource_tags_any":ids,"team_ids":ids,"include_bot_ids":{"type":"array","items":{"type":"string"},"maxItems":32},
        "exclude_bot_ids":ids,"include_global_bot":{"type":"boolean"}
    }})
}
