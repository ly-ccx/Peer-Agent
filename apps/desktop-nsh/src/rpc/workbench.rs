//! Strongly typed Wave 3 Workbench RPC payloads & decoders for:
//! - Workspace directory tree & scoped file reading (`fs.read_dir`, `file.read`)
//! - One-time external read-only preview gate (`file.request_preview`, `file.revoke_preview`)
//! - Git status & diff comparison (`project.git.status`, `git.diff`, `git.diff_range`)
//! - Versioned Pages (`page.list`, `page.get`, `page.revisions`)
//! - ResourceEdit draft & optimistic baseline submission (`resource_edit.*`)
//! - OpenUI interactive results & cleanup receipts (`interactive_results.*`)
//! - Unified & split diff parser feeding the virtualized 5,000+ line `DiffView`.

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Single directory tree item returned by `fs.read_dir`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FsDirEntry {
    pub name: String,
    pub is_dir: bool,
    pub abs_path: String,
    #[serde(default)]
    pub rel_path: String,
    #[serde(default)]
    pub depth: usize,
    #[serde(default)]
    pub git_status: Option<String>,
}

/// Decoded response from `fs.read_dir`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ReadDirResponse {
    pub ok: bool,
    pub status: String,
    pub entries: Vec<FsDirEntry>,
    pub truncated: bool,
    pub resolved_path: Option<String>,
}

/// Decoded response from `file.read`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ReadFileResponse {
    pub ok: bool,
    pub status: String,
    pub content: String,
    pub resolved_path: String,
    pub resource_id: Option<String>,
    pub content_version: Option<String>,
    pub truncated: bool,
    pub is_binary: bool,
}

/// Pending one-time external read-only preview confirmation request (`ExternalPreviewGate`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalPreviewRequest {
    pub workspace_id: String,
    pub workspace_root: String,
    pub requested_path: String,
    pub canonical_path: String,
    pub challenge: Option<String>,
    pub approved_token: Option<String>,
    pub approved: bool,
}

/// Single Git changed file summary for the `Changes` tab.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitChangedFile {
    pub path: String,
    pub status: String,
    pub insertions: usize,
    pub deletions: usize,
    #[serde(default)]
    pub staged: bool,
}

/// Aggregated Git changes & diff payload for one workspace or managed worktree.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GitChangesSnapshot {
    pub ok: bool,
    pub repo_name: String,
    pub branch: String,
    pub base_ref: String,
    pub base_sha: String,
    pub head_sha: String,
    pub files: Vec<GitChangedFile>,
    pub patch_text: String,
    pub pre_merge_ready: bool,
}

/// Page format matching `peer_protocol::pages::PageFormat`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkbenchPageFormat {
    #[default]
    Markdown,
    HtmlCanvas,
}

/// Single versioned Page summary (`page.list`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkbenchPageSummary {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub format: WorkbenchPageFormat,
    #[serde(default)]
    pub revision: u64,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub archived: bool,
}

/// Single historical revision metadata (`page.revisions`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkbenchPageRevision {
    pub revision: u64,
    pub title: String,
    pub format: WorkbenchPageFormat,
    pub sha256: String,
    pub updated_at: String,
    pub content: String,
}

/// Hydrated Page body + revision history.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WorkbenchPageDetail {
    pub summary: WorkbenchPageSummary,
    pub content: String,
    pub revisions: Vec<WorkbenchPageRevision>,
    pub comparing_revision: Option<u64>,
}

/// ResourceEdit draft & optimistic baseline submission state (`resource_edit.*`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ResourceEditDraftState {
    pub draft_id: String,
    pub workspace_id: String,
    pub path: String,
    pub base_version: String,
    pub base_text: String,
    pub draft_text: String,
    pub revision: u64,
    pub active: bool,
    pub dirty: bool,
    pub conflict_detected: bool,
    pub conflict_remote_version: Option<String>,
    pub conflict_remote_text: Option<String>,
    pub last_receipt: Option<String>,
    pub last_error: Option<String>,
}

