//! Progressive 3-tier capability projection and built-in Skill Packs for `project_agent`.
//!
//! All governed handlers remain registered in `ProjectCapabilityProvider`; this module
//! controls only which subset is projected into a turn's `RuntimeProjection` so normal
//! turns keep infrequently used coordination tools in on-demand packs.

use peer_runtime::providers::RuntimeProjection;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

pub const ACTIVATE_SKILL_PACK_TOOL: &str = "activate_skill_pack";
pub const ACTIVATE_SKILL_PACK_CAPABILITY: &str = "local.delegation.activate_skill_pack";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolProjectionMode {
    Progressive,
    Full,
}

impl ToolProjectionMode {
    pub fn from_env() -> Self {
        match std::env::var("PEER_PROJECT_AGENT_TOOL_PROJECTION")
            .ok()
            .as_deref()
            .map(str::trim)
        {
            Some(v) if v.eq_ignore_ascii_case("full") => Self::Full,
            _ => Self::Progressive,
        }
    }
}

/// Tools the lead may use directly without opening a pack.
/// Browser control stays out of this list; it is the `browser` pack.
const DIRECT_LOCAL_EXTRAS: [&str; 16] = [
    "local.wait.wait_create",
    "local.wait.wait_cancel",
    "local.wait.wait_list",
    "local.wait.wait_show",
    "local.matter.matter_ask",
    "local.matter.matter_cite_reply",
    "local.bus.project_search",
    "local.bus.mail_inbox",
    "local.bus.mail_reply",
    "local.file.edit",
    "local.file.write",
    "local.file.trash",
    "local.shell.exec",
    "local.shell.stop",
    "local.web.fetch",
    "local.web.search",
];

pub const BROWSER_CAPABILITIES: [&str; 9] = [
    "local.browser.session",
    "local.browser.observe",
    "local.browser.navigate",
    "local.browser.scroll",
    "local.browser.hover",
    "local.browser.wait",
    "local.browser.interact",
    "local.browser.dialog",
    "local.browser.transfer",
];

/// Tier 1: core always-projected capabilities for every `project_agent` turn.
/// Order is frozen at the prefix of `tools_json` to preserve provider prompt-cache stability.
///
/// Routine tools stay here because a Bot must be able to schedule work on the
/// first turn, and ADR 152 checks that those six tools are already projected.
/// Older Matter, unbound session, browser, and cross-bot tools are packs.
pub const CORE_CAPABILITIES: [&str; 28] = [
    "local.file.read",
    "local.file.list",
    "local.file.search",
    "local.search.aggregate",
    "local.git.query",
    "local.tool-result.read",
    "local.delegation.post_reply",
    "local.delegation.search_history",
    "local.memory.search",
    "local.memory.propose",
    "local.memory.read_topic",
    ACTIVATE_SKILL_PACK_CAPABILITY,
    crate::pages::tools::CAPABILITIES[0],
    crate::pages::tools::CAPABILITIES[1],
    crate::pages::tools::CAPABILITIES[2],
    crate::pages::tools::CAPABILITIES[3],
    crate::routine_tools::CAPABILITIES[0],
    crate::routine_tools::CAPABILITIES[1],
    crate::routine_tools::CAPABILITIES[2],
    crate::routine_tools::CAPABILITIES[3],
    crate::routine_tools::CAPABILITIES[4],
    crate::routine_tools::CAPABILITIES[5],
    "local.matter.matter_dispatch",
    "local.matter.matter_read",
    "local.matter.matter_post",
    "local.matter.matter_resolve",
    crate::matter::tools::CANCEL_CAPABILITY,
    "local.matter.handoff_run",
];

#[derive(Debug, Clone, Copy)]
pub struct SkillPackSpec {
    pub id: &'static str,
    pub summary: &'static str,
    pub capabilities: &'static [&'static str],
    pub guide: &'static str,
}

