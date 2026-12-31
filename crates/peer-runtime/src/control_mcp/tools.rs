//! Decode external arguments into the limited requests Core can admit.
use super::{ControlError, MailScope, McpScopeSpec};
use crate::harness::HarnessRole;
use peer_protocol::{
    bot_bus::{self, MailKind},
    browser::BrowserCapability,
    memory::{MemoryScopeKey, MemorySourceOrigin},
    runtime_harness::WorkerRuntimeSpec,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlTool {
    WorkspaceRead,
    WorkspaceList,
    WorkspaceSearch,
    GitQuery,
    #[serde(rename = "readonly_exec")]
    ReadOnlyExec,
    MemoryRead,
    MemoryPropose,
    MatterUpdate,
    InterBotMail,
    BrowserUse,
    RoutineManage,
    GlobalBotsList,
    GlobalBotInspect,
    GlobalBotCreate,
    MatterList,
    MatterRead,
    MatterDiagnostics,
    MatterDispatch,
    MatterPost,
    MatterSubmit,
    CommitTaskChanges,
    MatterCancel,
    MatterResolve,
    MatterHandoffRun,
    MatterCreate,
    MatterAsk,
    MatterCiteReply,
    GroupList,
    GroupRead,
    GroupCreate,
    GroupSend,
    BotRosterList,
    BotRosterUpsert,
    BotRosterRemove,
    WorkerList,
    WorkerShow,
    WorkerRead,
    WorkerStart,
    WorkerSend,
    WorkerStop,
    WorkerAbandon,
    WorktreeList,
    WorktreeShow,
    WorktreePs,
    WorktreePorts,
    WorktreeRefAdd,
    WorktreeRefRm,
    WorktreeCleanupPreview,
    WorktreeCleanupRun,
    WaitList,
    WaitShow,
    WaitCancel,
    WaitCreate,
    MailInbox,
    MailReply,
    ProjectSearch,
    BusListBots,
    MailSend,
    MatterSpecWrite,
    WorktreeHandoffResolve,
    HostLeaseRequest,
    HostLeaseRelease,
    HostLeaseStatus,
    BusBroadcast,
}

impl ControlTool {
    pub fn is_group(self) -> bool {
        matches!(
            self,
            Self::GroupList | Self::GroupRead | Self::GroupCreate | Self::GroupSend
        )
    }
    pub fn is_roster(self) -> bool {
        matches!(
            self,
            Self::BotRosterList | Self::BotRosterUpsert | Self::BotRosterRemove
        )
    }

    pub fn mounted(self) -> bool {
        use peer_protocol::orchestration::{Availability, CONTROL};
        CONTROL
            .iter()
            .filter(|d| d.mcp == Some(self.wire_name()))
            .all(|d| d.availability == Availability::Available)
    }

    pub const ALL: [Self; 64] = [
        Self::WorkspaceRead,
        Self::WorkspaceList,
        Self::WorkspaceSearch,
        Self::GitQuery,
        Self::ReadOnlyExec,
        Self::MemoryRead,
        Self::MemoryPropose,
        Self::MatterUpdate,
        Self::InterBotMail,
        Self::BrowserUse,
        Self::RoutineManage,
        Self::GlobalBotsList,
        Self::GlobalBotInspect,
        Self::GlobalBotCreate,
        Self::MatterList,
        Self::MatterRead,
        Self::MatterDiagnostics,
        Self::MatterDispatch,
        Self::MatterPost,
        Self::MatterSubmit,
        Self::CommitTaskChanges,
        Self::MatterCancel,
        Self::MatterResolve,
        Self::MatterHandoffRun,
        Self::MatterCreate,
        Self::MatterAsk,
        Self::MatterCiteReply,
        Self::GroupList,
        Self::GroupRead,
        Self::GroupCreate,
        Self::GroupSend,
        Self::BotRosterList,
        Self::BotRosterUpsert,
        Self::BotRosterRemove,
        Self::WorkerList,
        Self::WorkerShow,
        Self::WorkerRead,
        Self::WorkerStart,
        Self::WorkerSend,
        Self::WorkerStop,
        Self::WorkerAbandon,
        Self::WorktreeList,
        Self::WorktreeShow,
        Self::WorktreePs,
        Self::WorktreePorts,
        Self::WorktreeRefAdd,
        Self::WorktreeRefRm,
        Self::WorktreeCleanupPreview,
        Self::WorktreeCleanupRun,
        Self::WaitList,
        Self::WaitShow,
        Self::WaitCancel,
        Self::WaitCreate,
        Self::MailInbox,
        Self::MailReply,
        Self::ProjectSearch,
        Self::BusListBots,
        Self::MailSend,
        Self::MatterSpecWrite,
        Self::WorktreeHandoffResolve,
        Self::HostLeaseRequest,
        Self::HostLeaseRelease,
        Self::HostLeaseStatus,
        Self::BusBroadcast,
    ];

    pub fn wire_name(self) -> &'static str {
        match self {
            Self::MatterCreate => "matter_create",
            Self::MatterAsk => "matter_ask",
            Self::MatterCiteReply => "matter_cite_reply",
            Self::GroupList => "group_list",
            Self::GroupRead => "group_read",
            Self::GroupCreate => "group_create",
            Self::GroupSend => "group_send",
            Self::BotRosterList => "bot_roster_list",
            Self::BotRosterUpsert => "bot_roster_upsert",
            Self::BotRosterRemove => "bot_roster_remove",
            Self::WorkerList => "worker_list",
            Self::WorkerShow => "worker_show",
            Self::WorkerRead => "worker_read",
            Self::WorkerStart => "worker_start",
            Self::WorkerSend => "worker_send",
            Self::WorkerStop => "worker_stop",
            Self::WorkerAbandon => "worker_abandon",
            Self::WorktreeList => "worktree_list",
            Self::WorktreeShow => "worktree_show",
            Self::WorktreePs => "worktree_ps",
            Self::WorktreePorts => "worktree_ports",
            Self::WorktreeRefAdd => "worktree_ref_add",
            Self::WorktreeRefRm => "worktree_ref_rm",
            Self::WorktreeCleanupPreview => "worktree_cleanup_preview",
            Self::WorktreeCleanupRun => "worktree_cleanup_run",
            Self::WaitList => "wait_list",
            Self::WaitShow => "wait_show",
            Self::WaitCancel => "wait_cancel",
            Self::WaitCreate => "wait_create",
            Self::MailInbox => "mail_inbox",
            Self::MailReply => "mail_reply",
            Self::ProjectSearch => "project_search",
            Self::BusListBots => "bus_list_bots",
            Self::MailSend => "mail_send",
            Self::MatterSpecWrite => "matter_spec_write",
            Self::WorktreeHandoffResolve => "worktree_handoff_resolve",
            Self::HostLeaseRequest => "host_lease_request",
            Self::HostLeaseRelease => "host_lease_release",
            Self::HostLeaseStatus => "host_lease_status",
            Self::BusBroadcast => "bus_broadcast",

            Self::WorkspaceRead => "workspace_read",
            Self::WorkspaceList => "workspace_list",
            Self::WorkspaceSearch => "workspace_search",
            Self::GitQuery => "git_query",
            Self::ReadOnlyExec => "readonly_exec",
            Self::MemoryRead => "memory_read",
            Self::MemoryPropose => "memory_propose",
            Self::MatterUpdate => "matter_update",
            Self::InterBotMail => "inter_bot_mail",
            Self::BrowserUse => "browser_use",
            Self::RoutineManage => "routine_manage",
            Self::GlobalBotsList => "global_bots_list",
            Self::GlobalBotInspect => "global_bot_inspect",
            Self::GlobalBotCreate => "global_bot_create",
            Self::MatterList => "matter_list",
            Self::MatterRead => "matter_read",
            Self::MatterDiagnostics => "matter_diagnostics",
            Self::MatterDispatch => "matter_dispatch",
            Self::MatterPost => "matter_post",
            Self::MatterSubmit => "matter_submit",
            Self::CommitTaskChanges => "commit_task_changes",
            Self::MatterCancel => "matter_cancel",
            Self::MatterResolve => "matter_resolve",
            Self::MatterHandoffRun => "matter_handoff_run",
        }
    }

    pub fn from_wire_name(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|tool| tool.wire_name().eq_ignore_ascii_case(name))
    }

    pub fn is_read_only(self) -> bool {
        matches!(
            self,
            Self::HostLeaseStatus
                | Self::MailInbox
                | Self::BusListBots
                | Self::ProjectSearch
                | Self::WaitList
                | Self::WaitShow
                | Self::GroupList
                | Self::GroupRead
                | Self::BotRosterList
                | Self::WorkerList
                | Self::WorkerRead
                | Self::WorkerShow
                | Self::WorktreeList
                | Self::WorktreeShow
                | Self::WorktreePs
                | Self::WorktreePorts
                | Self::WorktreeCleanupPreview
                | Self::WorkspaceRead
                | Self::WorkspaceList
                | Self::WorkspaceSearch
                | Self::GitQuery
                | Self::ReadOnlyExec
                | Self::MemoryRead
                | Self::MatterList
                | Self::MatterRead
                | Self::MatterDiagnostics
                | Self::GlobalBotsList
                | Self::GlobalBotInspect
        )
    }

    pub fn is_lead_only(self) -> bool {
        matches!(
            self,
            Self::MatterSpecWrite
                | Self::WorktreeHandoffResolve
                | Self::HostLeaseRequest
                | Self::HostLeaseRelease
                | Self::HostLeaseStatus
                | Self::BusBroadcast
                | Self::MatterCreate
                | Self::MailSend
                | Self::BusListBots
                | Self::WaitCreate
                | Self::WaitList
                | Self::WaitShow
                | Self::WaitCancel
                | Self::WorkerList
                | Self::WorkerShow
                | Self::WorkerRead
                | Self::BotRosterList
                | Self::GroupList
                | Self::GroupRead
                | Self::GroupCreate
                | Self::GroupSend
                | Self::BotRosterUpsert
                | Self::BotRosterRemove
                | Self::WorkerStart
                | Self::WorkerSend
                | Self::WorkerStop
                | Self::WorkerAbandon
                | Self::WorktreeList
                | Self::WorktreeShow
                | Self::WorktreePs
                | Self::WorktreePorts
                | Self::WorktreeRefAdd
                | Self::WorktreeRefRm
                | Self::WorktreeCleanupPreview
                | Self::WorktreeCleanupRun
                | Self::MatterAsk
                | Self::MatterCiteReply
                | Self::ProjectSearch
                | Self::MatterDispatch
                | Self::MatterCancel
                | Self::MatterResolve
                | Self::MatterHandoffRun
        )
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::MatterCreate => peer_protocol::orchestration::CREATE_DESCRIPTION,
            Self::MatterSpecWrite => {
                "Revise spec.md under the Matter write lease. Use the returned revision and specRef with worker_start."
            }
            Self::WorktreeHandoffResolve => {
                "Recheck or resolve an accepted managed worktree handoff. Only origin is supported for publication."
            }
            Self::HostLeaseRequest => {
                "Request a managed host resource lease. Wait for active status before exclusive use."
            }
            Self::HostLeaseRelease => "Release this Bot’s lease with its fencing token.",
            Self::HostLeaseStatus => "Inspect current host resource reservations and FIFO waiters.",
            Self::BusBroadcast => {
                "Publish a targeted host coordination broadcast. Delivery grants no authority."
            }

            Self::ProjectSearch => "Search authorized conversations and project files.",
            Self::BusListBots => "List visible local peer Bots without reading their messages.",
            Self::MailSend => {
                "Send a question or handoff to another local Bot. Delivery grants no authority to act."
            }
            Self::MailInbox => "Read the current Bot's inbox without acknowledging deliveries.",
            Self::MailReply => "Acknowledge an open delivery using the recipient's authority.",
            Self::GroupList => "List joined active groups.",
            Self::GroupRead => "Read public group messages.",
            Self::GroupCreate => {
                "Create a group with peers. Optional public opening. Only reply_to_bot_id requests a response."
            }
            Self::GroupSend => {
                "Post as yourself to a joined group. Only reply_to_bot_id requests a response."
            }
            Self::BotRosterList => {
                "List available and inactive Worker profiles for this Bot. Descriptions only help match tasks."
            }
            Self::BotRosterUpsert => {
                "Replace or add one profile for this Bot on explicit local user request."
            }
            Self::BotRosterRemove => {
                "Remove one profile for this Bot on explicit local user request."
            }
            Self::WorkerList => "List authorized worker attempts.",
            Self::WorkerShow => "Read a worker and its stop disposition.",
            Self::WorkerRead => "Read a page of worker events and report pointers.",
            Self::WorkerStart => peer_protocol::orchestration::START_DESCRIPTION,
            Self::WorkerSend => peer_policy::WORKER_SEND_DESCRIPTION,
            Self::WorkerStop => {
                "Stop an attempt. For a fenced worker, request host exit verification with its latest version. exitPending means isolation remains."
            }
            Self::WorkerAbandon => "Fence an attempt whose stop cannot be confirmed.",
            Self::WorktreeList => "List managed worktrees.",
            Self::WorktreeShow => "Inspect one managed worktree.",
            Self::WorktreePs => "Inspect managed worktrees, workers, links and listening ports.",
            Self::WorktreePorts => "Read attributed TCP listeners for a managed worktree.",
            Self::WorktreeRefAdd => "Attach a local HTTPS reference to this worktree.",
            Self::WorktreeRefRm => "Detach a local reference without changing the remote.",
            Self::WorktreeCleanupPreview => "Preview cleanup of a managed worktree.",
            Self::WorktreeCleanupRun => "Run a previously authorized clean worktree removal.",
            Self::MatterCiteReply => {
                "Cite the current owner input for a unique, explicit, low-risk preference. Never use for approvals, credentials or external actions."
            }
            Self::MatterAsk => "Ask the owner for a structured decision on the current Matter.",
            Self::WaitList => "List one-shot waits in this project.",
            Self::WaitShow => "Read a wait and its current version.",
            Self::WaitCancel => "Cancel an armed wait by ID and version.",
            Self::WaitCreate => {
                "Create a one-shot wait. Supply revision for a Matter, and a future RFC 3339 deadline_at for timer_once."
            }
            Self::WorkspaceRead => {
                "Read a file within the workspace or verified sibling worktrees."
            }
            Self::WorkspaceList => {
                "List a directory in the workspace or verified sibling worktrees."
            }
            Self::WorkspaceSearch => "Search text in the workspace or verified sibling worktrees.",
            Self::GitQuery => {
                "Read local Git state/history (snapshot, status, log, rev_parse, cat_file, ls_tree, show, diff, grep, worktree_list)."
            }
            Self::ReadOnlyExec => {
                "Run a read-only inspection command inside the OS sandbox (or fallback guidance)."
            }
            Self::MemoryRead => "Search memory admitted for this run.",
            Self::MemoryPropose => "Submit an external memory candidate for review.",
            Self::MatterUpdate => {
                "Submit a progress update or candidate artifact link for this Matter."
            }
            Self::InterBotMail => "Request delivery through the Core Bot mailbox.",
            Self::BrowserUse => "Request an action through the Core browser permission host.",
            Self::RoutineManage => "Request an action through the Core routine permission host.",
            Self::GlobalBotsList => "List local project Bots and their bounded public status.",
            Self::GlobalBotInspect => {
                "Read one local project Bot's status, active work, and latest public messages. Pass olderBeforeSeq as before_seq to read older messages."
            }
            Self::GlobalBotCreate => {
                "Request one-time approval to bind a local folder or create a managed project Bot."
            }
            Self::MatterList => {
                "List this Bot's active, needs-attention, and optionally closed Matters (pass include_closed=true to inspect historical closed Matters) with their latest Run status."
            }
            Self::MatterRead => {
                "Read Matter lifecycle, waiting owner, events and latest Run state. Workers may omit matter_id for their bound Matter or pass another same-Bot matter_id (e.g. '#30') for read-only history lookup. Request bounded report or spec text with include_report or include_spec."
            }
            Self::MatterDiagnostics => {
                "Read redacted host self-diagnostics for a same-Bot Matter/Run (or workspace summary): run states, control_operations trace, fail-open diagnostics.jsonl (exact stage, error_code, exit_code, redacted stderr/cause), worktree snapshot, and recent host anomalies."
            }
            Self::MatterDispatch => {
                "Create a Matter, publish spec.md, and dispatch one background Worker Run (supports Peer, Codex, Claude Code, OpenCode, or ACP via runtime_spec). Pass a concise worker_title (10-28 chars) stating what this worker run will actually do (never '执行现场' or UUIDs); keep title for the Matter itself. When dispatching multiple independent read-only investigations in the same turn, pass parallel_split=true or a distinct subgoalId to avoid active_dispatch deduplication. Use workspace_binding='in_place' for general/ops/cleanup/research/non-Git/multi-repo/Global Bot work and 'git_worktree' for isolated parallel Git code edits. Write goal, key constraints, referenced same-Bot Matter numbers (e.g. #30 — workers can inspect them read-only via matter_list/matter_read), and external reference paths into spec_body; summarize key external specs when not in FullLocal."
            }
            Self::MatterPost => {
                "Post a message on a Matter: lead replies, revision requests, needs_you, or progress; workers post progress or questions."
            }
            Self::MatterSubmit => "Submit this run. The host writes report.md and diff.json.",
            Self::CommitTaskChanges => {
                "Commit the listed task-local paths onto the bound isolated git_worktree branch via the host. Use this instead of raw git add/commit inside a sandboxed shell."
            }
            Self::MatterCancel => {
                "Cancel an active Worker Run (scope='run_only') or stop its active Run and cancel the entire Matter (scope='matter')."
            }
            Self::MatterResolve => {
                "Accept and settle a Matter (outcome='done', requires report evidence) or cancel it (outcome='cancelled')."
            }
            Self::MatterHandoffRun => {
                "Stop the active Run on a Matter and hand off to a new Run on the target engine/model. Pass a concise worker_title (10-28 chars) stating what this successor run will actually do. Inherit the frozen delivery_contract. A write upgrade requires host authorization."
            }
        }
    }

    pub(crate) fn definition(self, scope: &McpScopeSpec) -> Value {
        json!({
            "name": self,
            "description": self.description(),
            "inputSchema": self.input_schema(scope),
        })
    }

    fn input_schema(self, scope: &McpScopeSpec) -> Value {
        let scope_schema = || {
            let mut domains = vec!["project"];
            if scope.allow_global_memory {
                domains.push("global");
            }
            json!({"type":"string","enum":domains})
        };
        let runtime_spec_schema = peer_protocol::runtime_harness::control_runtime_schema;
        let (properties, required) = match self {
            Self::MatterCreate
            | Self::MatterAsk
            | Self::MatterCiteReply
            | Self::WorkerList
            | Self::WorkerShow
            | Self::WorkerRead
            | Self::BotRosterList
            | Self::GroupList
            | Self::GroupRead
            | Self::GroupCreate
            | Self::GroupSend
            | Self::BotRosterUpsert
            | Self::BotRosterRemove
            | Self::WorkerStart
            | Self::WorkerSend
            | Self::WorkerStop
            | Self::WorkerAbandon
            | Self::WorktreeList
            | Self::WorktreeShow
            | Self::WorktreePs
            | Self::WorktreePorts
            | Self::WorktreeRefAdd
            | Self::WorktreeRefRm
            | Self::WorktreeCleanupPreview
            | Self::WorktreeCleanupRun
            | Self::WaitList
            | Self::WaitShow
            | Self::WaitCancel
            | Self::WaitCreate
            | Self::MailInbox
            | Self::MailReply
            | Self::BusListBots
            | Self::MailSend
            | Self::MatterSpecWrite
            | Self::WorktreeHandoffResolve
            | Self::HostLeaseRequest
            | Self::HostLeaseRelease
            | Self::HostLeaseStatus
            | Self::BusBroadcast
            | Self::ProjectSearch => return self.orchestration_schema(),
            Self::WorkspaceRead => (
                json!({
                    "path":{"type":"string","maxLength":2048},
                    "start_line":{"type":"integer","minimum":1,"description":"Optional 1-based starting line number."},
                    "end_line":{"type":"integer","minimum":1,"description":"Optional 1-based inclusive ending line number."}
                }),
                json!(["path"]),
            ),
            Self::WorkspaceList => (
                json!({
                    "path":{"type":"string","maxLength":2048,"description":"Directory relative to workspace or inside a verified sibling worktree."}
                }),
                json!([]),
            ),
            Self::WorkspaceSearch => (
                json!({
                    "path":{"type":"string","maxLength":2048},
                    "query":{"type":"string","maxLength":512},
                    "case_sensitive":{"type":"boolean"},
                    "max_results":{"type":"integer","minimum":1,"maximum":200}
                }),
                json!(["query"]),
            ),
            Self::GitQuery => (
                json!({
                    "path":{"type":"string","maxLength":2048},
                    "operation":{"type":"string","enum":["snapshot","status","log","rev_parse","cat_file","ls_tree","show","diff","grep","worktree_list"]},
                    "limit":{"type":"integer","minimum":1,"maximum":200},
                    "rev":{"type":"string","maxLength":256},
                    "base_rev":{"type":"string","minLength":1,"maxLength":256,"description":"Optional base revision for diff. Omit both revisions for unstaged changes."},
                    "target_rev":{"type":"string","minLength":1,"maxLength":256,"description":"Requires base_rev. Omit to compare with the working tree."},
                    "mode":{"type":"string","enum":["type","size","pretty"]},
                    "subpath":{"type":"string","maxLength":1024},
                    "recursive":{"type":"boolean"},
                    "start_line":{"type":"integer","minimum":1},
                    "end_line":{"type":"integer","minimum":1},
                    "paths":{"type":"array","maxItems":32,"items":{"type":"string","maxLength":1024}},
                    "stat_only":{"type":"boolean"},
                    "pattern":{"type":"string","maxLength":512},
                    "globs":{"type":"array","maxItems":16,"items":{"type":"string","maxLength":256}},
                    "ignore_case":{"type":"boolean"}
                }),
                json!([]),
            ),
            Self::ReadOnlyExec => (
                json!({
                    "command":{"type":"string","maxLength":4096},
                    "cwd":{"type":"string","maxLength":2048}
                }),
                json!(["command"]),
            ),
            Self::MemoryRead => (
                json!({"domain":scope_schema(),"query":{"type":"string","maxLength":2048}}),
                json!(["domain", "query"]),
            ),
            Self::MemoryPropose => (
                json!({"domain":scope_schema(),"candidate":{"type":"string","maxLength":8192}}),
                json!(["domain", "candidate"]),
            ),
            Self::MatterUpdate => (
                json!({
                    "matter_id":{"type":"string","maxLength":128},
                    "summary":{"type":"string","maxLength":2048},
                    "candidate_links":{"type":"array","maxItems":8,"items":{"type":"string","maxLength":2048}}
                }),
                json!(["matter_id"]),
            ),
            Self::InterBotMail => (
                json!({"recipient_bot_id":{"type":"string"},"idempotency_key":{"type":"string","maxLength":128},"title":{"type":"string","maxLength":120},"summary":{"type":"string","maxLength":2048},"kind":{"type":"string","enum":["question","status","handoff"]}}),
                json!([
                    "recipient_bot_id",
                    "idempotency_key",
                    "title",
                    "summary",
                    "kind"
                ]),
            ),
            Self::BrowserUse | Self::RoutineManage => (
                json!({"operation":{"type":"string","maxLength":80},"arguments":{"type":"object"}}),
                json!(["operation"]),
            ),
            Self::GlobalBotsList => (
                json!({"limit":{"type":"integer","minimum":1,"maximum":50},"cursor":{"type":"string","maxLength":256}}),
                json!([]),
            ),
            Self::GlobalBotInspect => (
                json!({
                    "workspace_id":{"type":"string","maxLength":128,"description":"Exact project Bot workspace UUID (provide exactly one of workspace_id or display_name)."},
                    "display_name":{"type":"string","maxLength":40,"description":"Exact project Bot display name (provide exactly one of workspace_id or display_name)."},
                    "limit":{"type":"integer","minimum":1,"maximum":100,"default":20},
                    "before_seq":{"type":"integer","minimum":1,"maximum":9_007_199_254_740_991u64,"description":"Exclusive sequence from olderBeforeSeq. Omit for the latest window."}
                }),
                json!([]),
            ),
            Self::GlobalBotCreate => (
                json!({
                    "mode":{"type":"string","enum":["bind","managed"]},
                    "folder_path":{"type":"string","maxLength":4096,"description":"Required when mode is 'bind'; omit when mode is 'managed'."},
                    "display_name":{"type":"string","maxLength":40},
                    "avatar":{"type":"object"}
                }),
                json!(["mode"]),
            ),
            Self::MatterList => (
                json!({
                    "include_closed":{"type":"boolean","description":"Include recently delivered or cancelled Matters."},
                    "limit":{"type":"integer","minimum":1,"maximum":50}
                }),
                json!([]),
            ),
            Self::MatterRead => {
                let required =
                    if matches!(scope.role, HarnessRole::Direct) && scope.matter_id.is_none() {
                        json!(["matter_id"])
                    } else {
                        json!([])
                    };
                (
                    json!({
                        "matter_id":{"type":"string","maxLength":128,"description":"Matter UUID or number (e.g. '4' or '#4')."},
                        "after_seq":{"type":"integer","minimum":0},
                        "limit":{"type":"integer","minimum":1,"maximum":200},
                        "include_report":{"type":"boolean","description":"Include a UTF-8 page of the latest Matter report."},
                        "artifact":{"type":"string","enum":["spec","report"]},
                        "include_spec":{"type":"boolean","description":"Include a UTF-8 page of the current Matter specification."},
                        "report_offset":{"type":"integer","minimum":0,"description":"Report byte offset. Use reportNextOffset to continue."},
                        "spec_offset":{"type":"integer","minimum":0,"description":"Specification byte offset. Use specNextOffset to continue."}
                    }),
                    required,
                )
            }
            Self::MatterDiagnostics => (
                json!({
                    "matter_id":{"type":"string","maxLength":128,"description":"Optional Matter UUID or number (e.g. '89' or '#89'). Omit for workspace-wide diagnostic summary."},
                    "run_id":{"type":"string","maxLength":128,"description":"Optional specific Run ID to filter diagnostics."},
                    "limit":{"type":"integer","minimum":1,"maximum":50}
                }),
                json!([]),
            ),
            Self::MatterDispatch => (
                json!({
                    "operation_id":{"type":"string","pattern":"^[A-Za-z0-9_:.-]{1,160}$","maxLength":160,"maxBytes":160},
                    "title":{"type":"string","minLength":1,"maxLength":240,"maxBytes":240,"description":"Matter title (nonblank, at most 240 UTF-8 bytes). Use worker_title for the worker run's concise action title."},
                    "worker_title":peer_protocol::orchestration::worker_title_schema(),
                    "goal":{"type":"string","maxLength":4000,"maxBytes":4000},
                    "done_means":{"type":"array","minItems":1,"description":"Nonblank, 500 UTF-8 bytes each, 1000 bytes total including LF separators","items":{"type":"string","maxLength":500,"maxBytes":500},"maxItems":16},
                    "spec_body":{"type":"string","maxLength":32768,"maxBytes":32768},
                    "constraints":{"type":"array","items":{"type":"string","maxLength":500,"maxBytes":500},"maxItems":16},
                    "instruction":{"type":"string","maxLength":8192,"maxBytes":8192},
                    "parallel_split":{"type":"boolean"},
                    "subgoal_id":{"type":"string","maxLength":160,"maxBytes":160},
                    "task_kind":{"type":"string","enum":["general","research","code","ops"]},
                    "access_mode":{"type":"string","enum":["read_only","workspace_write"]},
                    "workspace_binding":{"type":"string","enum":["auto","in_place","git_worktree"]},
                    "delivery_contract":{"type":"string","enum":["research_report","conditional_fix","code_patch"]},
                    "workspace_mode":{"type":"string","enum":["worktree","git_worktree","in_place","shared_workspace","read_only"]},
                    "isolation":{"type":"string","enum":["auto","none","in_place","worktree","git_worktree","shared_workspace","read_only"],"description":"Use in_place (alias of none/shared_workspace) for direct authorized workspace execution, git_worktree (alias of worktree) for an isolated managed Git checkout, or read_only for research."},
                    "target_repo":{"type":"string","maxLength":512,"maxBytes":512,"description":"Authorized direct-child Git repository relative to the workspace. Required for git_worktree isolation when the workspace root is a multi-repository parent."},
                    "base_ref":{"type":"string","maxLength":256,"maxBytes":256},
                    "base_sha":{"type":"string","maxLength":64,"maxBytes":64},
                    "profile":{"type":"string","pattern":"^[a-z][a-z0-9_]{0,47}$"},
                    "runtime_spec":runtime_spec_schema()
                }),
                json!(["operation_id", "title", "goal", "done_means", "spec_body"]),
            ),
            Self::MatterPost => {
                if matches!(scope.role, HarnessRole::Direct) {
                    let required = if scope.matter_id.is_none() {
                        json!(["matter_id", "kind", "body", "operation_id"])
                    } else {
                        json!(["kind", "body", "operation_id"])
                    };
                    (
                        json!({
                            "matter_id":{"type":"string","maxLength":128},
                            "kind":{"type":"string","enum":["progress","reply","needs_you","revision_request"]},
                            "body":{"type":"string","maxLength":8192},
                            "operation_id":{"type":"string","pattern":"^[A-Za-z0-9_:.-]{1,160}$","maxLength":160},
                            "expected_revision":{"type":"integer","minimum":1},
                            "detail_markdown":{"type":"string","maxLength":16384},
                            "blocking":{"type":"boolean"},
                            "reply_to":{"type":"string","maxLength":160,"description":"Event ID being answered (required when kind is 'reply')."},
                            "must_fix":{"type":"array","items":{"type":"string","maxLength":500},"maxItems":16},
                            "options":{"type":"array","items":{"type":"string","maxLength":160},"maxItems":8},
                            "recommended":{"type":"string","maxLength":160}
                        }),
                        required,
                    )
                } else {
                    (
                        json!({
                            "matter_id":{"type":"string","maxLength":128},
                            "kind":{"type":"string","enum":["progress","question"]},
                            "body":{"type":"string","maxLength":8192},
                            "operation_id":{"type":"string","pattern":"^[A-Za-z0-9_:.-]{1,160}$","maxLength":160},
                            "blocking":{"type":"boolean","description":"For questions, defaults to true."}
                        }),
                        json!(["kind", "body", "operation_id"]),
                    )
                }
            }
            Self::MatterSubmit => (
                json!({"matter_id":{"type":"string","maxLength":128},"short_summary":{"type":"string","maxLength":1000},"report_body":{"type":"string"},"operation_id":{"type":"string","pattern":"^[A-Za-z0-9_:.-]{1,160}$","maxLength":160},"allow_uncommitted":{"type":"boolean","default":false}}),
                json!(["short_summary", "operation_id"]),
            ),
            Self::CommitTaskChanges => (
                json!({
                    "paths":{"type":"array","items":{"type":"string","minLength":1,"maxLength":1024},"minItems":1,"maxItems":32},
                    "all":{"type":"boolean","default":false,"description":"Stage and commit all modified and untracked task-local files inside the isolated worktree."},
                    "message":{"type":"string","minLength":1,"maxLength":1024}
                }),
                json!(["message"]),
            ),
            Self::MatterCancel => (
                json!({
                    "matter_id":{"type":"string","maxLength":128,"description":"Matter UUID or number (e.g. '4' or '#4')."},
                    "operation_id":{"type":"string","pattern":"^[A-Za-z0-9_:.-]{1,160}$","maxLength":160},
                    "reason":{"type":"string","maxLength":2000},
                    "scope":{"type":"string","enum":["matter","run_only"],"description":"'matter' (default) stops active Run and cancels the Matter; 'run_only' stops only the active Run."},
                    "expected_revision":{"type":"integer","minimum":1},
                    "cleanup_worktree":{"type":"boolean"},
                    "force":{"type":"boolean","default":false,"description":"When cleanup_worktree is true, force-remove a dirty managed worktree and discard uncommitted changes inside it. Only pass true after explicit user confirmation."}
                }),
                json!(["matter_id", "operation_id", "reason"]),
            ),
            Self::MatterResolve => (
                json!({
                    "matter_id":{"type":"string","maxLength":128,"description":"Matter UUID or number (e.g. '4' or '#4')."},
                    "operation_id":{"type":"string","pattern":"^[A-Za-z0-9_:.-]{1,160}$","maxLength":160},
                    "expected_revision":{"type":"integer","minimum":1},
                    "outcome":{"type":"string","enum":["done","cancelled"]},
                    "summary":{"type":"string","maxLength":4000},
                    "cleanup_worktree":{"type":"boolean"},
                    "run_id":{"type":"string","maxLength":128},
                    "follow_up_epoch":{"type":"integer","minimum":0},
                    "brief_revision":{"type":"integer","minimum":1},
                    "result_revision":{"type":"string","maxLength":160},
                    "evidence_refs":{"type":"array","items":{"type":"string","maxLength":240},"maxItems":100},
                    "verified_criteria":{"type":"array","maxItems":16,"items":{"type":"object",
                        "properties":{"criterion_id":{"type":"string"},"status":{"type":"string","enum":["met","waived"]},
                        "summary":{"type":"string"},"evidence_refs":{"type":"array","items":{"type":"string"}},
                        "waiver_receipt_ref":{"type":"string"}},"required":["criterion_id","status","summary"]}}
                }),
                json!([
                    "matter_id",
                    "operation_id",
                    "expected_revision",
                    "outcome",
                    "summary"
                ]),
            ),
            Self::MatterHandoffRun => (
                json!({
                    "matter_id":{"type":"string","maxLength":128,"description":"Matter UUID or number (e.g. '4' or '#4')."},
                    "operation_id":{"type":"string","pattern":"^[A-Za-z0-9_:.-]{1,160}$","maxLength":160},
                    "brief":{"type":"string","maxLength":3500},
                    "worker_title":peer_protocol::orchestration::worker_title_schema(),
                    "title":peer_protocol::orchestration::worker_title_schema(),
                    "delivery_contract":{"type":"string","enum":["research_report","conditional_fix","code_patch"]},
                    "upgrade_to_write":{"type":"object","additionalProperties":false,"properties":{"workspace_binding":{"type":"string","enum":["in_place","git_worktree"]},"isolation":{"type":"string","enum":["auto","none","in_place","shared_workspace","worktree","git_worktree"]},"target_repo":{"type":"string","maxLength":512},"base_ref":{"type":"string","maxLength":256}}},
                    "target_runtime":runtime_spec_schema()
                }),
                json!(["matter_id", "operation_id", "brief"]),
            ),
        };
        json!({"type":"object","properties":properties,"required":required,"additionalProperties":false})
    }
}