impl ResourceEditDraftState {
    /// Opens a fresh draft bound to an immutable baseline content version.
    pub fn open(
        draft_id: impl Into<String>,
        workspace_id: impl Into<String>,
        path: impl Into<String>,
        base_version: impl Into<String>,
        base_text: impl Into<String>,
    ) -> Self {
        let base = base_text.into();
        Self {
            draft_id: draft_id.into(),
            workspace_id: workspace_id.into(),
            path: path.into(),
            base_version: base_version.into(),
            draft_text: base.clone(),
            base_text: base,
            revision: 1,
            active: true,
            dirty: false,
            conflict_detected: false,
            conflict_remote_version: None,
            conflict_remote_text: None,
            last_receipt: None,
            last_error: None,
        }
    }

    /// Updates draft text locally and advances draft revision when modified.
    pub fn update_text(&mut self, next_text: String) {
        self.dirty = next_text != self.base_text;
        self.draft_text = next_text;
        self.revision = self.revision.saturating_add(1);
        self.last_error = None;
    }

    /// Counts changed lines relative to baseline text for the uncommitted badge.
    pub fn uncommitted_line_delta(&self) -> usize {
        if !self.dirty {
            return 0;
        }
        let base_lines: Vec<&str> = self.base_text.lines().collect();
        let next_lines: Vec<&str> = self.draft_text.lines().collect();
        let max_len = base_lines.len().max(next_lines.len());
        let mut changed = 0usize;
        for idx in 0..max_len {
            if base_lines.get(idx) != next_lines.get(idx) {
                changed += 1;
            }
        }
        changed.max(1)
    }

    /// Executes optimistic baseline verification before committing edits:
    /// refuses to overwrite silently if `observed_disk_version` diverged from `self.base_version`.
    pub fn verify_and_commit(
        &mut self,
        observed_disk_version: &str,
        observed_disk_text: Option<&str>,
        new_version: impl Into<String>,
    ) -> Result<String, String> {
        if observed_disk_version != self.base_version {
            self.conflict_detected = true;
            self.conflict_remote_version = Some(observed_disk_version.to_owned());
            self.conflict_remote_text = observed_disk_text.map(str::to_owned);
            let msg = format!(
                "RESOURCE_EDIT_VERSION_CHANGED: expected {}, observed {}",
                self.base_version, observed_disk_version
            );
            self.last_error = Some(msg.clone());
            return Err(msg);
        }
        let committed_version = new_version.into();
        self.base_version = committed_version.clone();
        self.base_text = self.draft_text.clone();
        self.dirty = false;
        self.conflict_detected = false;
        self.conflict_remote_version = None;
        self.conflict_remote_text = None;
        self.last_error = None;
        let receipt = format!("committed:{}", short_version_tag(&committed_version));
        self.last_receipt = Some(receipt.clone());
        Ok(receipt)
    }
}

/// Short human-readable version hash tag (`sha256:abcdef12` -> `abcdef12`).
pub fn short_version_tag(version: &str) -> String {
    let trimmed = version.strip_prefix("sha256:").unwrap_or(version).trim();
    trimmed.chars().take(8).collect()
}

/// OpenUI structured field row rendered natively in the Preview / OpenUI view.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OpenUiFieldRow {
    pub key: String,
    pub label: String,
    pub value: String,
    pub status_tag: Option<String>,
}

/// Native OpenUI interactive result card state (`interactive_results.*`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OpenUiResultState {
    pub result_id: String,
    pub title: String,
    pub content_version: String,
    pub summary: String,
    pub status: String,
    pub fields: Vec<OpenUiFieldRow>,
    pub cleanup_receipt: Option<String>,
    pub cleaned: bool,
}

/// Structured plan milestone item for the Workbench `Plan` tab.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WorkbenchPlanItem {
    pub id: String,
    pub title: String,
    pub done: bool,
    pub verification_note: Option<String>,
}

/// Open document state in the Workbench `Documents` tab.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WorkbenchDocumentState {
    pub path: String,
    pub display_name: String,
    pub language: String,
    pub content: String,
    pub base_version: String,
    pub is_markdown: bool,
    pub is_external_readonly: bool,
    pub diff_patch: String,
}

/// Structured selection feedback injected from Workbench / DiffView into Chat Composer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectionFeedbackItem {
    pub file_path: String,
    pub start_line: u32,
    pub end_line: u32,
    pub excerpt: String,
    pub comment: String,
    pub source_label: String,
}