pub const SKILL_PACKS: [SkillPackSpec; 10] = [
    SkillPackSpec {
        id: "session_ops",
        summary: "inspect, message, or continue an existing worker, or start an unbound session only when the user said not to open a Matter",
        capabilities: &[
            "local.delegation.get_verification_detail",
            "local.delegation.verify_session",
            "local.delegation.cancel_session",
            "local.delegation.resume_session",
            "local.delegation.message_session",
            "local.delegation.escalate_worker_question",
            "local.delegation.spawn_session",
            "local.delegation.list_sessions",
            "local.delegation.get_session",
            "local.delegation.wait_for_sessions",
        ],
        guide: "# Session Operations Guide\n\
                - New verified work uses `matter_dispatch`, not `spawn_session`.\n\
                - Use `spawn_session` only when the user explicitly said to work without a Matter, or to supersede an existing unbound session. Supply a concise `title` (10-28 chars) stating what this worker run will actually do (never UUIDs or '执行现场').\n\
                - Use `list_sessions`, `get_session`, and `wait_for_sessions` to inspect that unbound session.\n\
                - Use `get_verification_detail` to inspect verdict checks, evidence refs, and changed files before claiming verification passed.\n\
                - Use `verify_session` on completed, unaccepted work after verifier failure. It runs a bounded independent read-only check. Supply focus only for a relevant review question.\n\
                - Use `cancel_session` to cancel/dismiss active, queued, unaccepted `result_ready`, `failed`, `verification_failed`, or stale `cancelled` sessions; you may cancel dead `failed` / `verification_failed` / stale-cancelled sessions autonomously even during wake turns.\n\
                - On wake, use `message_session(intent=answer)` for a pending technical question addressed to this Bot and `resume_session` for a host-confirmed recoverable interruption. Use `message_session(intent=followup)` for in-scope fixes to a finished Worker result. Human decisions and active amendments need a current user input.",
    },
    SkillPackSpec {
        id: "memory",
        summary: "save durable project facts/decisions/user preferences, list active memories, or forget stale memories",
        capabilities: &[
            "local.memory.remember",
            "local.memory.list",
            "local.memory.forget",
        ],
        guide: "# Project & User Memory Guide\n\
                - Use `memory_remember` to record concise factual project decisions, procedures, responsibilities, or user preferences.\n\
                - Never include secrets, tokens, or speculative claims; host automatically assigns scope and trust metadata.\n\
                - Use `memory_list` to inspect active items and `memory_forget` to retire outdated memories.",
    },
    SkillPackSpec {
        id: "objectives",
        summary: "create, inspect, update, pause, resume, close, or propose actions on tracked long-running objectives",
        capabilities: &[
            "local.objective.create",
            "local.objective.list",
            "local.objective.get",
            "local.objective.update",
            "local.objective.pause",
            "local.objective.resume",
            "local.objective.close",
            "local.objective.propose_action",
        ],
        guide: "# Tracked Objectives Guide\n\
                - Use `create_objective` to track ongoing goals with milestones, watches, budgets, or deadlines.\n\
                - Pass `expectedVersion` when calling `update_objective`, `pause_objective`, or `resume_objective`.\n\
                - Use `propose_objective_action` for active watch event batches; auto-spawning only occurs when autonomy permits it.",
    },
    SkillPackSpec {
        id: "coordination",
        summary: "advanced multi-agent mailbox messaging, revision-guarded work control, reprioritization, and proactivity level",
        capabilities: &[
            "local.delegation.send_agent_message",
            "local.delegation.coordinate_work",
            "local.delegation.control_work",
            "local.delegation.reprioritize_session",
            "local.delegation.set_proactivity",
        ],
        guide: "# Multi-Agent Coordination Guide\n\
                - Use `send_agent_message` to deliver durable updates, questions, or answers to an active child session mailbox.\n\
                - Use `coordinate_work` (`query`, `parallel`, `revise`, `replace`, `handoff`, etc.) with `expectedRevision` for revision-guarded changes.\n\
                - Use `control_work`, `reprioritize_session`, or `set_proactivity` when directed by a current user message.",
    },
    SkillPackSpec {
        id: "continuity",
        summary: "read or write versioned working notes, search work history pages, or prepare context handoff windows",
        capabilities: &[
            "local.continuity.read_notes",
            "local.continuity.write_note",
            "local.continuity.search_history",
            "local.continuity.prepare_handoff",
        ],
        guide: "# Working Context Continuity Guide\n\
                - Use `read_work_notes` and `write_work_note` (with optimistic `expectedRevision`) for scoped cross-turn handoff notes.\n\
                - Use `search_work_history` to search paginated work transcripts with automatic secret redaction.\n\
                - Use `prepare_context_handoff` before handing off long-running multi-step coordination.",
    },
    SkillPackSpec {
        id: "obligations",
        summary: "inspect unsettled execution obligations, request user authorization grants, and resolve confirmed obligations",
        capabilities: &[
            "local.delegation.inspect_execution_obligation",
            "local.delegation.request_obligation_authorization",
            "local.delegation.resolve_execution_obligation",
        ],
        guide: "# Execution Obligations Guide\n\
                - Inspect unsettled claims or unknown outcomes first with `inspect_execution_obligation`.\n\
                - Never bypass user confirmation: call `request_obligation_authorization` with exact `obligationId`, `operationId`, and `evidenceRevision`.\n\
                - After user approval, call `resolve_execution_obligation` with the granted `grantId` and an idempotent `idempotencyKey`.",
    },
    SkillPackSpec {
        id: "interactive",
        summary: "publish requested or useful interactive or visual results (Desktop), or inspect admitted fixed results",
        capabilities: &[
            peer_protocol::interactive_result::INTERACTIVE_PUBLISH_CAPABILITY,
            crate::INTERACTIVE_INSPECT_CAPABILITY,
        ],
        guide: "# Interactive Results Guide\n\
                - Default to Markdown, including status reports, Git checks, code-change summaries and plain-text Worker reports. Never publish a card that repeats the prose.\n\
                - On enabled Desktop, use `publish_interactive_result` directly for explicitly requested interactive views, dashboards, filters, calculators, charts or visual comparisons, or when meaningful controls or a structured visual comparison add value Markdown cannot express clearly. Then give a short conclusion via `post_reply`.\n\
                - Use `inspect_interactive_result` with `view: \"metadata\"` or `\"text\"` to inspect admitted interactive results belonging to this project.\n\
                - Interactive controls stay local and never grant file write, shell, or approval authority.",
    },
    SkillPackSpec {
        id: "legacy_matter",
        summary: "older Matter dossier tools for a thread that still uses create_matter, dispatch_matter_run, or update_matter",
        capabilities: &[
            "local.matter.create_matter",
            "local.matter.update_matter",
            "local.matter.comment_matter",
            "local.matter.dispatch_matter_run",
            "local.matter.list_matters",
            "local.matter.read_matter",
            "local.matter.cancel_empty_draft_matter",
        ],
        guide: "# Legacy Matter Guide\n\
                - Prefer `matter_dispatch`, `matter_read`, `matter_post`, `matter_resolve`, and `matter_handoff_run` for new work, supplying a concise `workerTitle` (10-28 chars) describing what each worker run will actually do.\n\
                - Use this pack only to continue a dossier that already speaks `create_matter`, `dispatch_matter_run`, `update_matter`, or `read_matter`.\n\
                - `cancel_empty_draft_matter` cancels only a pending Matter that has never had a Run, a decision, or an external claim.",
    },
    SkillPackSpec {
        id: "bot_bus",
        summary: "message another local Bot or take and release a host resource lease",
        capabilities: &crate::bot_bus::tools::CAPABILITIES,
        guide: "# Bot Mail Guide\n\
                - Use `list_local_bots` to see peers and read a few silent inbox messages.\n\
                - Use `send_bot_mail` for a question, handoff, or status. Reply with `reply_to_bot`.\n\
                - Use `request_host_lease` before exclusive host work and `release_host_lease` when it ends.",
    },
    SkillPackSpec {
        id: "browser",
        summary: "open and operate a local browser page",
        capabilities: &BROWSER_CAPABILITIES,
        guide: "# Browser Guide\n\
                - Activate this pack when the user asks you to open, inspect, or operate a web page.\n\
                - Start with `browser_session`, then navigate and observe. Do not invent a page you have not observed.\n\
                - Browser actions stay inside the host permission check.",
    },
];

