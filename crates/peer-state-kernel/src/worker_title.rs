//! Single-source pure helper for human-readable sub-worker execution thread titles (Item #735).
//!
//! Shared identically by `peer-project-agent`, `peer-core-rpc`, and `apps/desktop-nsh`
//! so every surface derives the exact same concise action title with zero UUIDs,
//! markdown syntax, boilerplate prefixes, status suffixes, or generic labels.

/// Inputs used to derive a concise, human-readable worker thread title.
#[derive(Clone, Debug, Default)]
pub struct WorkerTitleInput<'a> {
    pub explicit_worker_title: Option<&'a str>,
    pub plan_title: Option<&'a str>,
    pub matter_title: Option<&'a str>,
    pub brief: Option<&'a str>,
    pub instruction: Option<&'a str>,
    pub finalization_summary: Option<&'a str>,
    pub summary: Option<&'a str>,
    pub attempt_no: Option<u64>,
    pub sibling_run_count: usize,
    pub engine_label: Option<&'a str>,
}

const GENERIC_EXACT_LABELS: &[&str] = &[
    "worker",
    "host",
    "user",
    "agent",
    "assistant",
    "parent_bot",
    "main_bot",
    "sub_agent",
    "sub-agent",
    "subagent",
    "matter work",
    "matter handoff",
    "matter run",
    "background task",
    "执行现场",
    "查看执行现场",
    "执行助手",
    "子 agent",
    "子agent",
    "后台任务",
    "后台线程",
    "未命名任务",
    "untitled",
    "task",
    "run",
];

const BOILERPLATE_SUBSTRINGS_LOWER: &[&str] = &[
    "follow the registered matter specification",
    "authorized write upgrade",
    "carry out the matter goal",
    "run handoff recorded",
    "run started",
    "run recorded",
    "supersedes the original spec delivery type",
    "spec.md",
];

const PREFIX_LABELS: &[&str] = &[
    "objective:",
    "goal:",
    "task:",
    "brief:",
    "instruction:",
    "title:",
    "summary:",
    "目标：",
    "目标:",
    "任务：",
    "任务:",
    "说明：",
    "说明:",
    "摘要：",
    "摘要:",
    "标题：",
    "标题:",
];

/// Map a canonical runtime/manifest identifier to a concise display label.
pub fn format_engine_label(runtime_id: &str) -> &'static str {
    let trimmed = runtime_id.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        return "";
    }
    if trimmed == "peer" || trimmed == "builtin" || trimmed == "peer_core" || trimmed == "native" {
        "Peer Core"
    } else if trimmed.contains("codex") {
        "Codex"
    } else if trimmed.contains("claude") {
        "Claude Code"
    } else if trimmed.contains("opencode") {
        "OpenCode"
    } else if trimmed.contains("cursor") {
        "Cursor"
    } else if trimmed.contains("gemini") {
        "Gemini"
    } else if trimmed.contains("acp") {
        "ACP"
    } else {
        "Worker"
    }
}

/// Returns true when `s` is a generic role/placeholder/raw enum label that must never be displayed.
pub fn is_generic_worker_label(s: &str) -> bool {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    if GENERIC_EXACT_LABELS.contains(&lower.as_str()) {
        return true;
    }
    if is_uuid(&lower) || is_hex_digest(&lower) {
        return true;
    }
    // Reject raw snake_case enum identifiers with no spaces or CJK letters (e.g. `read_only_research`).
    if trimmed.contains('_')
        && !trimmed.chars().any(char::is_whitespace)
        && trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return true;
    }
    false
}

/// Derive a single clean, 10–28 display-width action title for a worker thread.
///
/// Priority chain (Item #735 blueprint §1.3):
/// 1. Explicit `worker_title`
/// 2. `plan_title` (skipped when `sibling_run_count > 1` and equal to cleaned `matter_title`)
/// 3. `brief` / `instruction` first meaningful sentence
/// 4. `finalization_summary` / `summary` first meaningful sentence
/// 5. Fallback: cleaned `matter_title` (single run) or `"第 N 轮 · {engine}"`
pub fn derive_worker_title(input: &WorkerTitleInput<'_>) -> String {
    if let Some(title) = input
        .explicit_worker_title
        .and_then(clean_worker_title_candidate)
    {
        return title;
    }

    let cleaned_matter = input.matter_title.and_then(clean_worker_title_candidate);

    if let Some(plan_title) = input.plan_title.and_then(clean_worker_title_candidate) {
        let repeats_multi_run_matter = input.sibling_run_count > 1
            && cleaned_matter
                .as_deref()
                .is_some_and(|m| m.eq_ignore_ascii_case(&plan_title) || m == plan_title);
        if !repeats_multi_run_matter {
            return plan_title;
        }
    }

    for candidate in [
        input.brief,
        input.instruction,
        input.finalization_summary,
        input.summary,
    ] {
        if let Some(cleaned) = candidate.and_then(clean_worker_title_candidate) {
            return cleaned;
        }
    }

    if input.sibling_run_count <= 1
        && let Some(matter_title) = cleaned_matter
    {
        return matter_title;
    }

    let engine = input
        .engine_label
        .map(|raw| {
            let trimmed = raw.trim();
            let mapped = format_engine_label(trimmed);
            if mapped == "Worker" && !is_generic_worker_label(trimmed) && !trimmed.is_empty() {
                trimmed
            } else if mapped == "Worker" {
                ""
            } else {
                mapped
            }
        })
        .unwrap_or("");

    match (input.attempt_no.filter(|n| *n > 0), engine.is_empty()) {
        (Some(n), false) => format!("第 {n} 轮 · {engine}"),
        (Some(n), true) => format!("第 {n} 轮"),
        (None, false) => format!("{engine} 线程"),
        (None, true) => {
            if let Some(matter_title) = cleaned_matter {
                matter_title
            } else {
                "第 1 轮".to_owned()
            }
        }
    }
}