#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ExternalMemorySource {
    UntrustedExternalAgent { instance_id: String, run_id: String },
}

/// All fields carrying authority are constructed from the mounted scope.
#[derive(Debug)]
pub enum ControlCall {
    Orchestration {
        tool: ControlTool,
        arguments: Value,
    },
    WorkspaceRead {
        path: String,
        start_line: Option<u64>,
        end_line: Option<u64>,
    },
    WorkspaceList {
        path: String,
    },
    WorkspaceSearch {
        path: String,
        query: String,
        case_sensitive: Option<bool>,
        max_results: Option<u64>,
    },
    GitQuery {
        arguments: Value,
    },
    ReadOnlyExec {
        command: String,
        cwd: Option<String>,
    },
    MemoryRead {
        scope: MemoryScopeKey,
        query: String,
    },
    MemoryProposal {
        scope: MemoryScopeKey,
        candidate: String,
        source: ExternalMemorySource,
    },
    MatterProgress {
        matter_id: String,
        summary: Option<String>,
        candidate_links: Vec<String>,
    },
    InterBotMail {
        recipient_bot_id: String,
        idempotency_key: String,
        title: String,
        summary: String,
        kind: MailKind,
        parent_delivery_id: Option<String>,
        source: MemorySourceOrigin,
    },
    BrowserUse {
        operation: String,
        arguments: Value,
    },
    RoutineManage {
        operation: String,
        arguments: Value,
    },
    GlobalBotsList {
        limit: u32,
        cursor: Option<String>,
    },
    GlobalBotInspect {
        workspace_id: Option<String>,
        display_name: Option<String>,
        limit: u32,
        before_seq: Option<u64>,
    },
    /// Arguments already match `global_tools` create schema. The host rechecks
    /// the path, approval, and protected-root gates.
    GlobalBotCreate {
        arguments: Value,
    },
    MatterList {
        include_closed: bool,
        limit: u32,
    },
    MatterRead {
        matter_id: String,
        run_id: Option<String>,
        after_seq: i64,
        limit: u32,
        include_report: bool,
        include_spec: bool,
        report_offset: u64,
        spec_offset: u64,
    },
    MatterDiagnostics {
        matter_id: Option<String>,
        run_id: Option<String>,
        limit: u32,
    },
    MatterDispatch {
        operation_id: String,
        title: String,
        worker_title: Option<String>,
        goal: String,
        done_means: Vec<String>,
        spec_body: String,
        constraints: Vec<String>,
        instruction: Option<String>,
        parallel_split: Option<bool>,
        subgoal_id: Option<String>,
        task_kind: Option<peer_protocol::projection::TaskKind>,
        access_mode: Option<peer_protocol::projection::AccessMode>,
        workspace_binding: Option<peer_protocol::projection::WorkspaceBinding>,
        delivery_contract: Option<peer_protocol::projection::DeliveryContract>,
        workspace_mode: Option<String>,
        isolation: Option<String>,
        target_repo: Option<String>,
        base_ref: Option<String>,
        base_sha: Option<String>,
        profile: Option<String>,
        runtime_spec: Option<WorkerRuntimeSpec>,
    },
    MatterPost {
        matter_id: String,
        run_id: Option<String>,
        kind: String,
        body: String,
        operation_id: String,
        expected_revision: Option<u64>,
        detail_markdown: Option<String>,
        blocking: Option<bool>,
        reply_to: Option<String>,
        must_fix: Vec<String>,
        options: Vec<String>,
        recommended: Option<String>,
    },
    MatterSubmit {
        matter_id: String,
        run_id: String,
        short_summary: String,
        report_body: Option<String>,
        operation_id: String,
        allow_uncommitted: bool,
    },
    CommitTaskChanges {
        paths: Vec<String>,
        all: bool,
        message: String,
    },
    MatterCancel {
        matter_id: String,
        operation_id: String,
        reason: String,
        scope: String,
        expected_revision: Option<u64>,
        cleanup_worktree: bool,
        force: bool,
    },
    MatterResolve {
        matter_id: String,
        operation_id: String,
        expected_revision: u64,
        outcome: String,
        summary: String,
        cleanup_worktree: bool,
        candidate: serde_json::Map<String, Value>,
    },
    MatterHandoffRun {
        matter_id: String,
        operation_id: String,
        worker_title: Option<String>,
        brief: String,
        delivery_contract: Option<peer_protocol::projection::DeliveryContract>,
        upgrade_to_write: Option<Value>,
        target_runtime: Option<WorkerRuntimeSpec>,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum MemoryDomain {
    Project,
    Global,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MemoryRead {
    domain: MemoryDomain,
    query: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MemoryProposal {
    domain: MemoryDomain,
    candidate: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MatterProgress {
    matter_id: String,
    summary: Option<String>,
    #[serde(default)]
    candidate_links: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Mail {
    recipient_bot_id: String,
    idempotency_key: String,
    title: String,
    summary: String,
    kind: MailKind,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HostRequest {
    operation: String,
    #[serde(default = "empty_arguments")]
    arguments: Value,
}

pub(super) fn empty_arguments() -> Value {
    json!({})
}

fn decode<T: DeserializeOwned>(value: Value) -> Result<T, ControlError> {
    serde_json::from_value(value).map_err(|_| ControlError::InvalidArguments)
}

fn valid_text(s: &str, limit: usize) -> bool {
    !s.trim().is_empty() && s.len() <= limit && !s.contains('\0')
}

/// Validates syntactic safety for `workspace_read`, `workspace_list`,
/// `workspace_search`, and `readonly_exec` `cwd`. Allows normalized relative
/// `../` sibling traversal, `.env.example` templates, and absolute paths so the
/// authoritative host `verified_read_roots` check decides scope; still rejects
/// control chars, backslashes, colons, empty middle segments, and sensitive
/// names (`.env`, `.ssh`, `.git/config`, etc.).
fn valid_control_read_path(path: &str, action: peer_policy::PathAction) -> bool {
    if !valid_text(path, 2048)
        || path.contains(['\\', ':'])
        || path.chars().any(char::is_control)
        || path.starts_with("//")
        || path.starts_with("~/")
    {
        return false;
    }
    let trimmed = path.strip_prefix('/').unwrap_or(path);
    if trimmed.is_empty() {
        return path == "/";
    }
    if trimmed.split('/').any(str::is_empty) {
        return false;
    }
    // Defer managed worktree paths (`<data_home>/goal-plans/worktrees/...`) to
    // the authoritative host `verified_read_roots` check in `external_control`.
    let is_managed_wt_candidate = path.contains("goal-plans/worktrees/");
    if !is_managed_wt_candidate && !action.classify(std::path::Path::new(path)).is_allowed() {
        return false;
    }
    true
}

fn memory_scope(
    scope: &McpScopeSpec,
    domain: MemoryDomain,
) -> Result<MemoryScopeKey, ControlError> {
    match domain {
        MemoryDomain::Project => {
            MemoryScopeKey::project(&scope.workspace_id).map_err(|_| ControlError::ResourceDenied)
        }
        MemoryDomain::Global if scope.allow_global_memory => Ok(MemoryScopeKey::global()),
        MemoryDomain::Global => Err(ControlError::ResourceDenied),
    }
}

fn link_valid(link: &str) -> bool {
    link.len() <= 2048
        && reqwest::Url::parse(link).is_ok_and(|url| {
            matches!(url.scheme(), "https" | "http")
                && url.host_str().is_some()
                && url.username().is_empty()
                && url.password().is_none()
                && !url.query_pairs().any(|(name, _)| {
                    let name = name.to_ascii_lowercase();
                    name.contains("token")
                        || name.contains("secret")
                        || name.contains("signature")
                        || matches!(name.as_str(), "key" | "auth" | "password" | "code")
                })
        })
}

fn requests_authority(value: &Value) -> bool {
    match value {
        Value::Object(fields) => fields.iter().any(|(name, value)| {
            let normalized = name
                .chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .collect::<String>()
                .to_ascii_lowercase();
            matches!(
                normalized.as_str(),
                "userapproved"
                    | "approved"
                    | "approval"
                    | "approvalreceipt"
                    | "permissiongrant"
                    | "permissiontier"
                    | "bypasspermissions"
                    | "vaultkey"
                    | "credentialkey"
                    | "grant"
                    | "allowalways"
                    | "allowonce"
                    | "targetid"
                    | "workspaceid"
                    | "matterid"
                    | "runid"
                    | "attemptid"
                    | "botid"
                    | "instanceid"
                    | "source"
                    | "soulpath"
                    | "memorypath"
                    | "filewrite"
            ) || requests_authority(value)
        }),
        Value::Array(values) => values.iter().any(requests_authority),
        _ => false,
    }
}

fn optional_text(input: &Value, key: &str, limit: usize) -> Result<Option<String>, ControlError> {
    match input.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) if valid_text(value, limit) => Ok(Some(value.clone())),
        Some(_) => Err(ControlError::InvalidArguments),
    }
}

fn uuid_like(value: &str) -> bool {
    let mut parts = value.split('-');
    let widths = [8, 4, 4, 4, 12];
    widths.into_iter().all(|width| {
        parts.next().is_some_and(|part| {
            part.len() == width && part.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
    }) && parts.next().is_none()
}

fn create_shape(input: &Value) -> bool {
    let mode = input["mode"].as_str();
    let folder = input.get("folderPath");
    let name_ok = input
        .get("displayName")
        .is_none_or(|name| name.as_str().is_some_and(|name| valid_text(name, 40)));
    let avatar_ok = input.get("avatar").is_none_or(Value::is_object);
    let keys_ok = input.as_object().is_some_and(|fields| {
        fields.keys().all(|key| {
            matches!(
                key.as_str(),
                "mode" | "folderPath" | "displayName" | "avatar"
            )
        })
    });
    keys_ok
        && name_ok
        && avatar_ok
        && match (mode, folder) {
            (Some("bind"), Some(Value::String(path))) => {
                valid_text(path, 4096) && !path.contains('\0')
            }
            (Some("managed"), None) => true,
            _ => false,
        }
}

fn bound_matter(scope: &McpScopeSpec) -> Result<String, ControlError> {
    scope
        .matter_id
        .clone()
        .filter(|id| !id.is_empty())
        .ok_or(ControlError::ResourceDenied)
}

fn direct_matter_id(scope: &McpScopeSpec, input: &Value) -> Result<String, ControlError> {
    if let Some(raw) = optional_text(input, "matter_id", 128)? {
        Ok(raw)
    } else {
        bound_matter(scope).map_err(|_| ControlError::InvalidArguments)
    }
}

fn decode_string_list(
    input: &Value,
    key: &str,
    max_items: usize,
    max_len: usize,
) -> Result<Vec<String>, ControlError> {
    match input.get(key) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) if items.len() <= max_items => items
            .iter()
            .map(|item| {
                item.as_str()
                    .filter(|text| valid_text(text, max_len))
                    .map(str::to_owned)
                    .ok_or(ControlError::InvalidArguments)
            })
            .collect(),
        Some(_) => Err(ControlError::InvalidArguments),
    }
}

pub(super) fn decode_runtime_spec(
    input: &Value,
    key: &str,
) -> Result<Option<WorkerRuntimeSpec>, ControlError> {
    let Some(raw) = input.get(key).filter(|value| !value.is_null()) else {
        return Ok(None);
    };
    let Some(fields) = raw.as_object() else {
        return Err(ControlError::InvalidArguments);
    };
    if fields.keys().any(|field| {
        !matches!(
            field.as_str(),
            "instance_id" | "instanceId" | "model" | "effort"
        )
    }) {
        return Err(ControlError::InvalidArguments);
    }
    if fields.contains_key("instance_id")
        && fields.contains_key("instanceId")
        && raw["instance_id"] != raw["instanceId"]
    {
        return Err(ControlError::InvalidArguments);
    }
    let key = if fields.contains_key("instance_id") {
        "instance_id"
    } else {
        "instanceId"
    };
    let Some(instance_id) = optional_text(raw, key, 64)? else {
        return Err(ControlError::InvalidArguments);
    };
    let model = optional_text(raw, "model", 256)?;
    let effort = optional_text(raw, "effort", 256)?;
    Ok(Some(WorkerRuntimeSpec {
        instance_id,
        model,
        effort,
    }))
}

fn check_allowed_keys(input: &Value, allowed: &[&str]) -> Result<(), ControlError> {
    let Some(fields) = input.as_object() else {
        return Err(ControlError::InvalidArguments);
    };
    if fields.keys().any(|key| !allowed.contains(&key.as_str())) {
        return Err(ControlError::InvalidArguments);
    }
    Ok(())
}

fn mail_call(
    scope: &McpScopeSpec,
    settings: &MailScope,
    input: Mail,
) -> Result<ControlCall, ControlError> {
    if input.recipient_bot_id == scope.bot_id {
        return Err(ControlError::MailLoop);
    }
    if !settings
        .allowed_recipients
        .contains(&input.recipient_bot_id)
    {
        return Err(ControlError::ResourceDenied);
    }
    let next_hop = settings
        .parent_delivery_id
        .as_ref()
        .map_or(0, |_| settings.hop_count.saturating_add(1));
    bot_bus::validate_hops(next_hop, settings.max_hops).map_err(|_| ControlError::MailLoop)?;
    let mut title = input.title;
    bot_bus::clean_title(&mut title).map_err(|_| ControlError::InvalidArguments)?;
    if input.kind == MailKind::Reply
        || !valid_text(&input.summary, 2048)
        || !bot_bus::valid_key(&input.idempotency_key)
    {
        return Err(ControlError::InvalidArguments);
    }
    Ok(ControlCall::InterBotMail {
        recipient_bot_id: input.recipient_bot_id,
        idempotency_key: input.idempotency_key,
        title,
        summary: input.summary,
        kind: input.kind,
        parent_delivery_id: settings.parent_delivery_id.clone(),
        source: MemorySourceOrigin::InterBotMail,
    })
}

// Convert MCP spellings to the existing host DTO before validation. Never
// choose silently between conflicting legacy and canonical values.
fn host_fields(value: &mut Value, pairs: &[(&str, &str)]) -> Result<(), ControlError> {
    let fields = value
        .as_object_mut()
        .ok_or(ControlError::InvalidArguments)?;
    for &(snake, camel) in pairs {
        if let Some(v) = fields.remove(snake) {
            if fields.get(camel).is_some_and(|old| *old != v) {
                return Err(ControlError::InvalidArguments);
            }
            fields.insert(camel.into(), v);
        }
    }
    Ok(())
}

pub(super) fn call(
    tool: ControlTool,
    scope: &McpScopeSpec,
    mut input: Value,
) -> Result<ControlCall, ControlError> {
    Ok(match tool {
        ControlTool::MatterCreate
        | ControlTool::MatterAsk
        | ControlTool::MatterCiteReply
        | ControlTool::WorkerList
        | ControlTool::WorkerShow
        | ControlTool::WorkerRead
        | ControlTool::BotRosterList
        | ControlTool::GroupList
        | ControlTool::GroupRead
        | ControlTool::GroupCreate
        | ControlTool::GroupSend
        | ControlTool::BotRosterUpsert
        | ControlTool::BotRosterRemove
        | ControlTool::WorkerStart
        | ControlTool::WorkerSend
        | ControlTool::WorkerStop
        | ControlTool::WorkerAbandon
        | ControlTool::WorktreeList
        | ControlTool::WorktreeShow
        | ControlTool::WorktreePs
        | ControlTool::WorktreePorts
        | ControlTool::WorktreeRefAdd
        | ControlTool::WorktreeRefRm
        | ControlTool::WorktreeCleanupPreview
        | ControlTool::WorktreeCleanupRun
        | ControlTool::WaitList
        | ControlTool::WaitShow
        | ControlTool::WaitCancel
        | ControlTool::WaitCreate
        | ControlTool::MailInbox
        | ControlTool::MailReply
        | ControlTool::BusListBots
        | ControlTool::MailSend
        | ControlTool::MatterSpecWrite
        | ControlTool::WorktreeHandoffResolve
        | ControlTool::HostLeaseRequest
        | ControlTool::HostLeaseRelease
        | ControlTool::HostLeaseStatus
        | ControlTool::BusBroadcast
        | ControlTool::ProjectSearch => {
            if matches!(tool, ControlTool::MatterAsk | ControlTool::MatterCiteReply)
                && !matches!(scope.role, crate::harness::HarnessRole::Direct)
            {
                return Err(ControlError::ToolNotAllowed);
            }
            tool.validate_orchestration(&input)?;
            if tool == ControlTool::BusBroadcast {
                let mail = scope.mail.as_ref().ok_or(ControlError::ToolNotAllowed)?;
                if mail.parent_delivery_id.is_some() {
                    bot_bus::validate_hops(mail.hop_count.saturating_add(1), mail.max_hops)
                        .map_err(|_| ControlError::MailLoop)?;
                }
            }
            if tool == ControlTool::MailSend {
                let to = input["to_bot_id"]
                    .as_str()
                    .ok_or(ControlError::InvalidArguments)?;
                let sender = &scope.bot_id;
                let scope = scope.mail.as_ref().ok_or(ControlError::ToolNotAllowed)?;
                // Hide recipients outside this frozen mount. The bus rechecks
                // live visibility and mutes before committing a delivery.
                if to != sender && !scope.allowed_recipients.contains(to) {
                    return Err(ControlError::NotFound);
                }
                if scope.parent_delivery_id.is_some() {
                    bot_bus::validate_hops(scope.hop_count.saturating_add(1), scope.max_hops)
                        .map_err(|_| ControlError::MailLoop)?;
                }
                if let Some(parent) = &scope.parent_delivery_id {
                    if input.get("reply_to").is_some_and(|v| v != parent) {
                        return Err(ControlError::InvalidArguments);
                    }
                    input["reply_to"] = json!(parent);
                }
            }
            if matches!(
                tool,
                ControlTool::MatterAsk
                    | ControlTool::MatterCiteReply
                    | ControlTool::MatterSpecWrite
                    | ControlTool::WorktreeHandoffResolve
            ) && scope
                .matter_id
                .as_deref()
                .is_some_and(|id| input["matter_id"] != id)
            {
                return Err(ControlError::InvalidArguments);
            }
            ControlCall::Orchestration {
                tool,
                arguments: input,
            }
        }
        ControlTool::WorkspaceRead => {
            check_allowed_keys(&input, &["path", "start_line", "end_line"])?;
            let path = input["path"]
                .as_str()
                .ok_or(ControlError::InvalidArguments)?;
            let line = |key| {
                input
                    .get(key)
                    .map(|value| {
                        value
                            .as_u64()
                            .filter(|line| *line > 0)
                            .ok_or(ControlError::InvalidArguments)
                    })
                    .transpose()
            };
            let start_line = line("start_line")?;
            let end_line = line("end_line")?;
            if start_line
                .zip(end_line)
                .is_some_and(|(start, end)| end < start)
            {
                return Err(ControlError::InvalidArguments);
            }
            if !valid_control_read_path(path, peer_policy::PathAction::Contents) {
                return Err(ControlError::ResourceDenied);
            }
            ControlCall::WorkspaceRead {
                path: path.to_owned(),
                start_line,
                end_line,
            }
        }
        ControlTool::WorkspaceList => {
            check_allowed_keys(&input, &["path"])?;
            let path = match input.get("path") {
                None => ".",
                Some(v) => v.as_str().ok_or(ControlError::InvalidArguments)?,
            };
            if !valid_control_read_path(path, peer_policy::PathAction::Metadata) {
                return Err(ControlError::ResourceDenied);
            }
            ControlCall::WorkspaceList {
                path: path.to_owned(),
            }
        }
        ControlTool::WorkspaceSearch => {
            check_allowed_keys(&input, &["path", "query", "case_sensitive", "max_results"])?;
            let path = match input.get("path") {
                None => ".",
                Some(v) => v.as_str().ok_or(ControlError::InvalidArguments)?,
            };
            if !valid_control_read_path(path, peer_policy::PathAction::Contents) {
                return Err(ControlError::ResourceDenied);
            }
            let query = input["query"]
                .as_str()
                .filter(|q| valid_text(q, 512))
                .ok_or(ControlError::InvalidArguments)?;
            let case_sensitive = match input.get("case_sensitive") {
                None => None,
                Some(v) => Some(v.as_bool().ok_or(ControlError::InvalidArguments)?),
            };
            let max_results = match input.get("max_results") {
                None => None,
                Some(v) => Some(
                    v.as_u64()
                        .filter(|n| (1..=200).contains(n))
                        .ok_or(ControlError::InvalidArguments)?,
                ),
            };
            ControlCall::WorkspaceSearch {
                path: path.to_owned(),
                query: query.to_owned(),
                case_sensitive,
                max_results,
            }
        }
        ControlTool::GitQuery => {
            check_allowed_keys(
                &input,
                &[
                    "path",
                    "operation",
                    "limit",
                    "rev",
                    "base_rev",
                    "target_rev",
                    "mode",
                    "subpath",
                    "recursive",
                    "start_line",
                    "end_line",
                    "paths",
                    "stat_only",
                    "pattern",
                    "globs",
                    "ignore_case",
                ],
            )?;
            let mut normalized = input.clone();
            if !normalized.get("path").is_some_and(|v| !v.is_null()) {
                normalized["path"] = json!(".");
            }
            crate::git_read::input(&normalized).map_err(|err| {
                if err.code == "protected_tool_target_denied" {
                    ControlError::ResourceDenied
                } else {
                    ControlError::InvalidArguments
                }
            })?;
            ControlCall::GitQuery {
                arguments: normalized,
            }
        }
        ControlTool::ReadOnlyExec => {
            check_allowed_keys(&input, &["command", "cwd"])?;
            let command = input["command"]
                .as_str()
                .filter(|c| valid_text(c, 4096))
                .ok_or(ControlError::InvalidArguments)?;
            let cwd = match input.get("cwd") {
                None => None,
                Some(v) => {
                    let s = v.as_str().ok_or(ControlError::InvalidArguments)?;
                    if !valid_control_read_path(s, peer_policy::PathAction::Contents) {
                        return Err(ControlError::ResourceDenied);
                    }
                    Some(s.to_owned())
                }
            };
            ControlCall::ReadOnlyExec {
                command: command.to_owned(),
                cwd,
            }
        }
        ControlTool::MemoryRead => {
            let req: MemoryRead = decode(input)?;
            if !valid_text(&req.query, 2048) {
                return Err(ControlError::InvalidArguments);
            }
            ControlCall::MemoryRead {
                scope: memory_scope(scope, req.domain)?,
                query: req.query,
            }
        }
        ControlTool::MemoryPropose => {
            let req: MemoryProposal = decode(input)?;
            if !valid_text(&req.candidate, 8192) {
                return Err(ControlError::InvalidArguments);
            }
            ControlCall::MemoryProposal {
                scope: memory_scope(scope, req.domain)?,
                candidate: req.candidate,
                source: ExternalMemorySource::UntrustedExternalAgent {
                    instance_id: scope.instance_id.clone(),
                    run_id: scope.run_id.clone(),
                },
            }
        }
        ControlTool::MatterUpdate => {
            let req: MatterProgress = decode(input)?;
            if scope.matter_id.as_deref() != Some(&req.matter_id) {
                return Err(ControlError::ResourceDenied);
            }
            if req.summary.as_ref().is_some_and(|s| !valid_text(s, 2048))
                || req.candidate_links.len() > 8
                || !req.candidate_links.iter().all(|s| link_valid(s))
                || (req.summary.is_none() && req.candidate_links.is_empty())
            {
                return Err(ControlError::InvalidArguments);
            }
            ControlCall::MatterProgress {
                matter_id: req.matter_id,
                summary: req.summary,
                candidate_links: req.candidate_links,
            }
        }
        ControlTool::InterBotMail => {
            let req = decode(input)?;
            mail_call(
                scope,
                scope.mail.as_ref().ok_or(ControlError::ResourceDenied)?,
                req,
            )?
        }
        ControlTool::MatterList => {
            if !matches!(scope.role, HarnessRole::Direct) && scope.matter_id.is_none() {
                return Err(ControlError::ToolNotAllowed);
            }
            check_allowed_keys(&input, &["include_closed", "limit"])?;
            let include_closed = match input.get("include_closed") {
                None | Some(Value::Null) => false,
                Some(Value::Bool(flag)) => *flag,
                Some(_) => return Err(ControlError::InvalidArguments),
            };
            let limit = input
                .get("limit")
                .map(|value| {
                    value
                        .as_u64()
                        .filter(|limit| (1..=50).contains(limit))
                        .map(|limit| limit as u32)
                        .ok_or(ControlError::InvalidArguments)
                })
                .transpose()?
                .unwrap_or(20);
            ControlCall::MatterList {
                include_closed,
                limit,
            }
        }
        ControlTool::MatterRead => {
            if let Some(artifact) = input.as_object_mut().and_then(|o| o.remove("artifact")) {
                let key = match artifact.as_str() {
                    Some("spec") => "include_spec",
                    Some("report") => "include_report",
                    _ => return Err(ControlError::InvalidArguments),
                };
                if input.get(key).is_some_and(|v| v != true) {
                    return Err(ControlError::InvalidArguments);
                }
                input[key] = true.into();
            }
            check_allowed_keys(
                &input,
                &[
                    "matter_id",
                    "after_seq",
                    "limit",
                    "include_report",
                    "include_spec",
                    "report_offset",
                    "spec_offset",
                ],
            )?;
            let include = |key| match input.get(key) {
                None => Ok(false),
                Some(Value::Bool(flag)) => Ok(*flag),
                Some(_) => Err(ControlError::InvalidArguments),
            };
            let offset = |key| match input.get(key) {
                None => Ok(0),
                Some(value) => value.as_u64().ok_or(ControlError::InvalidArguments),
            };
            let (matter_id, run_id) = if matches!(scope.role, HarnessRole::Direct) {
                (direct_matter_id(scope, &input)?, None)
            } else if let Some(explicit) = optional_text(&input, "matter_id", 128)? {
                let bound = bound_matter(scope)?;
                if explicit == bound {
                    (bound, Some(scope.run_id.clone()))
                } else {
                    (explicit, None)
                }
            } else {
                (bound_matter(scope)?, Some(scope.run_id.clone()))
            };
            let after_seq = match input.get("after_seq") {
                None | Some(Value::Null) => 0,
                Some(value) => value
                    .as_i64()
                    .filter(|seq| *seq >= 0)
                    .ok_or(ControlError::InvalidArguments)?,
            };
            let limit = match input.get("limit") {
                None | Some(Value::Null) => 50,
                Some(value) => value
                    .as_u64()
                    .filter(|limit| (1..=200).contains(limit))
                    .map(|limit| limit as u32)
                    .ok_or(ControlError::InvalidArguments)?,
            };
            ControlCall::MatterRead {
                matter_id,
                run_id,
                after_seq,
                limit,
                include_report: include("include_report")?,
                include_spec: include("include_spec")?,
                report_offset: offset("report_offset")?,
                spec_offset: offset("spec_offset")?,
            }
        }
        ControlTool::MatterDiagnostics => {
            check_allowed_keys(&input, &["matter_id", "run_id", "limit"])?;
            let matter_id = match input.get("matter_id") {
                None | Some(Value::Null) => None,
                Some(Value::String(raw)) => {
                    let trimmed = raw.trim();
                    if trimmed.is_empty() || trimmed.len() > 128 {
                        return Err(ControlError::InvalidArguments);
                    }
                    Some(trimmed.to_owned())
                }
                Some(_) => return Err(ControlError::InvalidArguments),
            };
            let run_id = match input.get("run_id") {
                None | Some(Value::Null) => None,
                Some(Value::String(raw)) => {
                    let trimmed = raw.trim();
                    if trimmed.is_empty() || trimmed.len() > 128 {
                        return Err(ControlError::InvalidArguments);
                    }
                    Some(trimmed.to_owned())
                }
                Some(_) => return Err(ControlError::InvalidArguments),
            };
            let limit = match input.get("limit") {
                None | Some(Value::Null) => 20,
                Some(value) => value
                    .as_u64()
                    .filter(|n| (1..=50).contains(n))
                    .map(|n| n as u32)
                    .ok_or(ControlError::InvalidArguments)?,
            };
            ControlCall::MatterDiagnostics {
                matter_id,
                run_id,
                limit,
            }
        }
        ControlTool::MatterDispatch => {
            if !matches!(scope.role, HarnessRole::Direct) {
                return Err(ControlError::ToolNotAllowed);
            }
            check_allowed_keys(
                &input,
                &[
                    "operation_id",
                    "title",
                    "worker_title",
                    "goal",
                    "done_means",
                    "spec_body",
                    "constraints",
                    "instruction",
                    "parallel_split",
                    "subgoal_id",
                    "task_kind",
                    "access_mode",
                    "workspace_binding",
                    "delivery_contract",
                    "workspace_mode",
                    "isolation",
                    "target_repo",
                    "base_ref",
                    "base_sha",
                    "profile",
                    "runtime_spec",
                ],
            )?;
            let operation_id = optional_text(&input, "operation_id", 160)?
                .ok_or(ControlError::InvalidArguments)?;
            let title =
                optional_text(&input, "title", 240)?.ok_or(ControlError::InvalidArguments)?;
            let worker_title = optional_text(&input, "worker_title", 120)?;
            let goal =
                optional_text(&input, "goal", 4000)?.ok_or(ControlError::InvalidArguments)?;
            let spec_body =
                optional_text(&input, "spec_body", 32768)?.ok_or(ControlError::InvalidArguments)?;
            let done_means = match input.get("done_means") {
                Some(Value::String(text)) if valid_text(text, 2000) => vec![text.clone()],
                Some(Value::Array(_)) => {
                    let list = decode_string_list(&input, "done_means", 16, 500)?;
                    if list.is_empty() {
                        return Err(ControlError::InvalidArguments);
                    }
                    list
                }
                _ => return Err(ControlError::InvalidArguments),
            };
            let constraints = decode_string_list(&input, "constraints", 16, 500)?;
            let instruction = optional_text(&input, "instruction", 8192)?;
            let workspace_mode = optional_text(&input, "workspace_mode", 32)?;
            if let Some(mode) = workspace_mode.as_deref()
                && !matches!(
                    mode,
                    "worktree" | "git_worktree" | "in_place" | "shared_workspace" | "read_only"
                )
            {
                return Err(ControlError::InvalidArguments);
            }
            let isolation = optional_text(&input, "isolation", 32)?;
            if let Some(mode) = isolation.as_deref()
                && !matches!(
                    mode,
                    "auto"
                        | "none"
                        | "in_place"
                        | "worktree"
                        | "git_worktree"
                        | "shared_workspace"
                        | "read_only"
                )
            {
                return Err(ControlError::InvalidArguments);
            }
            let task_kind = input
                .get("task_kind")
                .cloned()
                .map(serde_json::from_value)
                .transpose()
                .map_err(|_| ControlError::InvalidArguments)?;
            let access_mode = input
                .get("access_mode")
                .cloned()
                .map(serde_json::from_value)
                .transpose()
                .map_err(|_| ControlError::InvalidArguments)?;
            let workspace_binding = input
                .get("workspace_binding")
                .cloned()
                .map(serde_json::from_value)
                .transpose()
                .map_err(|_| ControlError::InvalidArguments)?;
            let target_repo = optional_text(&input, "target_repo", 512)?;
            let base_ref = optional_text(&input, "base_ref", 256)?;
            let base_sha = optional_text(&input, "base_sha", 64)?;
            let runtime_spec = decode_runtime_spec(&input, "runtime_spec")?;
            let profile = optional_text(&input, "profile", 48)?;
            if profile.as_deref().is_some_and(|s| {
                runtime_spec.is_some() || !peer_protocol::subagent_roster::valid_id(s)
            }) {
                return Err(ControlError::InvalidArguments);
            }

            ControlCall::MatterDispatch {
                operation_id,
                title,
                worker_title,
                goal,
                done_means,
                spec_body,
                constraints,
                instruction,
                parallel_split: input
                    .get("parallel_split")
                    .map(|v| v.as_bool().ok_or(ControlError::InvalidArguments))
                    .transpose()?,
                subgoal_id: optional_text(&input, "subgoal_id", 160)?,
                task_kind,
                access_mode,
                workspace_binding,
                delivery_contract: input
                    .get("delivery_contract")
                    .cloned()
                    .map(serde_json::from_value)
                    .transpose()
                    .map_err(|_| ControlError::InvalidArguments)?,
                workspace_mode,
                isolation,
                target_repo,
                base_ref,
                base_sha,
                profile,
                runtime_spec,
            }
        }
        ControlTool::MatterPost => {
            let body =
                optional_text(&input, "body", 8192)?.ok_or(ControlError::InvalidArguments)?;
            let operation_id = optional_text(&input, "operation_id", 160)?
                .ok_or(ControlError::InvalidArguments)?;
            let kind = optional_text(&input, "kind", 32)?.ok_or(ControlError::InvalidArguments)?;
            if matches!(scope.role, HarnessRole::Direct) {
                check_allowed_keys(
                    &input,
                    &[
                        "matter_id",
                        "kind",
                        "body",
                        "operation_id",
                        "expected_revision",
                        "detail_markdown",
                        "blocking",
                        "reply_to",
                        "must_fix",
                        "options",
                        "recommended",
                    ],
                )?;
                if !matches!(
                    kind.as_str(),
                    "progress" | "reply" | "needs_you" | "revision_request"
                ) {
                    return Err(ControlError::InvalidArguments);
                }
                let matter_id = direct_matter_id(scope, &input)?;
                let expected_revision = match input.get("expected_revision") {
                    None | Some(Value::Null) => None,
                    Some(value) => Some(
                        value
                            .as_u64()
                            .filter(|rev| *rev >= 1)
                            .ok_or(ControlError::InvalidArguments)?,
                    ),
                };
                let detail_markdown = optional_text(&input, "detail_markdown", 16384)?;
                let blocking = match input.get("blocking") {
                    None | Some(Value::Null) => None,
                    Some(Value::Bool(flag)) => Some(*flag),
                    Some(_) => return Err(ControlError::InvalidArguments),
                };
                let reply_to = optional_text(&input, "reply_to", 160)?;
                let must_fix = decode_string_list(&input, "must_fix", 16, 500)?;
                let options = decode_string_list(&input, "options", 8, 160)?;
                let recommended = optional_text(&input, "recommended", 160)?;
                if kind != "needs_you" && (!options.is_empty() || recommended.is_some()) {
                    return Err(ControlError::InvalidArguments);
                }
                ControlCall::MatterPost {
                    matter_id,
                    run_id: None,
                    kind,
                    body,
                    operation_id,
                    expected_revision,
                    detail_markdown,
                    blocking,
                    reply_to,
                    must_fix,
                    options,
                    recommended,
                }
            } else {
                check_allowed_keys(
                    &input,
                    &["matter_id", "kind", "body", "operation_id", "blocking"],
                )?;
                let matter_id = bound_matter(scope)?;
                if !matches!(kind.as_str(), "progress" | "question") {
                    return Err(ControlError::InvalidArguments);
                }
                let blocking = match input.get("blocking") {
                    None | Some(Value::Null) => None,
                    Some(Value::Bool(flag)) if kind == "question" => Some(*flag),
                    Some(_) => return Err(ControlError::InvalidArguments),
                };
                ControlCall::MatterPost {
                    matter_id,
                    run_id: Some(scope.run_id.clone()),
                    kind,
                    body,
                    operation_id,
                    expected_revision: None,
                    detail_markdown: None,
                    blocking,
                    reply_to: None,
                    must_fix: Vec::new(),
                    options: Vec::new(),
                    recommended: None,
                }
            }
        }
        ControlTool::MatterSubmit => {
            check_allowed_keys(
                &input,
                &[
                    "matter_id",
                    "short_summary",
                    "report_body",
                    "operation_id",
                    "allow_uncommitted",
                ],
            )?;
            let matter_id = bound_matter(scope)?;
            let short_summary = input["short_summary"].as_str().unwrap_or("");
            let operation_id = input["operation_id"].as_str().unwrap_or("");
            if !valid_text(short_summary, 1000) || !valid_text(operation_id, 160) {
                return Err(ControlError::InvalidArguments);
            }
            let allow_uncommitted = match input.get("allow_uncommitted") {
                None | Some(Value::Null) => false,
                Some(Value::Bool(v)) => *v,
                Some(_) => return Err(ControlError::InvalidArguments),
            };
            ControlCall::MatterSubmit {
                matter_id,
                run_id: scope.run_id.clone(),
                short_summary: short_summary.to_owned(),
                report_body: input["report_body"].as_str().map(str::to_owned),
                operation_id: operation_id.to_owned(),
                allow_uncommitted,
            }
        }
        ControlTool::CommitTaskChanges => {
            if matches!(scope.role, HarnessRole::Direct)
                || scope.matter_id.is_none()
                || scope.permission_tier
                    == peer_protocol::runtime_manifest::RuntimePermissionLevel::Readonly
            {
                return Err(ControlError::ToolNotAllowed);
            }
            check_allowed_keys(&input, &["paths", "all", "message"])?;
            let all = match input.get("all") {
                None | Some(Value::Null) => false,
                Some(Value::Bool(v)) => *v,
                Some(_) => return Err(ControlError::InvalidArguments),
            };
            let paths = match input.get("paths") {
                None | Some(Value::Null) if all => Vec::new(),
                Some(Value::Array(items)) if !items.is_empty() && items.len() <= 32 => items
                    .iter()
                    .map(|item| {
                        item.as_str()
                            .filter(|p| !p.is_empty() && p.len() <= 1024 && !p.contains('\0'))
                            .map(str::to_owned)
                            .ok_or(ControlError::InvalidArguments)
                    })
                    .collect::<Result<Vec<_>, _>>()?,
                _ => return Err(ControlError::InvalidArguments),
            };
            let message = input["message"]
                .as_str()
                .filter(|m| !m.trim().is_empty() && m.len() <= 1024 && !m.contains('\0'))
                .ok_or(ControlError::InvalidArguments)?
                .to_owned();
            ControlCall::CommitTaskChanges {
                paths,
                all,
                message,
            }
        }
        ControlTool::MatterCancel => {
            if !matches!(scope.role, HarnessRole::Direct) {
                return Err(ControlError::ToolNotAllowed);
            }
            check_allowed_keys(
                &input,
                &[
                    "matter_id",
                    "operation_id",
                    "reason",
                    "scope",
                    "expected_revision",
                    "cleanup_worktree",
                    "force",
                ],
            )?;
            let matter_id = direct_matter_id(scope, &input)?;
            let operation_id = optional_text(&input, "operation_id", 160)?
                .ok_or(ControlError::InvalidArguments)?;
            let reason =
                optional_text(&input, "reason", 2000)?.ok_or(ControlError::InvalidArguments)?;
            let cancel_scope =
                optional_text(&input, "scope", 32)?.unwrap_or_else(|| "matter".to_owned());
            if !matches!(cancel_scope.as_str(), "matter" | "run_only") {
                return Err(ControlError::InvalidArguments);
            }
            let expected_revision = match input.get("expected_revision") {
                None | Some(Value::Null) => None,
                Some(value) => Some(
                    value
                        .as_u64()
                        .filter(|rev| *rev >= 1)
                        .ok_or(ControlError::InvalidArguments)?,
                ),
            };
            let cleanup_worktree = match input.get("cleanup_worktree") {
                None | Some(Value::Null) => false,
                Some(Value::Bool(flag)) => *flag,
                Some(_) => return Err(ControlError::InvalidArguments),
            };
            let force = match input.get("force") {
                None => false,
                Some(Value::Bool(flag)) => *flag,
                Some(_) => return Err(ControlError::InvalidArguments),
            };
            if force && (!cleanup_worktree || cancel_scope != "matter") {
                return Err(ControlError::InvalidArguments);
            }
            ControlCall::MatterCancel {
                matter_id,
                operation_id,
                reason,
                scope: cancel_scope,
                expected_revision,
                cleanup_worktree,
                force,
            }
        }
        ControlTool::MatterResolve => {
            if !matches!(scope.role, HarnessRole::Direct) {
                return Err(ControlError::ToolNotAllowed);
            }
            check_allowed_keys(
                &input,
                &[
                    "matter_id",
                    "operation_id",
                    "expected_revision",
                    "outcome",
                    "summary",
                    "cleanup_worktree",
                    "run_id",
                    "follow_up_epoch",
                    "brief_revision",
                    "result_revision",
                    "evidence_refs",
                    "verified_criteria",
                ],
            )?;
            let matter_id = direct_matter_id(scope, &input)?;
            let operation_id = optional_text(&input, "operation_id", 160)?
                .ok_or(ControlError::InvalidArguments)?;
            let expected_revision = input
                .get("expected_revision")
                .and_then(Value::as_u64)
                .filter(|rev| *rev >= 1)
                .ok_or(ControlError::InvalidArguments)?;
            let outcome =
                optional_text(&input, "outcome", 32)?.ok_or(ControlError::InvalidArguments)?;
            if !matches!(outcome.as_str(), "done" | "cancelled") {
                return Err(ControlError::InvalidArguments);
            }
            let summary =
                optional_text(&input, "summary", 4000)?.ok_or(ControlError::InvalidArguments)?;
            let cleanup_worktree = match input.get("cleanup_worktree") {
                None | Some(Value::Null) => false,
                Some(Value::Bool(flag)) => *flag,
                Some(_) => return Err(ControlError::InvalidArguments),
            };
            let mut candidate = serde_json::Map::new();
            for (wire, core, max) in [
                ("run_id", "runId", 128),
                ("result_revision", "resultRevision", 160),
            ] {
                if let Some(text) = optional_text(&input, wire, max)? {
                    candidate.insert(core.to_owned(), json!(text));
                }
            }
            for (wire, core, min) in [
                ("follow_up_epoch", "followUpEpoch", 0),
                ("brief_revision", "briefRevision", 1),
            ] {
                if let Some(value) = input.get(wire) {
                    let number = value
                        .as_u64()
                        .filter(|number| *number >= min)
                        .ok_or(ControlError::InvalidArguments)?;
                    candidate.insert(core.to_owned(), json!(number));
                }
            }
            if input.get("evidence_refs").is_some() {
                candidate.insert(
                    "evidenceRefs".into(),
                    json!(decode_string_list(&input, "evidence_refs", 100, 240)?),
                );
            }
            if let Some(criteria) = input.get_mut("verified_criteria") {
                for row in criteria
                    .as_array_mut()
                    .ok_or(ControlError::InvalidArguments)?
                {
                    host_fields(
                        row,
                        &[
                            ("criterion_id", "criterionId"),
                            ("evidence_refs", "evidenceRefs"),
                            ("waiver_receipt_ref", "waiverReceiptRef"),
                        ],
                    )?;
                }
                let criteria: Vec<peer_protocol::project_matter::MatterCriterionReview> =
                    serde_json::from_value(criteria.clone())
                        .map_err(|_| ControlError::InvalidArguments)?;
                if criteria.len() > 16 {
                    return Err(ControlError::InvalidArguments);
                }
                candidate.insert("verifiedCriteria".into(), json!(criteria));
            }
            ControlCall::MatterResolve {
                matter_id,
                operation_id,
                expected_revision,
                outcome,
                summary,
                cleanup_worktree,
                candidate,
            }
        }
        ControlTool::MatterHandoffRun => {
            if !matches!(scope.role, HarnessRole::Direct) {
                return Err(ControlError::ToolNotAllowed);
            }
            check_allowed_keys(
                &input,
                &[
                    "matter_id",
                    "operation_id",
                    "worker_title",
                    "title",
                    "brief",
                    "delivery_contract",
                    "upgrade_to_write",
                    "target_runtime",
                ],
            )?;
            let matter_id = direct_matter_id(scope, &input)?;
            let operation_id = optional_text(&input, "operation_id", 160)?
                .ok_or(ControlError::InvalidArguments)?;
            let worker_title = match optional_text(&input, "worker_title", 120)? {
                Some(wt) => Some(wt),
                None => optional_text(&input, "title", 120)?,
            };
            let brief =
                optional_text(&input, "brief", 3500)?.ok_or(ControlError::InvalidArguments)?;
            let upgrade_to_write = input
                .get("upgrade_to_write")
                .map(|v| {
                    if !v.is_object() {
                        return Err(ControlError::InvalidArguments);
                    }
                    check_allowed_keys(
                        v,
                        &["workspace_binding", "isolation", "target_repo", "base_ref"],
                    )?;
                    let mut request = json!({});
                    for (name, key, limit) in [
                        ("workspace_binding", "workspaceBinding", 32),
                        ("isolation", "isolation", 32),
                        ("target_repo", "targetRepo", 512),
                        ("base_ref", "baseRef", 256),
                    ] {
                        if v.get(name).is_some() {
                            request[key] = json!(
                                optional_text(v, name, limit)?
                                    .ok_or(ControlError::InvalidArguments)?
                            );
                        }
                    }
                    Ok(request)
                })
                .transpose()?;
            let target_runtime = decode_runtime_spec(&input, "target_runtime")?;
            ControlCall::MatterHandoffRun {
                matter_id,
                operation_id,
                worker_title,
                brief,
                delivery_contract: input
                    .get("delivery_contract")
                    .cloned()
                    .map(serde_json::from_value)
                    .transpose()
                    .map_err(|_| ControlError::InvalidArguments)?,
                upgrade_to_write,
                target_runtime,
            }
        }
        ControlTool::GlobalBotsList => {
            let limit = input
                .get("limit")
                .map(|value| {
                    value
                        .as_u64()
                        .filter(|limit| (1..=50).contains(limit))
                        .map(|limit| limit as u32)
                        .ok_or(ControlError::InvalidArguments)
                })
                .transpose()?
                .unwrap_or(20);
            let cursor = match input.get("cursor") {
                None | Some(Value::Null) => None,
                Some(Value::String(cursor)) if valid_text(cursor, 256) => Some(cursor.clone()),
                Some(_) => return Err(ControlError::InvalidArguments),
            };
            if input
                .as_object()
                .is_none_or(|fields| fields.keys().any(|key| key != "limit" && key != "cursor"))
            {
                return Err(ControlError::InvalidArguments);
            }
            ControlCall::GlobalBotsList { limit, cursor }
        }
        ControlTool::GlobalBotInspect => {
            host_fields(
                &mut input,
                &[
                    ("workspace_id", "workspaceId"),
                    ("display_name", "displayName"),
                    ("before_seq", "beforeSeq"),
                ],
            )?;
            if input.as_object().is_none_or(|fields| {
                fields.keys().any(|key| {
                    !matches!(
                        key.as_str(),
                        "workspaceId" | "displayName" | "limit" | "beforeSeq"
                    )
                })
            }) {
                return Err(ControlError::InvalidArguments);
            }
            let workspace_id = optional_text(&input, "workspaceId", 128)?;
            let display_name = optional_text(&input, "displayName", 40)?;
            match (workspace_id.as_deref(), display_name.as_deref()) {
                (Some(id), None) if uuid_like(id) => {}
                (None, Some(name)) if (1..=40).contains(&name.trim().chars().count()) => {}
                _ => return Err(ControlError::InvalidArguments),
            }
            let limit = match input.get("limit") {
                None => 20,
                Some(value) => value
                    .as_u64()
                    .filter(|n| (1..=100).contains(n))
                    .ok_or(ControlError::InvalidArguments)? as u32,
            };
            let before_seq = input
                .get("beforeSeq")
                .map(|value| {
                    value
                        .as_u64()
                        .filter(|n| (1..=9_007_199_254_740_991).contains(n))
                        .ok_or(ControlError::InvalidArguments)
                })
                .transpose()?;
            ControlCall::GlobalBotInspect {
                workspace_id,
                display_name,
                limit,
                before_seq,
            }
        }
        ControlTool::GlobalBotCreate => {
            host_fields(
                &mut input,
                &[
                    ("folder_path", "folderPath"),
                    ("display_name", "displayName"),
                ],
            )?;
            if !input.is_object() || requests_authority(&input) || !create_shape(&input) {
                return Err(ControlError::InvalidArguments);
            }
            ControlCall::GlobalBotCreate { arguments: input }
        }
        ControlTool::BrowserUse | ControlTool::RoutineManage => {
            let req: HostRequest = decode(input)?;
            let operation_allowed = if tool == ControlTool::BrowserUse {
                BrowserCapability::from_id(&format!("local.browser.{}", req.operation)).is_some()
            } else {
                matches!(
                    req.operation.as_str(),
                    "list" | "create" | "update" | "toggle" | "delete" | "run_now"
                )
            };
            if !operation_allowed
                || !req.arguments.is_object()
                || requests_authority(&req.arguments)
            {
                return Err(ControlError::InvalidArguments);
            }
            if tool == ControlTool::BrowserUse {
                ControlCall::BrowserUse {
                    operation: req.operation,
                    arguments: req.arguments,
                }
            } else {
                ControlCall::RoutineManage {
                    operation: req.operation,
                    arguments: req.arguments,
                }
            }
        }
    })
}

#[cfg(test)]
mod host_binding {
    use super::{ControlCall, ControlError, ControlTool, call};
    use crate::control_mcp::McpScopeSpec;
    use peer_protocol::runtime_manifest::RuntimePermissionLevel;
    use serde_json::json;
    use std::collections::BTreeSet;

    fn scope() -> McpScopeSpec {
        McpScopeSpec {
            group_principal: None,
            bot_id: "bot".into(),
            workspace_id: "workspace".into(),
            run_id: "run-host".into(),
            attempt_id: "attempt".into(),
            instance_id: "engine".into(),
            role: crate::harness::HarnessRole::Worker,
            matter_id: Some("matter-host".into()),
            session_id: Some("session-host".into()),
            spec_path: Some("spec.md".into()),
            report_target_path: Some("runs/run-host/report.md".into()),
            allowed_tools: BTreeSet::from([
                ControlTool::MatterRead,
                ControlTool::MatterPost,
                ControlTool::MatterSubmit,
            ]),
            permission_tier: RuntimePermissionLevel::Ask,
            allow_global_memory: false,
            mail: None,
        }
    }

    #[test]
    fn profile_directory_is_a_list_target_only() {
        let scope = scope();
        let profile = json!({"path":".claude"});
        assert!(matches!(
            call(ControlTool::WorkspaceList, &scope, profile.clone()),
            Ok(ControlCall::WorkspaceList { .. })
        ));
        for (tool, params) in [
            (ControlTool::WorkspaceRead, profile),
            (
                ControlTool::WorkspaceSearch,
                json!({"path":".claude","query":"test"}),
            ),
            (
                ControlTool::WorkspaceList,
                json!({"path":".claude/projects"}),
            ),
            (ControlTool::WorkspaceList, json!({"path":".ssh"})),
        ] {
            assert!(matches!(
                call(tool, &scope, params),
                Err(ControlError::ResourceDenied)
            ));
        }
    }

    #[test]
    fn workspace_read_requires_positive_inclusive_line_ranges() {
        let scope = scope();
        let definition = ControlTool::WorkspaceRead.definition(&scope);
        for key in ["start_line", "end_line"] {
            let property = &definition["inputSchema"]["properties"][key];
            assert_eq!(property["type"], "integer");
            assert_eq!(property["minimum"], 1);
        }
        assert_eq!(definition["inputSchema"]["required"], json!(["path"]));
        for (args, expected_start, expected_end) in [
            (json!({"path":"data.txt"}), None, None),
            (json!({"path":"data.txt","start_line":3}), Some(3), None),
            (json!({"path":"data.txt","end_line":3}), None, Some(3)),
            (
                json!({"path":"data.txt","start_line":3,"end_line":3}),
                Some(3),
                Some(3),
            ),
        ] {
            assert!(matches!(
                call(ControlTool::WorkspaceRead, &scope, args),
                Ok(ControlCall::WorkspaceRead { path, start_line, end_line })
                    if path == "data.txt" && start_line == expected_start && end_line == expected_end
            ));
        }
        for key in ["start_line", "end_line"] {
            for value in [
                json!(0),
                json!(-1),
                json!(1.5),
                json!(1.0),
                json!("1"),
                json!(null),
            ] {
                let mut args = json!({"path":"data.txt"});
                args[key] = value;
                assert!(matches!(
                    call(ControlTool::WorkspaceRead, &scope, args),
                    Err(ControlError::InvalidArguments)
                ));
            }
        }
        for args in [
            json!({"path":"data.txt","start_line":4,"end_line":3}),
            json!({"path":"data.txt","startLine":3}),
        ] {
            assert!(matches!(
                call(ControlTool::WorkspaceRead, &scope, args),
                Err(ControlError::InvalidArguments)
            ));
        }
    }

    #[test]
    fn matter_tools_force_the_host_bound_ids() {
        let scope = scope();
        let rebound = call(
            ControlTool::MatterPost,
            &scope,
            json!({"matter_id":"other","kind":"progress","body":"Working.","operation_id":"op-1"}),
        )
        .unwrap();
        assert!(matches!(
            rebound,
            ControlCall::MatterPost { matter_id, run_id: Some(run_id), .. }
                if matter_id == "matter-host" && run_id == "run-host"
        ));
        let posted = call(
            ControlTool::MatterPost,
            &scope,
            json!({"kind":"question","body":"Which file?","operation_id":"op-1","blocking":true}),
        )
        .unwrap();
        match posted {
            ControlCall::MatterPost {
                matter_id,
                run_id,
                kind,
                blocking,
                ..
            } => {
                assert_eq!(matter_id, "matter-host");
                assert_eq!(run_id.as_deref(), Some("run-host"));
                assert_eq!(kind, "question");
                assert_eq!(blocking, Some(true));
            }
            _ => panic!("unexpected matter call"),
        }
        assert!(matches!(
            call(
                ControlTool::MatterPost,
                &scope,
                json!({"kind":"revision_request","body":"Fix it.","operation_id":"op-2"}),
            ),
            Err(ControlError::InvalidArguments)
        ));
        let submitted = call(
            ControlTool::MatterSubmit,
            &scope,
            json!({"matter_id":"matter-host","short_summary":"Done.","operation_id":"op-3","report_body":"Report."}),
        )
        .unwrap();
        assert!(matches!(
            submitted,
            ControlCall::MatterSubmit { matter_id, run_id, .. }
                if matter_id == "matter-host" && run_id == "run-host"
        ));
    }

    #[test]
    fn global_steward_arguments_keep_the_host_schema() {
        let mut scope = scope();
        scope.allow_global_memory = true;
        scope.allowed_tools.insert(ControlTool::GlobalBotsList);
        scope.allowed_tools.insert(ControlTool::GlobalBotInspect);
        scope.allowed_tools.insert(ControlTool::GlobalBotCreate);
        let listed = call(ControlTool::GlobalBotsList, &scope, json!({"limit": 5})).unwrap();
        assert!(matches!(
            listed,
            ControlCall::GlobalBotsList {
                limit: 5,
                cursor: None
            }
        ));
        assert!(matches!(
            call(
                ControlTool::GlobalBotInspect,
                &scope,
                json!({"workspaceId":"11111111-1111-4111-8111-111111111111","displayName":"Both"}),
            ),
            Err(ControlError::InvalidArguments)
        ));
        assert!(matches!(
            call(
                ControlTool::GlobalBotInspect,
                &scope,
                json!({"displayName":"Notes"})
            ),
            Ok(ControlCall::GlobalBotInspect {
                limit: 20,
                before_seq: None,
                ..
            })
        ));
        assert!(matches!(
            call(
                ControlTool::GlobalBotInspect,
                &scope,
                json!({"displayName":"Notes","limit":12,"beforeSeq":83})
            ),
            Ok(ControlCall::GlobalBotInspect {
                limit: 12,
                before_seq: Some(83),
                ..
            })
        ));
        for args in [
            json!({"displayName":"Notes","limit":0}),
            json!({"displayName":"Notes","limit":101}),
            json!({"displayName":"Notes","beforeSeq":0}),
            json!({"displayName":"Notes","beforeSeq":-1}),
            json!({"displayName":"Notes","beforeSeq":9_007_199_254_740_992u64}),
        ] {
            assert!(matches!(
                call(ControlTool::GlobalBotInspect, &scope, args),
                Err(ControlError::InvalidArguments)
            ));
        }
        assert!(matches!(
            call(
                ControlTool::GlobalBotInspect,
                &scope,
                json!({"display_name":"Notes","before_seq":4})
            ),
            Ok(ControlCall::GlobalBotInspect {
                before_seq: Some(4),
                ..
            })
        ));
        assert!(matches!(
            call(
                ControlTool::GlobalBotCreate,
                &scope,
                json!({"mode":"managed","display_name":"Notes","displayName":"Other"})
            ),
            Err(ControlError::InvalidArguments)
        ));
        let created = call(
            ControlTool::GlobalBotCreate,
            &scope,
            json!({"mode":"bind","folderPath":"/tmp/project","displayName":"Notes"}),
        )
        .unwrap();
        assert!(matches!(created, ControlCall::GlobalBotCreate { .. }));
        assert!(matches!(
            call(
                ControlTool::MemoryRead,
                &scope,
                json!({"domain":"global","query":"notes"}),
            ),
            Ok(ControlCall::MemoryRead { .. })
        ));
    }

    fn assert_schema_cross_engine_safe(tool_name: &str, value: &serde_json::Value, path: &str) {
        if let Some(obj) = value.as_object() {
            for forbidden in ["oneOf", "anyOf", "allOf", "const", "format"] {
                assert!(
                    !obj.contains_key(forbidden),
                    "tool {tool_name} contains forbidden schema keyword `{forbidden}` at {path}: {value}"
                );
            }
            if obj.contains_key("enum") {
                assert_eq!(
                    obj.get("type").and_then(serde_json::Value::as_str),
                    Some("string"),
                    "tool {tool_name} enum missing `type: \"string\"` at {path}: {value}"
                );
            }
            for (k, v) in obj {
                assert_schema_cross_engine_safe(tool_name, v, &format!("{path}.{k}"));
            }
        } else if let Some(arr) = value.as_array() {
            for (idx, item) in arr.iter().enumerate() {
                assert_schema_cross_engine_safe(tool_name, item, &format!("{path}[{idx}]"));
            }
        }
    }

    #[test]
    fn adr160_runtime_schema_and_legacy_aliases_are_shared() {
        let mut start = json!({"matter_id":"matter-one","operation_id":"worker-start","revision":1,"spec_ref":"spec/v1.md"});
        ControlTool::WorkerStart
            .validate_orchestration(&start)
            .unwrap();
        start["access_mode"] = json!("read_only");
        start["workspace_binding"] = json!("in_place");
        start["delivery_contract"] = json!("research_report");
        ControlTool::WorkerStart
            .validate_orchestration(&start)
            .unwrap();
        start["access_mode"] = json!("unsafe");
        assert!(
            ControlTool::WorkerStart
                .validate_orchestration(&start)
                .is_err()
        );
        let mut s = scope();
        s.role = crate::harness::HarnessRole::Direct;
        s.matter_id = None;
        let canonical = peer_protocol::runtime_harness::control_runtime_schema();
        assert_eq!(canonical["required"], json!(["instance_id"]));
        assert!(
            canonical["properties"]
                .as_object()
                .unwrap()
                .keys()
                .all(|k| k.to_ascii_lowercase() == *k)
        );
        for (tool, key, mut args) in [
            (
                ControlTool::MatterDispatch,
                "runtime_spec",
                json!({"operation_id":"d","title":"Build","goal":"Ship","done_means":["Works"],"spec_body":"Check"}),
            ),
            (
                ControlTool::WorkerStart,
                "runtime_spec",
                json!({"operation_id":"w","matter_id":"test","revision":1,"spec_ref":"spec/v1.md"}),
            ),
            (
                ControlTool::MatterHandoffRun,
                "target_runtime",
                json!({"operation_id":"h","matter_id":"test","brief":"Next"}),
            ),
        ] {
            assert_eq!(tool.input_schema(&s)["properties"][key], canonical);
            for name in ["instance_id", "instanceId"] {
                args[key] = json!({(name):"peer-builtin","model":"fixture","effort":"high"});
                assert!(call(tool, &s, args.clone()).is_ok(), "{tool:?} {name}");
            }
            args[key]["instance_id"] = "peer-builtin".into();
            assert!(call(tool, &s, args.clone()).is_ok());
            args[key]["instance_id"] = "other".into();
            assert!(matches!(
                call(tool, &s, args),
                Err(ControlError::InvalidArguments)
            ));
        }
        assert!(matches!(
            call(
                ControlTool::MatterRead,
                &s,
                json!({"matter_id":"m","artifact":"spec"})
            ),
            Ok(ControlCall::MatterRead {
                include_spec: true,
                ..
            })
        ));
    }

    #[test]
    fn all_control_tool_schemas_are_flat_and_within_length_limits() {
        for role in [
            crate::harness::HarnessRole::Direct,
            crate::harness::HarnessRole::Worker,
        ] {
            let mut s = scope();
            s.role = role;
            s.matter_id = if matches!(role, crate::harness::HarnessRole::Worker) {
                Some("matter-host".into())
            } else {
                None
            };
            s.allow_global_memory = true;
            for tool in ControlTool::ALL {
                let name = tool.wire_name();
                assert!(
                    name.len() <= 18
                        || matches!(
                            name,
                            "worktree_cleanup_preview"
                                | "worktree_cleanup_run"
                                | "worktree_handoff_resolve"
                                | "commit_task_changes"
                        ),
                    "tool name too long: {name}"
                );
                assert_eq!(ControlTool::from_wire_name(name), Some(tool));
                let opencode_name = format!("peer_control_0123456789ab_{name}");
                assert!(
                    opencode_name.len() <= 64,
                    "opencode tool name exceeds 64 chars: {opencode_name}"
                );
                let claude_name = format!("mcp__peer_control__{name}");
                assert!(
                    claude_name.len() <= 64,
                    "claude tool name exceeds 64 chars: {claude_name}"
                );
                let def = tool.definition(&s);
                assert_eq!(def["name"], name);
                let schema = &def["inputSchema"];
                assert_eq!(
                    schema["type"], "object",
                    "tool {name} root schema must be object: {schema}"
                );
                assert_eq!(
                    schema["additionalProperties"], false,
                    "tool {name} root schema must forbid additionalProperties"
                );
                assert!(
                    schema["properties"]
                        .as_object()
                        .unwrap()
                        .keys()
                        .all(|key| key.bytes().all(|byte| !byte.is_ascii_uppercase())),
                    "noncanonical MCP field on {name}"
                );
                assert_schema_cross_engine_safe(name, schema, "$");
            }
        }
    }

    #[test]
    fn delivery_contract_is_lead_only_and_strict() {
        let mut direct = scope();
        direct.role = crate::harness::HarnessRole::Direct;
        direct.matter_id = None;
        for (tool, mut args) in [
            (
                ControlTool::MatterDispatch,
                json!({"title":"Check","goal":"Inspect","done_means":"Checked","spec_body":"Spec","operation_id":"op"}),
            ),
            (
                ControlTool::MatterHandoffRun,
                json!({"matter_id":"4","brief":"Continue","operation_id":"op","upgrade_to_write":{"target_repo":"."}}),
            ),
        ] {
            for value in ["research_report", "conditional_fix", "code_patch"] {
                args["delivery_contract"] = json!(value);
                assert!(call(tool, &direct, args.clone()).is_ok());
                assert!(matches!(
                    call(tool, &scope(), args.clone()),
                    Err(ControlError::ToolNotAllowed)
                ));
            }
            for invalid in [json!("report"), json!(null), json!(true)] {
                args["delivery_contract"] = invalid;
                assert!(matches!(
                    call(tool, &direct, args.clone()),
                    Err(ControlError::InvalidArguments)
                ));
            }
            args["delivery_contract"] = json!("code_patch");
            args["extra"] = json!(true);
            assert!(matches!(
                call(tool, &direct, args),
                Err(ControlError::InvalidArguments)
            ));
        }
    }
    #[test]
    fn direct_and_worker_roles_enforce_matter_call_boundaries() {
        let worker = scope();
        for lead_tool in [
            ControlTool::MatterAsk,
            ControlTool::MatterDispatch,
            ControlTool::MatterCancel,
            ControlTool::MatterResolve,
            ControlTool::MatterHandoffRun,
        ] {
            assert!(
                matches!(
                    call(lead_tool, &worker, json!({})),
                    Err(ControlError::ToolNotAllowed)
                ),
                "worker must be denied {lead_tool:?}"
            );
        }
        // Bound workers may list same-Bot Matters and read another Matter by id read-only,
        // while omitting matter_id keeps reading their own bound Matter & run.
        assert!(matches!(
            call(
                ControlTool::MatterList,
                &worker,
                json!({"include_closed": true, "limit": 10})
            ),
            Ok(ControlCall::MatterList {
                include_closed: true,
                limit: 10
            })
        ));
        assert!(matches!(
            call(ControlTool::MatterRead, &worker, json!({})),
            Ok(ControlCall::MatterRead { matter_id, run_id: Some(ref r), .. })
                if matter_id == "matter-host" && r == "run-host"
        ));
        assert!(matches!(
            call(ControlTool::MatterRead, &worker, json!({"matter_id": "#30", "include_spec": true})),
            Ok(ControlCall::MatterRead { matter_id, run_id: None, include_spec: true, .. })
                if matter_id == "#30"
        ));
        let mut unbound_worker = scope();
        unbound_worker.matter_id = None;
        assert!(matches!(
            call(ControlTool::MatterList, &unbound_worker, json!({})),
            Err(ControlError::ToolNotAllowed)
        ));

        let mut direct = scope();
        direct.role = crate::harness::HarnessRole::Direct;
        direct.matter_id = None;
        assert!(matches!(
            call(
                ControlTool::MatterList,
                &direct,
                json!({"include_closed": true, "limit": 10})
            ),
            Ok(ControlCall::MatterList {
                include_closed: true,
                limit: 10
            })
        ));
        assert!(matches!(
            call(ControlTool::MatterRead, &direct, json!({"matter_id": "#4"})),
            Ok(ControlCall::MatterRead { matter_id, run_id: None, .. }) if matter_id == "#4"
        ));
        let dispatched = call(
            ControlTool::MatterDispatch,
            &direct,
            json!({
                "operation_id": "op-dispatch-1",
                "title": "Fix layout",
                "goal": "Update cards",
                "done_means": ["tests pass"],
                "spec_body": "Full spec body.",
                "workspace_mode": "worktree",
                "runtime_spec": {"instance_id": "codex-default", "model": "gpt-5.3-codex"}
            }),
        )
        .unwrap();
        assert!(matches!(
            dispatched,
            ControlCall::MatterDispatch { runtime_spec: Some(spec), .. }
                if spec.instance_id == "codex-default" && spec.model.as_deref() == Some("gpt-5.3-codex")
        ));
        // String fallback for done_means still accepted
        assert!(matches!(
            call(
                ControlTool::MatterDispatch,
                &direct,
                json!({
                    "operation_id": "op-dispatch-2",
                    "title": "Fix layout",
                    "goal": "Update cards",
                    "done_means": "tests pass",
                    "spec_body": "Full spec body."
                }),
            ),
            Ok(ControlCall::MatterDispatch { done_means, .. }) if done_means == vec!["tests pass"]
        ));
        assert!(matches!(
            call(
                ControlTool::MatterPost,
                &direct,
                json!({"matter_id": "4", "kind": "revision_request", "body": "Please add tests.", "operation_id": "op-post-1", "must_fix": ["add test"]}),
            ),
            Ok(ControlCall::MatterPost { matter_id, run_id: None, kind, must_fix, .. })
                if matter_id == "4" && kind == "revision_request" && must_fix == vec!["add test"]
        ));
        assert!(matches!(
            call(
                ControlTool::MatterCancel,
                &direct,
                json!({"matter_id": "4", "operation_id": "op-cancel-1", "reason": "No longer needed", "scope": "run_only"}),
            ),
            Ok(ControlCall::MatterCancel { matter_id, scope, .. }) if matter_id == "4" && scope == "run_only"
        ));
        let mut cancellation = json!({"matter_id":"4","operation_id":"force","reason":"Discard"});
        cancellation["force"] = json!(true);
        assert!(matches!(
            call(ControlTool::MatterCancel, &direct, cancellation.clone()),
            Err(ControlError::InvalidArguments)
        ));
        cancellation["cleanup_worktree"] = json!(true);
        assert!(matches!(
            call(ControlTool::MatterCancel, &direct, cancellation.clone()),
            Ok(ControlCall::MatterCancel {
                force: true,
                cleanup_worktree: true,
                ..
            })
        ));
        for invalid in [json!(null), json!("true"), json!(1)] {
            cancellation["force"] = invalid;
            assert!(matches!(
                call(ControlTool::MatterCancel, &direct, cancellation.clone()),
                Err(ControlError::InvalidArguments)
            ));
        }
        assert!(matches!(
            call(
                ControlTool::MatterResolve,
                &direct,
                json!({"matter_id": "4", "operation_id": "op-res-1", "expected_revision": 29, "outcome": "done", "summary": "Verified"}),
            ),
            Ok(ControlCall::MatterResolve { matter_id, expected_revision: 29, outcome, .. })
                if matter_id == "4" && outcome == "done"
        ));
        assert!(matches!(
            call(
                ControlTool::MatterHandoffRun,
                &direct,
                json!({"matter_id": "4", "operation_id": "op-ho-1", "brief": "Continue on Claude", "target_runtime": {"instance_id": "claude-default"}}),
            ),
            Ok(ControlCall::MatterHandoffRun { matter_id, target_runtime: Some(spec), .. })
                if matter_id == "4" && spec.instance_id == "claude-default"
        ));
    }
}