pub fn find_skill_pack(id: &str) -> Option<&'static SkillPackSpec> {
    let trimmed = id.trim();
    SKILL_PACKS.iter().find(|p| p.id == trimmed)
}

pub fn all_skill_pack_ids() -> Vec<&'static str> {
    SKILL_PACKS.iter().map(|p| p.id).collect()
}

/// Host state signals used to auto-project Tier-2 packs with zero extra model rounds.
#[derive(Debug, Clone, Default)]
pub struct TurnProjectionSignals {
    pub has_sessions: bool,
    pub has_objectives: bool,
    pub has_obligations: bool,
    pub has_interactive_results: bool,
    pub has_working_context: bool,
    pub has_agent_messages: bool,
    pub has_peer_bots: bool,
    /// The turn is inside a Matter thread, where older dossier tools may still be required.
    pub has_legacy_matters: bool,
    pub wants_unbound_session: bool,
    pub wants_legacy_matter: bool,
    pub wants_browser: bool,
}

pub fn auto_activated_packs(signals: &TurnProjectionSignals) -> Vec<String> {
    let mut packs = Vec::new();
    if signals.has_sessions || signals.wants_unbound_session {
        packs.push("session_ops".to_owned());
    }
    if signals.has_objectives {
        packs.push("objectives".to_owned());
    }
    if signals.has_obligations {
        packs.push("obligations".to_owned());
    }
    if signals.has_interactive_results {
        packs.push("interactive".to_owned());
    }
    if signals.has_working_context {
        packs.push("continuity".to_owned());
    }
    if signals.has_legacy_matters || signals.wants_legacy_matter {
        packs.push("legacy_matter".to_owned());
    }
    if signals.has_agent_messages || signals.has_peer_bots {
        packs.push("bot_bus".to_owned());
    }
    if signals.wants_browser {
        packs.push("browser".to_owned());
    }
    packs
}