impl SelectionFeedbackItem {
    pub fn format_quote_excerpt(&self) -> String {
        let range = if self.start_line == self.end_line {
            format!("L{}", self.start_line)
        } else {
            format!("L{}-L{}", self.start_line, self.end_line)
        };
        let snippet: String = self.excerpt.trim().chars().take(120).collect();
        if self.comment.trim().is_empty() {
            format!("[{} {}] {}", self.file_path, range, snippet)
        } else {
            format!(
                "[{} {}] {} — {}",
                self.file_path,
                range,
                self.comment.trim(),
                snippet
            )
        }
    }
}

/// Expanded offline Canvas artifact hosted full-width inside Workbench `Pages`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ExpandedCanvasArtifact {
    pub title: String,
    pub file_label: Option<String>,
    pub content: String,
    pub is_svg: bool,
}

/// Lightweight single-panel controlled Preview state (ADR 166 D3 — zero multi-tab browser).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ControlledPreviewState {
    pub title: String,
    pub html_content: String,
    pub summary_fallback: String,
    pub mounted: bool,
}

/// Per-workspace Workbench aggregate hydrated into `RuntimeSnapshot`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WorkbenchWorkspaceState {
    pub preview_path: Option<String>,
    pub workspace_root: String,
    pub plan_title: String,
    pub plan_goal: String,
    pub plan_items: Vec<WorkbenchPlanItem>,
    pub dir_entries: Vec<FsDirEntry>,
    pub active_document: Option<WorkbenchDocumentState>,
    pub git_changes: Option<GitChangesSnapshot>,
    pub pages: Vec<WorkbenchPageSummary>,
    pub active_page: Option<WorkbenchPageDetail>,
    pub expanded_canvas: Option<ExpandedCanvasArtifact>,
    pub edit_draft: Option<ResourceEditDraftState>,
    pub openui_results: Vec<OpenUiResultState>,
    pub controlled_preview: Option<ControlledPreviewState>,
    pub pending_external_gate: Option<ExternalPreviewRequest>,
    pub approved_external_paths: Vec<String>,
}