/// Clean a raw candidate title/brief/instruction into a single plain-text sentence
/// capped to 28 display units (CJK = 1.0, ASCII = 0.5) on a safe Unicode char boundary.
pub fn clean_worker_title_candidate(raw: &str) -> Option<String> {
    for raw_line in raw.lines() {
        let mut line = raw_line.trim();
        if line.is_empty() || is_horizontal_rule(line) {
            continue;
        }
        line = strip_leading_markdown(line);
        if line.is_empty() {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        if lower.starts_with("deliverycontract=")
            || lower.starts_with("delivery_contract=")
            || lower.starts_with("current deliverycontract=")
            || lower.starts_with("authorized write upgrade")
            || lower.starts_with("follow the registered matter specification")
            || lower.starts_with("carry out the matter goal")
            || lower.starts_with("run handoff recorded")
            || lower.starts_with("run started")
            || lower.starts_with("run recorded")
            || lower.starts_with("```")
        {
            // Check if a meaningful sentence follows inline after the boilerplate marker.
            if let Some(rest) = after_boilerplate_sentence(line) {
                line = rest;
            } else {
                continue;
            }
        }

        let unlinked = strip_markdown_links_and_emphasis(line);
        let stripped_prefix = strip_known_prefix(&unlinked);
        let scrubbed = strip_machine_tokens(stripped_prefix);
        let first_sentence = take_first_sentence(&scrubbed);
        let no_status = crate::strip_title_status_suffix(first_sentence.trim());
        let final_text = trim_edge_punctuation(&no_status);
        if final_text.is_empty() {
            continue;
        }
        let lower_final = final_text.to_ascii_lowercase();
        if BOILERPLATE_SUBSTRINGS_LOWER
            .iter()
            .any(|b| lower_final.contains(b))
        {
            continue;
        }
        if is_generic_worker_label(final_text) {
            continue;
        }
        // Require at least 2 meaningful non-punctuation characters.
        if final_text
            .chars()
            .filter(|c| c.is_alphanumeric() || is_cjk(*c))
            .count()
            < 2
        {
            continue;
        }
        return Some(truncate_display_width(final_text, 28.0));
    }
    None
}

fn after_boilerplate_sentence(line: &str) -> Option<&str> {
    let lower = line.to_ascii_lowercase();
    if lower.starts_with("deliverycontract=") || lower.starts_with("delivery_contract=") {
        let rest = line.split_once(char::is_whitespace)?.1.trim();
        return (!rest.is_empty()).then_some(rest);
    }
    None
}

fn is_horizontal_rule(line: &str) -> bool {
    let chars: Vec<char> = line.chars().filter(|c| !c.is_whitespace()).collect();
    chars.len() >= 3 && chars.iter().all(|c| matches!(c, '-' | '=' | '*'))
}

fn strip_leading_markdown(mut line: &str) -> &str {
    loop {
        let trimmed = line.trim_start();
        if trimmed.starts_with('#') {
            let hashes = trimmed.bytes().take_while(|b| *b == b'#').count();
            if hashes <= 6
                && trimmed
                    .as_bytes()
                    .get(hashes)
                    .is_some_and(|b| b.is_ascii_whitespace())
            {
                line = &trimmed[hashes..];
                continue;
            }
        }
        if let Some(rest) = trimmed
            .strip_prefix("> ")
            .or_else(|| trimmed.strip_prefix("- "))
            .or_else(|| trimmed.strip_prefix("* "))
            .or_else(|| trimmed.strip_prefix("• "))
            .or_else(|| trimmed.strip_prefix("[ ] "))
            .or_else(|| trimmed.strip_prefix("[x] "))
            .or_else(|| trimmed.strip_prefix("[X] "))
        {
            line = rest;
            continue;
        }
        // Numbered list prefix: `1. ` / `12) `.
        let digits = trimmed.bytes().take_while(u8::is_ascii_digit).count();
        if digits > 0
            && digits <= 4
            && let Some(after) = trimmed.get(digits..)
            && let Some(rest) = after
                .strip_prefix(". ")
                .or_else(|| after.strip_prefix(") "))
                .or_else(|| after.strip_prefix("、"))
        {
            line = rest;
            continue;
        }
        return trimmed;
    }
}

fn strip_known_prefix(line: &str) -> &str {
    let mut current = line.trim_start();
    loop {
        let lower = current.to_ascii_lowercase();
        let mut matched = false;
        for prefix in PREFIX_LABELS {
            if lower.starts_with(prefix) {
                current = current[prefix.len()..].trim_start();
                matched = true;
                break;
            }
            if current.starts_with(prefix) {
                current = current[prefix.len()..].trim_start();
                matched = true;
                break;
            }
        }
        if !matched {
            return current;
        }
    }
}

fn strip_markdown_links_and_emphasis(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        // Markdown link `[label](url)` -> `label`.
        if chars[i] == '['
            && let Some(close_bracket) = chars[i + 1..].iter().position(|c| *c == ']')
        {
            let mid = i + 1 + close_bracket;
            if mid + 1 < chars.len()
                && chars[mid + 1] == '('
                && let Some(close_paren) = chars[mid + 2..].iter().position(|c| *c == ')')
            {
                for ch in &chars[i + 1..mid] {
                    if !matches!(ch, '*' | '`' | '_') {
                        out.push(*ch);
                    }
                }
                i = mid + 2 + close_paren + 1;
                continue;
            }
        }
        if matches!(chars[i], '*' | '`') {
            i += 1;
            continue;
        }
        // Strip doubled `__` emphasis markers while preserving underscores inside tokens.
        if chars[i] == '_' && chars.get(i + 1) == Some(&'_') {
            i += 2;
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn strip_machine_tokens(input: &str) -> String {
    let mut kept = Vec::new();
    for raw_token in input.split_whitespace() {
        let token =
            raw_token.trim_matches(|c: char| matches!(c, '(' | ')' | '[' | ']' | ',' | ';'));
        let lower = token.to_ascii_lowercase();
        if lower.starts_with("sha256:")
            || lower.starts_with("deliverycontract=")
            || lower.starts_with("delivery_contract=")
            || is_uuid(&lower)
            || is_hex_digest(&lower)
        {
            continue;
        }
        if let Some(base) = strip_absolute_user_path(raw_token) {
            if !base.is_empty() {
                kept.push(base);
            }
            continue;
        }
        kept.push(raw_token);
    }
    kept.join(" ")
}

fn strip_absolute_user_path(token: &str) -> Option<&str> {
    if token.starts_with("/Users/") || token.starts_with("/home/") || token.starts_with("/private/")
    {
        let last = token.rsplit('/').next().unwrap_or("");
        return Some(last);
    }
    None
}

fn is_uuid(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 36 {
        return false;
    }
    for (idx, byte) in b.iter().enumerate() {
        if matches!(idx, 8 | 13 | 18 | 23) {
            if *byte != b'-' {
                return false;
            }
        } else if !byte.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

fn is_hex_digest(s: &str) -> bool {
    matches!(s.len(), 32 | 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn take_first_sentence(input: &str) -> &str {
    for (idx, ch) in input.char_indices() {
        if matches!(ch, '。' | '！' | '？' | '；' | '\n' | '\r') {
            return input[..idx].trim();
        }
        if ch == '.' {
            let next_is_space_or_end = input[idx + 1..]
                .chars()
                .next()
                .is_none_or(char::is_whitespace);
            let width_so_far = display_width(&input[..idx]);
            if next_is_space_or_end && width_so_far >= 6.0 {
                return input[..idx].trim();
            }
        }
    }
    input.trim()
}

fn trim_edge_punctuation(input: &str) -> &str {
    input.trim_matches(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '·' | '-' | '—' | '–' | ':' | '：' | ';' | '；' | ',' | '，'
            )
    })
}

fn is_cjk(ch: char) -> bool {
    matches!(
        ch as u32,
        0x2E80..=0x9FFF | 0xF900..=0xFAFF | 0xFF00..=0xFFEF | 0xAC00..=0xD7AF
    )
}

fn char_display_width(ch: char) -> f32 {
    if ch.is_ascii() { 0.5 } else { 1.0 }
}

fn display_width(s: &str) -> f32 {
    s.chars().map(char_display_width).sum()
}

fn truncate_display_width(s: &str, max_width: f32) -> String {
    if display_width(s) <= max_width {
        return s.to_owned();
    }
    let budget = max_width - 1.0;
    let mut width = 0.0f32;
    let mut out = String::new();
    for ch in s.chars() {
        let w = char_display_width(ch);
        if width + w > budget {
            break;
        }
        out.push(ch);
        width += w;
    }
    let trimmed = out.trim_end_matches(|c: char| c.is_whitespace() || c == '·' || c == '-');
    format!("{trimmed}…")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_worker_title_wins_and_strips_status_suffix() {
        let title = derive_worker_title(&WorkerTitleInput {
            explicit_worker_title: Some("  排查登录态失效与竞态 · 需要拍板  "),
            plan_title: Some("总任务书标题"),
            matter_title: Some("总任务书标题"),
            brief: Some("另一段说明"),
            attempt_no: Some(2),
            sibling_run_count: 3,
            engine_label: Some("codex"),
            ..Default::default()
        });
        assert_eq!(title, "排查登录态失效与竞态");
    }

    #[test]
    fn skips_plan_title_equal_to_matter_title_when_multiple_runs_exist() {
        let title = derive_worker_title(&WorkerTitleInput {
            plan_title: Some("排查 #68 查看变更对比"),
            matter_title: Some("排查 #68 查看变更对比"),
            brief: Some("Objective: 对比 r41 源码核实 diff 索引逻辑。更多后续细节。"),
            attempt_no: Some(2),
            sibling_run_count: 3,
            engine_label: Some("codex"),
            ..Default::default()
        });
        assert_eq!(title, "对比 r41 源码核实 diff 索引逻辑");
    }

    #[test]
    fn strips_boilerplate_markdown_uuid_sha_and_paths() {
        let raw = "---\ndeliveryContract=research_report\nFollow the registered Matter specification (sha256:0123456789abcdef).\n# **Goal:** 核查 [变更模块](https://example.com) 123e4567-e89b-12d3-a456-426614174000 /Users/demo/repo/changes.rs。\n第二句";
        assert_eq!(
            clean_worker_title_candidate(raw).as_deref(),
            Some("核查 变更模块 changes.rs")
        );
    }

    #[test]
    fn rejects_generic_labels_and_raw_snake_case_enums() {
        for bad in [
            "执行现场",
            "查看执行现场",
            "执行助手",
            "worker",
            "parent_bot",
            "main_bot",
            "Matter work",
            "Matter handoff",
            "read_only_research",
            "123e4567-e89b-12d3-a456-426614174000",
            "d912dcbac357cc65299373f199b20a5e0838ff04e9a87c1ed2c83a486d1c7025",
            "Carry out the Matter goal.",
        ] {
            assert_eq!(
                clean_worker_title_candidate(bad),
                None,
                "should reject {bad}"
            );
        }
        let fallback = derive_worker_title(&WorkerTitleInput {
            explicit_worker_title: Some("执行现场"),
            plan_title: Some("worker"),
            matter_title: Some("Matter work"),
            instruction: Some("Carry out the Matter goal."),
            attempt_no: Some(3),
            sibling_run_count: 3,
            engine_label: Some("claude_code"),
            ..Default::default()
        });
        assert_eq!(fallback, "第 3 轮 · Claude Code");
    }

    #[test]
    fn truncates_cjk_and_mixed_titles_safely_at_28_display_units() {
        let long_zh =
            "这是一条非常非常非常非常非常非常非常非常非常非常非常非常非常长的工作线程说明文字";
        let got = clean_worker_title_candidate(long_zh).unwrap();
        assert!(got.ends_with('…'));
        assert!(display_width(&got) <= 28.0);
        let mixed = "Verify Codex/Claude/ACP readonly parity across all sibling worktrees and report findings clearly";
        let got_mixed = clean_worker_title_candidate(mixed).unwrap();
        assert!(got_mixed.ends_with('…'));
        assert!(display_width(&got_mixed) <= 28.0);
    }

    #[test]
    fn single_run_falls_back_to_cleaned_matter_title_when_brief_generic() {
        let got = derive_worker_title(&WorkerTitleInput {
            matter_title: Some("补充 Windows 打包单测 · 执行中"),
            instruction: Some("Follow the registered Matter specification (sha256:abcdef123456)."),
            sibling_run_count: 1,
            attempt_no: Some(1),
            engine_label: Some("codex"),
            ..Default::default()
        });
        assert_eq!(got, "补充 Windows 打包单测");
    }

    #[test]
    fn delivery_contract_inline_instruction_is_preserved() {
        let got = clean_worker_title_candidate(
            "deliveryContract=\"research_report\"\n核查四引擎只读 Git 工具平权门禁",
        );
        assert_eq!(got.as_deref(), Some("核查四引擎只读 Git 工具平权门禁"));
    }
}