pub(crate) fn user_requests_browser(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("browser")
        || lower.contains("http://")
        || lower.contains("https://")
        || text.contains("网页")
        || text.contains("浏览器")
        || text.contains("网址")
}

pub(crate) fn user_requests_legacy_matter(text: &str) -> bool {
    if crate::matter::tools::explicitly_without_matter(text) {
        return false;
    }
    let lower = text.to_ascii_lowercase();
    lower.contains("create_matter")
        || lower.contains("dispatch_matter_run")
        || lower.contains("update_matter")
        || lower.contains("open a matter")
        || lower.contains("create a matter")
        || text.contains("任务书")
        || text.contains("立项")
}

/// Build an ordered capability allowlist: Tier 1 core first, then initial Tier 2 packs,
/// then dynamically activated Tier 3 packs strictly appended at the tail.
pub fn build_allowlist(initial_packs: &[String], activated_packs: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut push_unique = |cap: &str| {
        if seen.insert(cap.to_owned()) {
            out.push(cap.to_owned());
        }
    };
    for cap in CORE_CAPABILITIES {
        push_unique(cap);
    }
    for pack_id in initial_packs.iter().chain(activated_packs.iter()) {
        if let Some(pack) = find_skill_pack(pack_id) {
            for cap in pack.capabilities {
                push_unique(cap);
            }
        }
    }
    out
}

pub(crate) fn direct_allowlist(
    mode: ToolProjectionMode,
    initial_packs: &[String],
    activated_packs: &[String],
    registered_project_tools: &[String],
    memory_current: bool,
) -> Vec<String> {
    let mut capabilities: Vec<_> = CORE_CAPABILITIES
        .iter()
        .map(|id| (*id).to_owned())
        .collect();
    let mut local: Vec<_> = DIRECT_LOCAL_EXTRAS
        .iter()
        .map(|id| (*id).to_owned())
        .collect();
    local.extend(
        peer_runtime::control_mcp::installed()
            .filter(|tool| {
                tool.wire_name().starts_with("work")
                    && *tool != peer_runtime::control_mcp::ControlTool::WorktreeHandoffResolve
            })
            .filter_map(|tool| tool.orchestration_capability().map(str::to_owned)),
    );
    local.sort_unstable();
    capabilities.extend(local);
    // Keep the ADR 145 shared prefix intact. These mounts require a Lead.
    capabilities.extend([
        "local.bus.bus_list_bots".to_owned(),
        "local.bus.mail_send".to_owned(),
    ]);
    capabilities.extend([
        "local.matter.matter_spec_write".to_owned(),
        "local.worktree.worktree_handoff_resolve".to_owned(),
        "local.bus.host_lease_request".to_owned(),
        "local.bus.host_lease_release".to_owned(),
        "local.host.lease.status".to_owned(),
        "local.bus.bus_broadcast".to_owned(),
    ]);
    // The runner removes this user-request-only tool on Matter threads.
    // Append it after the shared definitions to preserve the ADR 145 prefix.
    capabilities.push("local.matter.matter_create".to_owned());
    // Keep direct-turn roster tools ahead of every dynamically activated pack.
    // The runner scopes them to the anchored local main conversation.
    capabilities.extend(
        registered_project_tools
            .iter()
            .filter(|id| id.starts_with("local.bot.roster_") || id.starts_with("local.group."))
            .cloned(),
    );
    let mut extras = if mode == ToolProjectionMode::Full {
        let mut tools = registered_project_tools.to_vec();
        tools.sort_unstable();
        tools
    } else {
        build_allowlist(initial_packs, activated_packs)
    };
    extras.retain(|id| !capabilities.contains(id));
    capabilities.extend(extras);
    if !memory_current {
        capabilities.retain(|cap| !is_memory_capability(cap));
    }
    capabilities
}