// ============================================================================
// Unified & Split Diff Parser (feeds virtualized 5,000+ line DiffView)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffLineKind {
    FileHeader,
    HunkHeader,
    Context,
    Added,
    Removed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLineRow {
    pub id: usize,
    pub file_path: String,
    pub old_line: Option<u32>,
    pub new_line: Option<u32>,
    pub kind: DiffLineKind,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffSplitRow {
    pub id: usize,
    pub file_path: String,
    pub is_header: bool,
    pub header_text: String,
    pub left_line: Option<u32>,
    pub left_kind: DiffLineKind,
    pub left_text: String,
    pub right_line: Option<u32>,
    pub right_kind: DiffLineKind,
    pub right_text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ParsedDiffDocument {
    pub rows: Vec<DiffLineRow>,
    pub insertions: usize,
    pub deletions: usize,
    pub files: Vec<String>,
}

/// Parses a standard unified Git diff patch into indexed virtualizable rows with line numbers.
pub fn parse_unified_diff(patch: &str) -> ParsedDiffDocument {
    let mut rows = Vec::new();
    let mut files = Vec::new();
    let mut insertions = 0usize;
    let mut deletions = 0usize;
    let mut current_file = String::new();
    let mut old_ln = 0u32;
    let mut new_ln = 0u32;

    for raw_line in patch.lines() {
        if let Some(rest) = raw_line.strip_prefix("diff --git ") {
            let path = rest
                .split_whitespace()
                .last()
                .map(|p| p.strip_prefix("b/").unwrap_or(p))
                .unwrap_or(rest)
                .to_owned();
            current_file = path.clone();
            if !files.contains(&path) {
                files.push(path);
            }
            let id = rows.len();
            rows.push(DiffLineRow {
                id,
                file_path: current_file.clone(),
                old_line: None,
                new_line: None,
                kind: DiffLineKind::FileHeader,
                text: current_file.clone(),
            });
            continue;
        }
        if raw_line.starts_with("--- ")
            || raw_line.starts_with("+++ ")
            || raw_line.starts_with("index ")
        {
            if let Some(after) = raw_line.strip_prefix("+++ b/")
                && current_file.is_empty()
            {
                current_file = after.to_owned();
                if !files.contains(&current_file) {
                    files.push(current_file.clone());
                }
            }
            continue;
        }
        if raw_line.starts_with("@@ ") {
            let (o, n) = parse_hunk_header_starts(raw_line);
            old_ln = o;
            new_ln = n;
            let id = rows.len();
            rows.push(DiffLineRow {
                id,
                file_path: current_file.clone(),
                old_line: None,
                new_line: None,
                kind: DiffLineKind::HunkHeader,
                text: raw_line.to_owned(),
            });
            continue;
        }

        if let Some(added) = raw_line.strip_prefix('+') {
            insertions += 1;
            let id = rows.len();
            let line_no = new_ln.max(1);
            new_ln = line_no.saturating_add(1);
            rows.push(DiffLineRow {
                id,
                file_path: current_file.clone(),
                old_line: None,
                new_line: Some(line_no),
                kind: DiffLineKind::Added,
                text: added.to_owned(),
            });
        } else if let Some(removed) = raw_line.strip_prefix('-') {
            deletions += 1;
            let id = rows.len();
            let line_no = old_ln.max(1);
            old_ln = line_no.saturating_add(1);
            rows.push(DiffLineRow {
                id,
                file_path: current_file.clone(),
                old_line: Some(line_no),
                new_line: None,
                kind: DiffLineKind::Removed,
                text: removed.to_owned(),
            });
        } else {
            let ctx = raw_line.strip_prefix(' ').unwrap_or(raw_line);
            let id = rows.len();
            let o = old_ln.max(1);
            let n = new_ln.max(1);
            old_ln = o.saturating_add(1);
            new_ln = n.saturating_add(1);
            rows.push(DiffLineRow {
                id,
                file_path: current_file.clone(),
                old_line: Some(o),
                new_line: Some(n),
                kind: DiffLineKind::Context,
                text: ctx.to_owned(),
            });
        }
    }

    ParsedDiffDocument {
        rows,
        insertions,
        deletions,
        files,
    }
}

/// Converts unified diff rows into aligned side-by-side split rows.
pub fn build_split_rows(rows: &[DiffLineRow]) -> Vec<DiffSplitRow> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < rows.len() {
        let row = &rows[i];
        match row.kind {
            DiffLineKind::FileHeader | DiffLineKind::HunkHeader => {
                out.push(DiffSplitRow {
                    id: out.len(),
                    file_path: row.file_path.clone(),
                    is_header: true,
                    header_text: row.text.clone(),
                    left_line: None,
                    left_kind: row.kind,
                    left_text: String::new(),
                    right_line: None,
                    right_kind: row.kind,
                    right_text: String::new(),
                });
                i += 1;
            }
            DiffLineKind::Context => {
                out.push(DiffSplitRow {
                    id: out.len(),
                    file_path: row.file_path.clone(),
                    is_header: false,
                    header_text: String::new(),
                    left_line: row.old_line,
                    left_kind: DiffLineKind::Context,
                    left_text: row.text.clone(),
                    right_line: row.new_line,
                    right_kind: DiffLineKind::Context,
                    right_text: row.text.clone(),
                });
                i += 1;
            }
            DiffLineKind::Removed | DiffLineKind::Added => {
                let mut dels = Vec::new();
                let mut adds = Vec::new();
                while i < rows.len() && rows[i].kind == DiffLineKind::Removed {
                    dels.push(&rows[i]);
                    i += 1;
                }
                while i < rows.len() && rows[i].kind == DiffLineKind::Added {
                    adds.push(&rows[i]);
                    i += 1;
                }
                let pairs = dels.len().max(adds.len());
                for k in 0..pairs {
                    let left = dels.get(k).copied();
                    let right = adds.get(k).copied();
                    let fp = left
                        .or(right)
                        .map(|r| r.file_path.clone())
                        .unwrap_or_default();
                    out.push(DiffSplitRow {
                        id: out.len(),
                        file_path: fp,
                        is_header: false,
                        header_text: String::new(),
                        left_line: left.and_then(|r| r.old_line),
                        left_kind: left
                            .map(|_| DiffLineKind::Removed)
                            .unwrap_or(DiffLineKind::Context),
                        left_text: left.map(|r| r.text.clone()).unwrap_or_default(),
                        right_line: right.and_then(|r| r.new_line),
                        right_kind: right
                            .map(|_| DiffLineKind::Added)
                            .unwrap_or(DiffLineKind::Context),
                        right_text: right.map(|r| r.text.clone()).unwrap_or_default(),
                    });
                }
            }
        }
    }
    out
}

fn parse_hunk_header_starts(header: &str) -> (u32, u32) {
    let mut old_start = 1u32;
    let mut new_start = 1u32;
    for tok in header.split_whitespace() {
        if let Some(rest) = tok.strip_prefix('-')
            && let Some(first) = rest.split(',').next()
            && let Ok(n) = first.parse::<u32>()
        {
            old_start = n;
        } else if let Some(rest) = tok.strip_prefix('+')
            && let Some(first) = rest.split(',').next()
            && let Ok(n) = first.parse::<u32>()
        {
            new_start = n;
        }
    }
    (old_start, new_start)
}

/// Computes a unified diff patch between two text snapshots (used for revision diff & edit conflicts).
pub fn build_simple_unified_diff(path: &str, old_text: &str, new_text: &str) -> String {
    let old_lines: Vec<&str> = old_text.lines().collect();
    let new_lines: Vec<&str> = new_text.lines().collect();
    let mut out = format!(
        "diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n@@ -1,{} +1,{} @@\n",
        old_lines.len(),
        new_lines.len()
    );
    let max_len = old_lines.len().max(new_lines.len());
    for i in 0..max_len {
        match (old_lines.get(i), new_lines.get(i)) {
            (Some(a), Some(b)) if a == b => {
                out.push(' ');
                out.push_str(a);
                out.push('\n');
            }
            (Some(a), Some(b)) => {
                out.push('-');
                out.push_str(a);
                out.push('\n');
                out.push('+');
                out.push_str(b);
                out.push('\n');
            }
            (Some(a), None) => {
                out.push('-');
                out.push_str(a);
                out.push('\n');
            }
            (None, Some(b)) => {
                out.push('+');
                out.push_str(b);
                out.push('\n');
            }
            (None, None) => {}
        }
    }
    out
}

/// Decodes `fs.read_dir` JSON response.
pub fn decode_read_dir(raw: &Value, root_prefix: &str) -> ReadDirResponse {
    let ok = raw.get("ok").and_then(Value::as_bool).unwrap_or(false);
    let status = raw
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or(if ok { "ok" } else { "error" })
        .to_owned();
    let truncated = raw
        .get("truncated")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let resolved_path = raw
        .get("resolvedPath")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let entries = raw
        .get("entries")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    let name = item.get("name").and_then(Value::as_str)?.to_owned();
                    let is_dir = item.get("isDir").and_then(Value::as_bool).unwrap_or(false);
                    let abs_path = item
                        .get("absPath")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let rel_path = if root_prefix.is_empty() {
                        name.clone()
                    } else {
                        let norm_abs = abs_path.replace('\\', "/");
                        let norm_root = root_prefix.replace('\\', "/");
                        let trimmed_root = norm_root.trim_end_matches('/');
                        norm_abs
                            .strip_prefix(trimmed_root)
                            .map(|s| s.trim_start_matches('/').to_owned())
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| name.clone())
                    };
                    let depth = rel_path.matches('/').count();
                    Some(FsDirEntry {
                        name,
                        is_dir,
                        abs_path,
                        rel_path,
                        depth,
                        git_status: None,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    ReadDirResponse {
        ok,
        status,
        entries,
        truncated,
        resolved_path,
    }
}

/// Decodes `file.read` JSON response.
pub fn decode_file_read(raw: &Value) -> ReadFileResponse {
    let ok = raw.get("ok").and_then(Value::as_bool).unwrap_or(false);
    let status = raw
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or(if ok { "ok" } else { "error" })
        .to_owned();
    let content = raw
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let resolved_path = raw
        .get("resolvedPath")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let identity = raw.get("identity");
    let resource_id = identity
        .and_then(|i| i.get("resourceId"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let content_version = identity
        .and_then(|i| i.get("contentVersion"))
        .or_else(|| raw.get("contentVersion"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let truncated = raw
        .get("truncated")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let is_binary = status == "binary"
        || raw
            .get("isBinary")
            .and_then(Value::as_bool)
            .unwrap_or(false);
    ReadFileResponse {
        ok,
        status,
        content,
        resolved_path,
        resource_id,
        content_version,
        truncated,
        is_binary,
    }
}

/// Decodes `page.list` response.
pub fn decode_page_list(raw: &Value) -> Vec<WorkbenchPageSummary> {
    raw.get("pages")
        .or_else(|| raw.get("items"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|p| {
                    let id = p.get("id").and_then(Value::as_str)?.to_owned();
                    let title = p
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or(&id)
                        .to_owned();
                    let format = match p.get("format").and_then(Value::as_str) {
                        Some("html_canvas") => WorkbenchPageFormat::HtmlCanvas,
                        _ => WorkbenchPageFormat::Markdown,
                    };
                    Some(WorkbenchPageSummary {
                        id,
                        title,
                        format,
                        revision: p.get("revision").and_then(Value::as_u64).unwrap_or(1),
                        updated_at: p
                            .get("updatedAt")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned(),
                        pinned: p.get("pinned").and_then(Value::as_bool).unwrap_or(false),
                        archived: p.get("archived").and_then(Value::as_bool).unwrap_or(false),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Infers syntax highlighter language tag from file extension.
pub fn detect_language_from_path(path: &str) -> &'static str {
    let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "rs" => "rust",
        "ts" | "mts" => "typescript",
        "tsx" => "tsx",
        "js" | "mjs" | "cjs" => "javascript",
        "jsx" => "jsx",
        "json" => "json",
        "toml" => "toml",
        "yaml" | "yml" => "yaml",
        "md" | "markdown" => "markdown",
        "py" => "python",
        "sql" => "sql",
        "sh" | "zsh" | "bash" => "bash",
        "css" => "css",
        "html" | "htm" => "html",
        "svg" | "xml" => "xml",
        _ => "text",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unified_diff_parser_tracks_line_numbers_and_builds_split_pairs() {
        let patch = concat!(
            "diff --git a/src/lib.rs b/src/lib.rs\n",
            "--- a/src/lib.rs\n",
            "+++ b/src/lib.rs\n",
            "@@ -10,4 +10,5 @@ pub fn demo() {\n",
            " let a = 1;\n",
            "-let b = 2;\n",
            "+let b = 20;\n",
            "+let c = 30;\n",
            " return a + b;\n",
        );
        let parsed = parse_unified_diff(patch);
        assert_eq!(parsed.files, vec!["src/lib.rs"]);
        assert_eq!(parsed.insertions, 2);
        assert_eq!(parsed.deletions, 1);
        assert_eq!(parsed.rows.len(), 7);
        assert_eq!(parsed.rows[2].old_line, Some(10));
        assert_eq!(parsed.rows[2].new_line, Some(10));
        assert_eq!(parsed.rows[3].old_line, Some(11));
        assert_eq!(parsed.rows[3].new_line, None);
        assert_eq!(parsed.rows[4].old_line, None);
        assert_eq!(parsed.rows[4].new_line, Some(11));

        let split = build_split_rows(&parsed.rows);
        assert!(split.len() < parsed.rows.len());
        assert_eq!(split[3].left_text, "let b = 2;");
        assert_eq!(split[3].right_text, "let b = 20;");
        assert_eq!(split[4].left_text, "");
        assert_eq!(split[4].right_text, "let c = 30;");
    }

    #[test]
    fn resource_edit_draft_rejects_baseline_version_conflict_without_overwriting() {
        let mut draft = ResourceEditDraftState::open(
            "draft-1",
            "ws-1",
            "README.md",
            "sha256:11111111aaaa",
            "line 1\nline 2\n",
        );
        draft.update_text("line 1\nline 2 edited\n".to_owned());
        assert!(draft.dirty);
        assert_eq!(draft.uncommitted_line_delta(), 1);

        let err = draft
            .verify_and_commit(
                "sha256:99999999ffff",
                Some("line 1\nline 2 external edit\n"),
                "sha256:22222222bbbb",
            )
            .expect_err("stale baseline must fail closed");
        assert!(err.contains("RESOURCE_EDIT_VERSION_CHANGED"));
        assert!(draft.conflict_detected);
        assert_eq!(draft.base_version, "sha256:11111111aaaa");
        assert!(draft.dirty);

        let ok = draft
            .verify_and_commit("sha256:11111111aaaa", None, "sha256:22222222bbbb")
            .expect("matching baseline commits cleanly");
        assert!(ok.contains("22222222"));
        assert!(!draft.dirty);
        assert!(!draft.conflict_detected);
    }
}
