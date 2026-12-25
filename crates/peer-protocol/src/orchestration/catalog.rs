use super::{ERROR_CODES, MAX_INPUT_BYTES, MAX_SAFE, schema::*};
use serde::Serialize;
use serde_json::{Value, json};
use std::sync::LazyLock;

#[derive(Clone, Copy, Serialize, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum Availability {
    Available,
    Unmounted,
    Legacy,
}
#[derive(Clone, Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Argument {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub required: bool,
    pub default: Value,
    pub range: Option<[u64; 2]>,
    #[serde(rename = "enum")]
    pub choices: Vec<&'static str>,
    pub conflicts: Vec<&'static str>,
    pub repeatable: bool,
    pub stdin: &'static str,
}
#[derive(Clone, Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Descriptor {
    pub path: Vec<&'static str>,
    pub aliases: Vec<Vec<&'static str>>,
    pub positionals: Vec<Argument>,
    pub flags: Vec<Argument>,
    pub input_schema: Value,
    #[serde(skip_serializing_if = "Value::is_null")]
    pub mcp_input_schema: Value,
    pub result_schema: Value,
    pub error_codes: &'static [&'static str],
    pub selector_kinds: Vec<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rpc: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mcp: Option<&'static str>,
    pub mutating: bool,
    pub requires_daemon: bool,
    pub roles: Vec<&'static str>,
    pub availability: Availability,
    pub exit_profile: &'static str,
}
fn argument(word: &str, flag: bool) -> Argument {
    let name = word.trim_start_matches('!');
    let range = match name {
        "limit" => Some([1, 100]),
        "after-seq" | "follow-up-epoch" | "expected-epoch" => Some([0, MAX_SAFE]),
        "max-turns" => Some([1, 1000]),
        "pr"
        | "attempt"
        | "expected-version"
        | "expected-matter-version"
        | "revision"
        | "brief-revision"
        | "expected-revision"
        | "interval-seconds"
        | "wait-ms"
        | "ttl-seconds" => Some([1, MAX_SAFE]),
        _ => None,
    };
    let switch = matches!(
        name,
        "json"
            | "once"
            | "quiet"
            | "force"
            | "enable"
            | "standalone"
            | "yes"
            | "cancel"
            | "coordination"
            | "fast"
            | "check"
            | "confirmed"
            | "include-revoked"
            | "cancel-pending"
            | "pinned"
    );
    let choices = match name {
        "scope" => vec!["workspace", "all", "conversations", "files"],
        "input" => vec!["-"],
        "kind" => WAIT_KINDS.to_vec(),
        "status" => WAIT_STATUSES.to_vec(),
        "policy" => CLEANUP_POLICIES.to_vec(),
        "shell" => vec!["bash", "zsh", "fish"],
        "target-kind" => vec!["bot", "group"],
        "misfire" => vec!["skip", "coalesce"],
        "output-mode" => vec!["chat", "page"],
        "intent" => vec!["followup", "steer", "amend", "supplement"],
        _ => vec![],
    };
    let conflicts = match name {
        "gate" | "expected-matter-version" => vec!["--decision-id", "--revision", "--input-id"],
        "text" => vec!["--text-file", "--option-id"],
        "text-file" => vec!["--text", "--option-id"],
        "option-id" => vec!["--text", "--text-file"],
        "plan" => vec!["--session"],
        "session" => vec!["--plan"],
        "content" => vec!["--content-file"],
        "prompt" => vec!["--prompt-file"],
        "rule" => vec!["--rule-file"],
        _ => vec![],
    };
    Argument {
        name: if flag {
            format!("--{name}")
        } else {
            name.into()
        },
        kind: if range.is_some() {
            "integer"
        } else if switch {
            "boolean"
        } else {
            "string"
        },
        required: word.starts_with('!'),
        default: match name {
            "limit" => json!(50),
            "scope" => json!("workspace"),
            "policy" => json!(SAFE),
            "once" => json!(true),
            "after-seq" => json!(0),
            "idempotency-key" => json!("uuid-v4"),
            _ if switch => json!(false),
            _ => Value::Null,
        },
        range,
        choices,
        conflicts,
        repeatable: matches!(
            name,
            "member" | "add-member" | "remove-member" | "mention" | "image"
        ),
        stdin: match name {
            "input" => "single-json",
            "text-file" | "content-file" | "prompt-file" | "rule-file" => "dash",
            _ => "none",
        },
    }
}
fn descriptor(path: &'static str, pos: &str, flags: &str, write: bool, daemon: bool) -> Descriptor {
    let path: Vec<_> = path.split_whitespace().collect();
    let mut flags: Vec<_> = flags
        .split_whitespace()
        .map(|s| argument(s, true))
        .collect();
    for f in &mut flags {
        if path == ["bus", "list-bots"] && f.name == "--status" {
            f.choices = BOT_STATUSES.to_vec();
        }
        if path.first() == Some(&"page") && f.name == "--kind" {
            f.choices = vec!["all", "matter", "doc", "canvas"];
        }
        if path == ["group", "cancel"] && f.name == "--scope" {
            f.choices = vec!["turn", "speaker"];
            f.default = json!("turn");
        }
        if path.first() == Some(&"vault") && path[1] != "rules" && f.name == "--expected-revision" {
            f.kind = "string";
            f.range = None;
            f.required = path != ["vault", "templates", "set"];
        }
        if path == ["page", "pin"] && f.name == "--pinned" {
            f.kind = "string";
            f.choices = vec!["true", "false"];
        }
    }
    let mut aliases = vec![];
    if path.starts_with(&["bots", "matter"]) {
        aliases.push(vec!["bot", "matter", path[2]]);
    }
    if path.starts_with(&["skills"]) {
        aliases.push(vec!["skill", path[1]]);
    }
    if path == ["version"] {
        aliases.extend([vec!["--version"], vec!["-v"]]);
    }
    if path == ["help"] {
        aliases.extend([vec!["--help"], vec!["-h"]]);
    }
    Descriptor {
        path,
        aliases,
        positionals: pos.split_whitespace().map(|s| argument(s, false)).collect(),
        flags,
        mcp_input_schema: Value::Null,
        input_schema: json!({"type":"object"}),
        result_schema: json!({}),
        error_codes: &[],
        selector_kinds: vec![],
        rpc: None,
        mcp: None,
        mutating: write,
        requires_daemon: daemon,
        roles: vec!["user"],
        availability: Availability::Legacy,
        exit_profile: "legacy",
    }
}
fn schema(fields: &str) -> Value {
    let mut props = json!({});
    let mut required = vec![];
    for word in fields.split_whitespace() {
        let key = word.trim_start_matches('!');
        if word.starts_with('!') {
            required.push(key);
        }
        props[key] = match key {
            "accessMode" => json!({"type":"string","enum":["read_only","workspace_write"]}),
            "workspaceBinding" => {
                json!({"type":"string","enum":["in_place","git_worktree","auto"]})
            }
            "deliveryContract" => {
                json!({"type":"string","enum":["research_report","conditional_fix","code_patch"]})
            }
            "targetRuntime" | "runtimeSpec" => crate::runtime_harness::worker_runtime_spec_schema(),
            "brief" => {
                json!({"type":"object","additionalProperties":false,"required":["title","goal","doneMeans"],
                "properties":{"title":{"type":"string","minLength":1,"maxLength":240},"goal":{"type":"string","minLength":1,"maxLength":4096},
                    "constraints":{"type":"array","maxItems":16,"items":{"type":"string","maxLength":1000}},
                    "doneMeans":{"anyOf":[{"type":"string","maxLength":1000},{"type":"array","minItems":1,"maxItems":crate::project_matter::MAX_MATTER_CRITERIA,"items":{"type":"object","required":["id","text"],"properties":{"id":{"type":"string"},"text":{"type":"string","maxLength":1000}}}}]}}})
            }
            "patch" => json!({"type":"object","additionalProperties":false,"properties":{
                "brief":schema("brief")["properties"]["brief"],"waiting":{},"status":{"type":"string"},"decision":{"type":"object"},
                "userReceiptRef":{"type":"string"},"delivery":{"type":"object"},"review":{"type":"object"},"linkPr":{"type":"object"}}}),
            "events" => json!({"type":"array","items":{"type":"string","enum":PR_EVENTS}}),
            "number" | "runAttempt" => json!({"type":"integer","minimum":1}),
            "questions" | "answers" | "constraints" | "artifactRefs" => json!({"type":"array"}),
            "etaMs" | "replyDeadlineMs" => json!({"type":"integer"}),
            "kind" if fields.contains("url") => {
                json!({"type":"string","enum":REF_KINDS})
            }
            "kind" => {
                json!({"type":"string","enum":SEND_KINDS.iter().copied().chain(["status"]).collect::<Vec<_>>()})
            }
            "disposition" => {
                json!({"type":"string","enum":DISPOSITIONS})
            }
            _ => json!({"type":"string","minLength":1}),
        };
    }
    json!({"type":"object","additionalProperties":false,"required":required,"properties":props,"maxBytes":MAX_INPUT_BYTES})
}
fn control(
    path: &'static str,
    rpc: &'static str,
    mcp: &'static str,
    target: &str,
    flags: &str,
    fields: &str,
) -> Descriptor {
    let write = flags.contains("write");
    let mut options = flags
        .replace("write", "idempotency-key")
        .replace("page", "cursor limit")
        .replace("cas", "!expected-version");
    options.push_str(" json");
    if !rpc.is_empty() {
        options.push_str(" workspace");
    }
    let mut d = descriptor(
        path,
        &if target.is_empty() {
            String::new()
        } else {
            format!("!{target}")
        },
        &options,
        write,
        !rpc.is_empty(),
    );
    d.availability = match path.split_whitespace().next().unwrap() {
        "worker" | "worktree" => super::workbench::AVAILABILITY,
        "wait" => super::waits::AVAILABILITY,
        _ if rpc.ends_with("_gate") => super::gates::AVAILABILITY,
        _ => Availability::Available,
    };
    d.rpc = (!rpc.is_empty()).then_some(rpc);
    d.mcp = (!mcp.is_empty()).then_some(mcp);
    if d.mcp.is_some() {
        d.roles.push("lead");
    }
    if matches!(
        mcp,
        "matter_read" | "inter_bot_mail" | "mail_inbox" | "mail_reply"
    ) {
        d.roles.push("worker");
    }
    if d.requires_daemon {
        d.selector_kinds.push("workspace");
    }
    if !target.is_empty() && target != "query" {
        d.selector_kinds.push(d.path[0]);
    }
    if path == "mail reply" {
        d.selector_kinds[1] = "delivery";
    }
    for k in ["matter", "gate", "worktree"] {
        if d.flags.iter().any(|f| f.name == format!("--{k}")) {
            d.selector_kinds.push(k);
        }
    }
    if path.starts_with("matter ")
        && !matches!(path, "matter list" | "matter show" | "matter answer")
    {
        for a in ["bot", "bots"] {
            d.aliases.push(vec![a, "matter", d.path[1]]);
        }
    }
    d.exit_profile = "control";
    d.input_schema = schema(fields);
    d.mcp_input_schema = tool_schema(mcp);
    if matches!(
        mcp,
        "matter_cite_reply"
            | "matter_spec_write"
            | "worktree_handoff_resolve"
            | "host_lease_request"
            | "host_lease_release"
            | "host_lease_status"
            | "bus_broadcast"
    ) {
        // The CLI supplies the selector and idempotency key outside stdin.
        d.input_schema = d.mcp_input_schema.clone();
        for key in ["matter_id", "operation_id", "idempotency_key"] {
            d.input_schema["properties"]
                .as_object_mut()
                .unwrap()
                .remove(key);
            d.input_schema["required"]
                .as_array_mut()
                .unwrap()
                .retain(|v| v != key);
        }
        d.input_schema["maxBytes"] = json!(MAX_INPUT_BYTES);
    }
    d.error_codes = ERROR_CODES;
    let keys = match path {
        "agent-context" => vec![
            "schemaVersion",
            "binaryVersion",
            "protocolVersion",
            "commands",
            "selectors",
            "errors",
            "exitCodes",
            "features",
        ],
        "search" => vec![
            "items",
            "hits",
            "scope",
            "filesTruncated",
            "filesScanned",
            "fileCollectionLimit",
        ],
        "matter create" => vec![
            "operationId",
            "replayed",
            "matterId",
            "revision",
            "specRef",
            "specRevision",
        ],
        "matter spec-write" => vec![
            "operationId",
            "replayed",
            "matterId",
            "revision",
            "specRef",
            "specRevision",
            "bytes",
        ],
        "worktree handoff-resolve" => {
            vec!["operationId", "replayed", "matterId", "status", "handoff"]
        }
        "host lease status" => vec!["leases", "queue", "truncated"],
        "host lease request" => vec![
            "operationId",
            "replayed",
            "leaseId",
            "fencingToken",
            "holderBotId",
            "resource",
            "expiresAtMs",
        ],
        "host lease release" => vec!["operationId", "replayed", "released"],
        "bus broadcast" => vec!["operationId", "replayed", "broadcastId", "sourceOrigin"],
        "matter list" => vec!["workspaceId"],
        "matter show" => vec!["matter"],
        _ if write => vec!["operationId", "replayed"],
        _ if flags.contains("page") => vec!["items"],
        _ => vec![],
    };
    d.result_schema = json!({"type":"object","required":keys});
    d
}
pub static CONTROL: LazyLock<Vec<Descriptor>> = LazyLock::new(|| {
    vec![
        control("agent-context", "", "", "", "", ""),
        control(
            "matter list",
            "project.matter.list",
            "matter_list",
            "",
            "page",
            "",
        ),
        control(
            "matter show",
            "project.matter.get",
            "matter_read",
            "matter",
            "page",
            "",
        ),
        control(
            "matter create",
            "project.matter.create",
            "matter_create",
            "",
            "write !input",
            "!brief specBody",
        ),
        control(
            "matter update",
            "project.matter.update",
            "matter_update",
            "matter",
            "write cas brief-revision !input",
            "!patch",
        ),
        control(
            "matter cite-reply",
            "",
            "matter_cite_reply",
            "matter",
            "write !input",
            "!gate_id !input_id !expected_version !revision",
        ),
        control(
            "matter ask",
            "project.matter.ask_gate",
            "matter_ask",
            "matter",
            "write cas !input",
            "!contextMd !questions",
        ),
        control(
            "matter answer",
            "project.matter.answer_gate",
            "",
            "matter",
            "write cas !gate !expected-matter-version !input",
            "!answers",
        ),
        control(
            "matter answer",
            "project.matter.answer_decision",
            "",
            "matter",
            "write !decision-id !revision input-id option-id text text-file",
            "",
        ),
        control(
            "matter resolve",
            "project.matter.close",
            "matter_resolve",
            "matter",
            "write cas !input",
            "!summary",
        ),
        control(
            "matter cancel",
            "project.matter.cancel",
            "matter_cancel",
            "matter",
            "write cas !input",
            "!reason",
        ),
        control(
            "matter handoff",
            "project.matter.handoff_runtime",
            "matter_handoff_run",
            "matter",
            "write cas !input",
            "!targetRuntime instruction deliveryContract",
        ),
        control(
            "worker list",
            "project.worker.list",
            "worker_list",
            "",
            "page matter",
            "",
        ),
        control(
            "worker show",
            "project.worker.get",
            "worker_show",
            "worker",
            "",
            "",
        ),
        control(
            "worker read",
            "project.worker.read",
            "worker_read",
            "worker",
            "after-seq limit",
            "",
        ),
        control(
            "worker start",
            "project.worker.start",
            "worker_start",
            "",
            "write cas !matter !input profile",
            "!specRef profile runtimeSpec accessMode workspaceBinding deliveryContract",
        ),
        control(
            "worker send",
            "project.worker.send",
            "worker_send",
            "worker",
            "write text text-file intent expected-epoch",
            "!text intent expectedEpoch",
        ),
        control(
            "worker stop",
            "project.worker.stop",
            "worker_stop",
            "worker",
            "write cas !input",
            "!reason",
        ),
        control(
            "worker abandon",
            "project.worker.abandon",
            "worker_abandon",
            "worker",
            "write cas !input",
            "!reason",
        ),
        control(
            "worktree list",
            "project.worktree.list",
            "worktree_list",
            "",
            "page",
            "",
        ),
        control(
            "worktree show",
            "project.worktree.get",
            "worktree_show",
            "worktree",
            "",
            "",
        ),
        control(
            "worktree ps",
            "project.worktree.ps",
            "worktree_ps",
            "",
            "page",
            "",
        ),
        control(
            "worktree ports",
            "project.worktree.ports",
            "worktree_ports",
            "worktree",
            "",
            "",
        ),
        control(
            "worktree ref-add",
            "project.worktree.ref_add",
            "worktree_ref_add",
            "worktree",
            "write cas !input",
            "!kind !url",
        ),
        control(
            "worktree ref-rm",
            "project.worktree.ref_rm",
            "worktree_ref_rm",
            "worktree",
            "write cas !input",
            "!normalizedKey",
        ),
        control(
            "worktree cleanup preview",
            "project.worktree.cleanup_preview",
            "worktree_cleanup_preview",
            "",
            "!worktree policy",
            "",
        ),
        control(
            "worktree cleanup run",
            "project.worktree.cleanup_run",
            "worktree_cleanup_run",
            "",
            "write !worktree !expected-version !preview-id force",
            "",
        ),
        control(
            "wait list",
            "project.wait.list",
            "wait_list",
            "",
            "page status matter",
            "",
        ),
        control("wait show", "project.wait.get", "wait_show", "wait", "", ""),
        control(
            "wait create",
            "project.wait.create",
            "wait_create",
            "",
            "write !kind input matter conversation once by expected-version",
            "repositoryId prId number headSha events runId runAttempt workflowId sourceId eventType subjectId processRef attemptId",
        ),
        control(
            "wait watch-pr",
            "project.wait.create",
            "wait_create",
            "",
            "write !repo !pr !events matter conversation once by expected-version",
            "",
        ),
        control(
            "wait watch-run",
            "project.wait.create",
            "wait_create",
            "",
            "write !repo !run-id !attempt matter conversation once by expected-version",
            "",
        ),
        control(
            "wait cancel",
            "project.wait.cancel",
            "wait_cancel",
            "wait",
            "write cas",
            "",
        ),
        control(
            "bus list-bots",
            "bus.list_bots",
            "bus_list_bots",
            "",
            "page status",
            "",
        ),
        control(
            "mail send",
            "bus.send",
            "mail_send",
            "",
            "write !input",
            "!recipientBotId !kind !title !summary replyDeadlineMs matterId replyTo",
        ),
        control("mail inbox", "bus.inbox", "mail_inbox", "", "page", ""),
        control(
            "mail reply",
            "bus.reply",
            "mail_reply",
            "delivery",
            "write !input",
            "!disposition !summary etaMs",
        ),
        control(
            "search",
            "project.bot.search",
            "project_search",
            "query",
            "page scope",
            "",
        ),
        control(
            "matter spec-write",
            "project.matter.spec_write",
            "matter_spec_write",
            "matter",
            "write !input",
            "",
        ),
        control(
            "worktree handoff-resolve",
            "project.worktree.handoff_resolve",
            "worktree_handoff_resolve",
            "",
            "write !matter !input",
            "",
        ),
        control(
            "host lease request",
            "bus.host_lease_request",
            "host_lease_request",
            "",
            "write !input",
            "",
        ),
        control(
            "host lease release",
            "bus.host_lease_release",
            "host_lease_release",
            "",
            "write !input",
            "",
        ),
        control(
            "host lease status",
            "bus.host_lease_status",
            "host_lease_status",
            "",
            "input",
            "",
        ),
        control(
            "bus broadcast",
            "bus.broadcast",
            "bus_broadcast",
            "",
            "write !input",
            "",
        ),
    ]
});
pub fn agent_context(version: &str) -> Value {
    let mut commands = CONTROL.clone();
    commands.extend(legacy());
    for action in super::MANAGED
        .iter()
        .filter(|a| a.wire.starts_with("bot_roster_"))
    {
        let mut d = descriptor(
            "bot roster",
            "",
            "json",
            action.wire != "bot_roster_list",
            false,
        );
        d.path = action.paths[0].clone();
        d.roles = vec!["lead"];
        d.mcp = Some(action.wire);
        d.mcp_input_schema = super::tool_schema(action.wire);
        d.input_schema = d.mcp_input_schema.clone();
        d.availability = Availability::Available;
        d.exit_profile = "managed";
        commands.push(d);
    }

    json!({"schemaVersion":1,"binaryVersion":version.trim(),"protocolVersion":1,"commands":commands,
 "selectors":["workspace","matter","worker","worktree","wait","gate","delivery"],
 "errors":ERROR_CODES,"exitCodes":{"0":"success","1":"failure","2":"invalid_input","3":"conflict","4":"denied","5":"daemon"},
 "features":["control-v1","matter","mail","search"]})
}
fn legacy() -> Vec<Descriptor> {
    vec![
        descriptor("sessions", "", "", false, false),
        descriptor("sessions delete", "!id", "yes", true, false),
        descriptor("core --daemon", "", "socket quiet", true, false),
        descriptor("core status", "", "json", false, false),
        descriptor("recover", "", "plan session", true, false),
        descriptor("completions", "!shell", "", false, false),
        descriptor("update", "", "check", true, false),
        descriptor("export", "!id", "output force", false, false),
        descriptor("bots", "", "json standalone", false, false),
        descriptor("daemon pair", "", "enable json pending confirm", true, true),
        descriptor("daemon devices", "", "json", false, true),
        descriptor("daemon revoke", "!id", "json", true, true),
        descriptor(
            "exec",
            "prompt",
            "bot input-id wait-ms access tools output-format provider model effort mode fast workspace image max-turns plan",
            true,
            false,
        ),
        descriptor("result", "!uri", "json", false, false),
        descriptor(
            "bots memory-policy",
            "",
            "!workspace set json standalone",
            false,
            false,
        ),
        descriptor(
            "bots session show",
            "!id",
            "!workspace json coordination before-cursor limit follow-up-epoch",
            false,
            false,
        ),
        descriptor(
            "bots session decide",
            "!id",
            "!workspace json !request-id !revision option text cancel",
            true,
            false,
        ),
        descriptor(
            "bots matter list",
            "",
            "cursor limit workspace json",
            false,
            true,
        ),
        descriptor(
            "bots matter show",
            "!id",
            "cursor limit workspace json",
            false,
            true,
        ),
        descriptor(
            "matter comment",
            "!id",
            "text text-file operation-id workspace json",
            true,
            true,
        ),
        descriptor(
            "bots matter comment",
            "!id",
            "text text-file operation-id workspace json",
            true,
            true,
        ),
        descriptor(
            "matter send",
            "!id",
            "text text-file input-id workspace json",
            true,
            true,
        ),
        descriptor(
            "bots matter send",
            "!id",
            "text text-file input-id workspace json",
            true,
            true,
        ),
        descriptor(
            "bots matter answer",
            "!id",
            "!decision-id !revision option-id text text-file input-id workspace json",
            true,
            true,
        ),
        descriptor("matter open", "!id", "workspace json", true, true),
        descriptor("bots matter open", "!id", "workspace json", true, true),
        descriptor("matter report", "!id", "workspace json", false, true),
        descriptor("bots matter report", "!id", "workspace json", false, true),
        descriptor("matter diff", "!id", "workspace json", false, true),
        descriptor("bots matter diff", "!id", "workspace json", false, true),
        descriptor("matter events", "!id", "workspace json", false, true),
        descriptor("bots matter events", "!id", "workspace json", false, true),
        descriptor(
            "browser status",
            "",
            "workspace conversation-id json",
            false,
            true,
        ),
        descriptor(
            "browser sessions",
            "",
            "workspace conversation-id json",
            false,
            true,
        ),
        descriptor(
            "browser profiles",
            "",
            "workspace conversation-id json",
            false,
            true,
        ),
        descriptor(
            "browser create-profile",
            "",
            "workspace conversation-id !name json",
            true,
            true,
        ),
        descriptor(
            "browser select-profile",
            "!id",
            "workspace conversation-id json",
            true,
            true,
        ),
        descriptor(
            "browser delete-profile",
            "!id",
            "workspace conversation-id json",
            true,
            true,
        ),
        descriptor(
            "browser discover",
            "",
            "workspace conversation-id !endpoint-file json",
            false,
            true,
        ),
        descriptor(
            "browser attach",
            "!id",
            "workspace conversation-id !target-id !ttl-seconds json",
            true,
            true,
        ),
        descriptor(
            "browser detach",
            "!id",
            "workspace conversation-id json",
            true,
            true,
        ),
        descriptor(
            "browser revoke",
            "!id",
            "workspace conversation-id json",
            true,
            true,
        ),
        descriptor("group list", "", "cursor limit json", false, true),
        descriptor(
            "group create",
            "",
            "name member coordinator operation-id json",
            true,
            true,
        ),
        descriptor("group get", "!id", "json", false, true),
        descriptor(
            "group update",
            "!id",
            "!expected-revision name add-member remove-member coordinator operation-id json",
            true,
            true,
        ),
        descriptor(
            "group archive",
            "!id",
            "!expected-revision operation-id json",
            true,
            true,
        ),
        descriptor(
            "group window",
            "!id",
            "before-cursor after-seq limit json",
            false,
            true,
        ),
        descriptor(
            "group send",
            "!id",
            "text text-file mention on-busy correct-turn correct-approval answer-turn answer-question input-id json cancel-pending",
            true,
            true,
        ),
        descriptor("group cancel", "!id", "turn-id scope json", true, true),
        descriptor(
            "group new-conversation",
            "!id",
            "operation-id !expected-revision json",
            true,
            true,
        ),
        descriptor(
            "page list",
            "",
            "kind query cursor limit json pinned",
            false,
            true,
        ),
        descriptor("page get", "!id", "revision json", false, true),
        descriptor(
            "page create",
            "",
            "!title !format content content-file workspace operation-id json pinned",
            true,
            true,
        ),
        descriptor(
            "page update",
            "!id",
            "!expected-revision title content content-file restore-revision operation-id json",
            true,
            true,
        ),
        descriptor("page revisions", "!id", "cursor limit json", false, true),
        descriptor(
            "page pin",
            "!id",
            "!expected-revision !pinned group-id operation-id json",
            true,
            true,
        ),
        descriptor(
            "page archive",
            "!id",
            "!expected-revision operation-id json",
            true,
            true,
        ),
        descriptor("routine list", "", "cursor limit json", false, true),
        descriptor(
            "routine create",
            "",
            "!name !target-kind !target-id cron timezone interval-seconds prompt prompt-file output-mode page-id misfire operation-id json",
            true,
            true,
        ),
        descriptor(
            "routine update",
            "!id",
            "!expected-revision name target-kind target-id cron timezone interval-seconds prompt prompt-file output-mode page-id misfire operation-id json",
            true,
            true,
        ),
        descriptor(
            "routine toggle",
            "!id",
            "!expected-revision !enabled operation-id json",
            true,
            true,
        ),
        descriptor(
            "routine run-now",
            "!id",
            "!expected-revision retry-of operation-id json",
            true,
            true,
        ),
        descriptor("routine runs", "!id", "cursor limit json", false, true),
        descriptor(
            "routine delete",
            "!id",
            "!expected-revision operation-id json",
            true,
            true,
        ),
        descriptor(
            "routine cutover-legacy",
            "",
            "mode json confirmed",
            true,
            true,
        ),
        descriptor("vault summary", "", "json", false, true),
        descriptor("vault global-rules get", "", "json", false, true),
        descriptor(
            "vault global-rules set",
            "",
            "content content-file !expected-revision operation-id json",
            true,
            true,
        ),
        descriptor("vault templates list", "", "cursor limit json", false, true),
        descriptor("vault templates get", "!id", "json", false, true),
        descriptor(
            "vault templates set",
            "!id",
            "content content-file !expected-revision operation-id json",
            true,
            true,
        ),
        descriptor(
            "vault templates delete",
            "!id",
            "!expected-revision operation-id json",
            true,
            true,
        ),
        descriptor(
            "vault rules list",
            "",
            "bot cursor limit json include-revoked",
            false,
            true,
        ),
        descriptor(
            "vault rules update",
            "!id",
            "!expected-revision rule rule-file operation-id json",
            true,
            true,
        ),
        descriptor(
            "vault rules revoke",
            "!id",
            "!expected-revision operation-id json",
            true,
            true,
        ),
        descriptor(
            "skills save-from-prompt",
            "",
            "name description prompt prompt-file destination workspace conversation-id group-chat-id message-id operation-id json",
            true,
            true,
        ),
        descriptor("", "", "", false, false),
        descriptor("--classic", "", "", false, false),
        descriptor("--global", "", "", false, false),
        descriptor("version", "", "", false, false),
        descriptor("help", "", "", false, false),
        descriptor("models", "", "", false, false),
        descriptor("doctor", "", "", false, false),
        descriptor("acp", "", "", false, false),
        descriptor("core --stdio", "", "", false, false),
        descriptor("core stop", "", "", true, false),
        descriptor("sessions list", "", "", false, false),
        descriptor("sessions resume", "!id", "", false, false),
        descriptor("result-cleanup-receipt", "", "", true, false),
        descriptor("mcp auth", "!server", "", true, false),
        descriptor("mcp refresh", "!server", "", true, false),
        descriptor("models auth", "!channel", "", true, false),
        descriptor("models logout", "!channel", "", true, false),
        descriptor("models status", "!channel", "", false, false),
        descriptor("models reconcile", "!channel", "", true, false),
        descriptor("models catalog", "!channel", "", false, false),
    ]
}