pub fn is_memory_capability(capability: &str) -> bool {
    capability.starts_with("local.memory.")
}

pub(crate) fn without_memory_definitions(definitions: &Value) -> Value {
    let mut tools = definitions.as_array().cloned().unwrap_or_default();
    tools.retain(|tool| {
        !tool["function"]["name"]
            .as_str()
            .is_some_and(|name| name.starts_with("memory_") || is_memory_capability(name))
    });
    for tool in &mut tools {
        if tool["function"]["name"] == ACTIVATE_SKILL_PACK_TOOL
            && let Some(packs) =
                tool["function"]["parameters"]["properties"]["packs"]["items"]["enum"]
                    .as_array_mut()
        {
            packs.retain(|pack| pack != "memory");
        }
    }
    Value::Array(tools)
}

/// Preserve activation order in the projection. The model encoder canonicalizes
/// the wire definitions and rotates the prefix when this set changes.
pub fn ordered_definitions(projection: &RuntimeProjection, ordered_caps: &[String]) -> Value {
    let defs = projection.definitions();
    let Some(items) = defs.as_array() else {
        return defs;
    };
    let rank: HashMap<&str, usize> = ordered_caps
        .iter()
        .enumerate()
        .map(|(idx, cap)| (cap.as_str(), idx))
        .collect();
    let mut indexed: Vec<(usize, usize, Value)> = items
        .iter()
        .enumerate()
        .map(|(orig_idx, item)| {
            let name = item["function"]["name"].as_str().unwrap_or("");
            let pos = projection
                .capability(name)
                .and_then(|cap| rank.get(cap).copied())
                .unwrap_or(usize::MAX);
            (pos, orig_idx, item.clone())
        })
        .collect();
    indexed.sort_by_key(|(pos, orig_idx, _)| (*pos, *orig_idx));
    json!(
        indexed
            .into_iter()
            .map(|(_, _, item)| item)
            .collect::<Vec<_>>()
    )
}

/// Render a compact directory of unactivated packs (~100 tokens) for the system prompt.
pub fn render_unactivated_pack_catalog(active_packs: &[String]) -> Option<String> {
    let active: HashSet<&str> = active_packs.iter().map(String::as_str).collect();
    let lines: Vec<String> = SKILL_PACKS
        .iter()
        .filter(|pack| !active.contains(pack.id))
        .map(|pack| format!("- {}: {}", pack.id, pack.summary))
        .collect();
    if lines.is_empty() {
        return None;
    }
    Some(format!(
        "On-Demand Capability Packs (call `{ACTIVATE_SKILL_PACK_TOOL}` with pack IDs when needed to unlock tools and guides):\n{}",
        lines.join("\n")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skill_packs_never_include_write_shell_web_or_legacy_memory_write() {
        let forbidden = [
            "local.file.write",
            "local.file.trash",
            "local.file.edit",
            "local.shell.exec",
            "local.shell.stop",
            "local.web.fetch",
            "local.web.search",
            "local.memory.write",
        ];
        for cap in CORE_CAPABILITIES {
            assert!(
                !forbidden.contains(&cap),
                "core capability must not include forbidden cap {cap}"
            );
        }
        for pack in SKILL_PACKS {
            for cap in pack.capabilities {
                assert!(
                    !forbidden.contains(cap),
                    "pack {} must not include forbidden cap {cap}",
                    pack.id
                );
            }
        }
    }

    #[test]
    fn build_allowlist_preserves_stable_prefix_and_appends_dynamic_packs() {
        let initial = auto_activated_packs(&TurnProjectionSignals {
            has_sessions: true,
            ..Default::default()
        });
        let base = build_allowlist(&initial, &[]);
        assert_eq!(
            base.len(),
            CORE_CAPABILITIES.len() + find_skill_pack("session_ops").unwrap().capabilities.len()
        );
        assert!(
            base.iter()
                .any(|capability| capability == "local.delegation.escalate_worker_question")
        );

        let expanded = build_allowlist(&initial, &["objectives".to_owned(), "memory".to_owned()]);
        assert_eq!(
            &expanded[..base.len()],
            &base[..],
            "initial prefix must remain byte-identical when new packs activate"
        );
        assert!(expanded.iter().any(|c| c == "local.objective.create"));
        assert!(expanded.iter().any(|c| c == "local.memory.remember"));
        assert!(!expanded.iter().any(|c| c == "local.memory.write"));
    }

    #[test]
    fn catalog_omits_already_active_packs() {
        let cat = render_unactivated_pack_catalog(&["session_ops".into(), "objectives".into()])
            .expect("remaining packs listed");
        assert!(!cat.contains("- session_ops:"));
        assert!(!cat.contains("- objectives:"));
        assert!(cat.contains("- memory:"));
        assert!(cat.contains("- continuity:"));

        let all: Vec<String> = SKILL_PACKS.iter().map(|p| p.id.to_owned()).collect();
        assert!(render_unactivated_pack_catalog(&all).is_none());
    }

    #[test]
    fn default_lead_projection_drops_legacy_dispatch_browser_and_bus_tools() {
        // The previous default was CORE (46) plus the worker ceiling remainder (15) = 61,
        // including nine browser tools. Routines stay resident (ADR 152 first-turn calls).
        let allow = direct_allowlist(ToolProjectionMode::Progressive, &[], &[], &[], true);
        assert_eq!(CORE_CAPABILITIES.len(), 28);
        // 28 core + 16 shared local + 14 worker/worktree, then the Lead suffix.
        assert_eq!(allow.len(), 67, "{allow:?}");
        assert_eq!(
            &allow[58..],
            [
                "local.bus.bus_list_bots",
                "local.bus.mail_send",
                "local.matter.matter_spec_write",
                "local.worktree.worktree_handoff_resolve",
                "local.bus.host_lease_request",
                "local.bus.host_lease_release",
                "local.host.lease.status",
                "local.bus.bus_broadcast",
                "local.matter.matter_create",
            ]
        );
        for gone in [
            "local.delegation.spawn_session",
            "local.delegation.list_sessions",
            "local.delegation.get_session",
            "local.delegation.wait_for_sessions",
            "local.matter.create_matter",
            "local.matter.dispatch_matter_run",
            "local.matter.matter_submit",
            "local.bus.send",
            "local.browser.navigate",
        ] {
            assert!(!allow.iter().any(|id| id == gone), "{gone} still resident");
            assert!(!CORE_CAPABILITIES.contains(&gone), "{gone} still in core");
        }
        for kept in [
            "local.file.write",
            "local.file.trash",
            "local.file.edit",
            "local.shell.exec",
            "local.shell.stop",
            "local.web.fetch",
            "local.web.search",
            crate::matter::tools::CANCEL_CAPABILITY,
            "local.matter.matter_dispatch",
            "local.matter.matter_ask",
            "local.matter.matter_cite_reply",
            "local.routine.create",
        ] {
            assert!(allow.iter().any(|id| id == kept), "missing {kept}");
        }
        assert!(
            BROWSER_CAPABILITIES
                .iter()
                .all(|id| !allow.iter().any(|have| have == id))
        );

        let browser = direct_allowlist(
            ToolProjectionMode::Progressive,
            &[],
            &["browser".into()],
            &[],
            true,
        );
        assert_eq!(&browser[..allow.len()], &allow[..]);
        assert!(
            BROWSER_CAPABILITIES
                .iter()
                .all(|id| browser.iter().any(|have| have == id))
        );

        let sessions = direct_allowlist(
            ToolProjectionMode::Progressive,
            &auto_activated_packs(&TurnProjectionSignals {
                wants_unbound_session: true,
                ..Default::default()
            }),
            &[],
            &[],
            true,
        );
        assert!(
            sessions
                .iter()
                .any(|id| id == "local.delegation.spawn_session")
        );

        let legacy = direct_allowlist(
            ToolProjectionMode::Progressive,
            &[],
            &[
                "legacy_matter".into(),
                "session_ops".into(),
                "bot_bus".into(),
            ],
            &[],
            true,
        );
        for restored in [
            "local.matter.create_matter",
            "local.matter.dispatch_matter_run",
            "local.delegation.get_session",
            "local.bus.list_bots",
        ] {
            assert!(
                legacy.iter().any(|id| id == restored),
                "pack did not restore {restored}"
            );
        }
        assert!(!legacy.iter().any(|id| id == "local.matter.matter_submit"));
    }
}
