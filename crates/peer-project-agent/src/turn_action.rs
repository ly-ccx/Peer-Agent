//! Compact, desensitized facts from tools that actually succeeded in this turn.
//! Stored on `agent_reply.meta` and injected only into the next model view.
use serde::Serialize;
use serde_json::{Value, json};
use std::path::{Component, Path};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct TurnActionFacts {
    pub(crate) steps: u32,
    pages: Vec<PageArtifactFact>,
    files: Vec<String>,
    omitted: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct PageArtifactFact {
    page_id: String,
    title: String,
    format: String,
    revision: u64,
    action: String,
}

impl TurnActionFacts {
    pub(crate) fn observe(
        &mut self,
        workspace: &Path,
        tool: &str,
        status: Option<&str>,
        output: &Value,
        args: &Value,
    ) {
        if tool.is_empty() {
            return;
        }
        self.steps = self.steps.saturating_add(1);
        if !succeeded(status, output) {
            return;
        }
        match tool {
            "create_page" | "update_page" => self.note_page(tool, output),
            "write_file" | "edit_file" | "apply_patch" => self.note_files(workspace, output, args),
            _ => {}
        }
    }

    fn note_page(&mut self, tool: &str, output: &Value) {
        let Some(record) = output.get("record") else {
            return;
        };
        let Some(page_id) = record
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| page_id_ok(id))
        else {
            return;
        };
        let Some(format) = record
            .get("format")
            .and_then(Value::as_str)
            .filter(|format| matches!(*format, "markdown" | "html_canvas"))
        else {
            return;
        };
        let Some(revision) = record
            .get("revision")
            .and_then(Value::as_u64)
            .filter(|revision| *revision >= 1)
        else {
            return;
        };
        let title = sanitize_title(record.get("title").and_then(Value::as_str).unwrap_or(""));
        let title = if title.is_empty() {
            "Untitled".to_owned()
        } else {
            title
        };
        let fact = PageArtifactFact {
            page_id: page_id.to_owned(),
            title,
            format: format.to_owned(),
            revision,
            action: if tool == "update_page" {
                "updated"
            } else {
                "created"
            }
            .to_owned(),
        };
        if let Some(existing) = self
            .pages
            .iter_mut()
            .find(|page| page.page_id == fact.page_id)
        {
            if fact.revision >= existing.revision {
                *existing = fact;
            }
        } else {
            self.pages.push(fact);
        }
    }

    fn note_files(&mut self, workspace: &Path, output: &Value, args: &Value) {
        for path in raw_paths(output, args) {
            let Some(clean) = sanitize_relative(workspace, &path) else {
                continue;
            };
            if self.files.iter().any(|existing| existing == &clean) {
                continue;
            }
            if self.files.len() >= 8 {
                self.omitted = self.omitted.saturating_add(1);
                continue;
            }
            self.files.push(clean);
        }
    }
}

pub(crate) fn stamp_reply(message: &mut Value, facts: &TurnActionFacts) {
    let Some(object) = message.as_object_mut() else {
        return;
    };
    if !object.get("meta").is_some_and(Value::is_object) {
        object.insert("meta".to_owned(), json!({}));
    }
    let Some(meta) = object.get_mut("meta").and_then(Value::as_object_mut) else {
        return;
    };
    let mut summary = json!({
        "toolStepCount": facts.steps,
        "writtenFiles": facts.files,
    });
    if facts.omitted > 0 {
        summary["omittedWrittenFiles"] = json!(facts.omitted);
    }
    meta.insert("turnActionSummary".to_owned(), summary);
    if facts.pages.is_empty() {
        meta.remove("pageArtifacts");
    } else {
        meta.insert(
            "pageArtifacts".to_owned(),
            serde_json::to_value(&facts.pages).unwrap_or_else(|_| json!([])),
        );
    }
}

pub(crate) fn inject_host_fact(content: &str, meta: &Value) -> String {
    let Some(line) = host_fact_line(meta) else {
        return content.to_owned();
    };
    if content.ends_with(line.as_str()) {
        return content.to_owned();
    }
    format!("{content}{line}")
}

fn host_fact_line(meta: &Value) -> Option<String> {
    let summary = meta.get("turnActionSummary")?;
    let steps = summary.get("toolStepCount")?.as_u64()?;
    let mut parts = Vec::new();
    if let Some(pages) = meta.get("pageArtifacts").and_then(Value::as_array) {
        for page in pages {
            let verb = if page["action"] == "updated" {
                "updated"
            } else {
                "created"
            };
            parts.push(format!(
                "{verb} page \"{}\" (id={}, format={}, rev={})",
                page["title"].as_str().unwrap_or(""),
                page["pageId"].as_str().unwrap_or(""),
                page["format"].as_str().unwrap_or(""),
                page["revision"].as_u64().unwrap_or(0)
            ));
        }
    }
    if let Some(files) = summary.get("writtenFiles").and_then(Value::as_array) {
        let names: Vec<&str> = files.iter().filter_map(Value::as_str).take(8).collect();
        if names.len() == 1 {
            parts.push(format!("wrote file {}", names[0]));
        } else if !names.is_empty() {
            parts.push(format!("wrote files {}", names.join(", ")));
        }
    }
    if let Some(omitted) = summary
        .get("omittedWrittenFiles")
        .and_then(Value::as_u64)
        .filter(|count| *count > 0)
    {
        parts.push(format!("{omitted} more files omitted"));
    }
    let line = if !parts.is_empty() {
        format!("\n[Host fact: {}]", parts.join("; "))
    } else if steps == 0 {
        "\n[Host fact: 0 tools executed in this turn]".to_owned()
    } else if steps == 1 {
        "\n[Host fact: 1 tool executed in this turn]".to_owned()
    } else {
        format!("\n[Host fact: {steps} tools executed in this turn]")
    };
    Some(line)
}

fn succeeded(status: Option<&str>, output: &Value) -> bool {
    status == Some("success")
        && output.get("ok") != Some(&json!(false))
        && output.get("success") != Some(&json!(false))
}

fn page_id_ok(id: &str) -> bool {
    let len = id.chars().count();
    (1..=80).contains(&len)
        && id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | ':' | '-'))
}

fn sanitize_title(raw: &str) -> String {
    let mut title = String::new();
    for ch in raw.chars() {
        if ch.is_control() {
            continue;
        }
        title.push(match ch {
            '"' | '[' | ']' | '\\' => ' ',
            other => other,
        });
        if title.chars().count() >= 160 {
            break;
        }
    }
    title.trim().to_owned()
}

fn raw_paths(output: &Value, args: &Value) -> Vec<String> {
    let mut found = false;
    let mut paths = Vec::new();
    if let Some(path) = output.get("path").and_then(Value::as_str) {
        found = true;
        paths.push(path.to_owned());
    } else if output.get("path").is_some() {
        found = true;
    }
    if let Some(files) = output.get("files").and_then(Value::as_array) {
        found = true;
        for file in files {
            if let Some(path) = file
                .as_str()
                .or_else(|| file.get("path").and_then(Value::as_str))
            {
                paths.push(path.to_owned());
            }
        }
    }
    if let Some(list) = output.get("paths").and_then(Value::as_array) {
        found = true;
        for path in list {
            if let Some(path) = path.as_str() {
                paths.push(path.to_owned());
            }
        }
    }
    if !found && let Some(path) = args.get("path").and_then(Value::as_str) {
        paths.push(path.to_owned());
    }
    paths
}

fn sanitize_relative(workspace: &Path, raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 512 || trimmed.chars().any(char::is_control) {
        return None;
    }
    if trimmed.contains("://") {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    for needle in ["api_key=", "apikey=", "secret=", "password=", "token="] {
        if lower.contains(needle) {
            return None;
        }
    }
    if lower.match_indices("sk-").any(|(start, _)| {
        start == 0 || {
            let previous = lower.as_bytes()[start - 1];
            !previous.is_ascii_alphanumeric() && previous != b'_'
        }
    }) {
        return None;
    }
    let candidate = Path::new(trimmed);
    let relative = if candidate.is_absolute() {
        candidate.strip_prefix(workspace).ok()?
    } else {
        candidate
    };
    if relative.components().any(|component| {
        matches!(
            component,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    }) {
        return None;
    }
    let parts: Vec<String> = relative
        .components()
        .filter_map(|component| match component {
            Component::Normal(part) => Some(part.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    if parts.is_empty() {
        return None;
    }
    let joined = parts.join("/");
    if joined.len() > 180 {
        return None;
    }
    Some(joined)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn artifact_paths_keep_identifier_suffixes_and_hide_credential_prefixes() {
        let workspace = Path::new("/workspace");
        for path in [
            "PeerAgent/task/task-b0b7afae640a1d10",
            "PeerAgent/task/task-ead11f777c170a12",
            "disk-1234567890abcdef",
            "mask-0123456789abcdef",
        ] {
            assert_eq!(sanitize_relative(workspace, path).as_deref(), Some(path));
        }
        for path in ["sk-0123456789abcdef", "data/sk-proj-0123456789abcdef"] {
            assert_eq!(sanitize_relative(workspace, path), None);
        }
    }

    #[test]
    fn page_artifacts_keep_the_latest_revision_and_drop_secrets() {
        let secret = "sk-live-SHOULD-NOT-LEAK";
        let workspace = Path::new("/workspace");
        let mut facts = TurnActionFacts::default();
        facts.observe(
            workspace,
            "create_page",
            Some("success"),
            &json!({"ok": true, "record": {"id": "01d249b0-page", "title": "设置界面重设计 · \"表面层\" Demo", "format": "html_canvas", "revision": 1}, "content": secret}),
            &json!({"content": secret}),
        );
        facts.observe(
            workspace,
            "update_page",
            Some("success"),
            &json!({"ok": true, "record": {"id": "01d249b0-page", "title": "设置界面重设计 · 表面层 Demo", "format": "html_canvas", "revision": 2}}),
            &json!({}),
        );
        facts.observe(
            workspace,
            "create_page",
            Some("failed"),
            &json!({"ok": false, "record": {"id": "other-page", "title": "Nope", "format": "markdown", "revision": 1}}),
            &json!({}),
        );
        facts.observe(
            workspace,
            "write_file",
            Some("success"),
            &json!({"path": "settings-redesign-demo.html", "content": secret, "stdout": secret}),
            &json!({"path": "ignored-because-output-has-path.html", "content": secret, "env": format!("API_KEY={secret}")}),
        );
        let mut message = json!({"role": "assistant", "kind": "agent_reply", "content": "设计稿已经放进文档库。"});
        stamp_reply(&mut message, &facts);
        assert_eq!(message["content"], "设计稿已经放进文档库。");
        assert_eq!(
            message["meta"]["pageArtifacts"].as_array().unwrap().len(),
            1
        );
        assert_eq!(message["meta"]["pageArtifacts"][0]["revision"], 2);
        assert_eq!(message["meta"]["pageArtifacts"][0]["action"], "updated");
        assert_eq!(
            message["meta"]["pageArtifacts"][0]["title"],
            "设置界面重设计 · 表面层 Demo"
        );
        assert_eq!(
            message["meta"]["turnActionSummary"]["writtenFiles"][0],
            "settings-redesign-demo.html"
        );
        let encoded = serde_json::to_string(&message).unwrap();
        assert!(!encoded.contains(secret));
        assert!(!encoded.contains("API_KEY"));
        assert!(!encoded.contains("ignored-because-output"));
        let live = inject_host_fact(message["content"].as_str().unwrap(), &message["meta"]);
        assert_eq!(
            live,
            "设计稿已经放进文档库。\n[Host fact: updated page \"设置界面重设计 · 表面层 Demo\" (id=01d249b0-page, format=html_canvas, rev=2); wrote file settings-redesign-demo.html]"
        );
        assert_eq!(inject_host_fact(&live, &message["meta"]), live);
    }

    #[test]
    fn zero_tools_and_file_overflow_stay_compact() {
        let mut idle = json!({"content": "我先看一下。"});
        stamp_reply(&mut idle, &TurnActionFacts::default());
        assert_eq!(idle["meta"]["turnActionSummary"]["toolStepCount"], 0);
        assert!(idle.get("pageArtifacts").is_none() || idle["meta"].get("pageArtifacts").is_none());
        assert_eq!(
            inject_host_fact("我先看一下。", &idle["meta"]),
            "我先看一下。\n[Host fact: 0 tools executed in this turn]"
        );

        let workspace = tempfile::tempdir().unwrap();
        let mut safe = TurnActionFacts::default();
        safe.observe(
            workspace.path(),
            "write_file",
            Some("success"),
            &json!({"path": workspace.path().join("kept.txt").display().to_string()}),
            &json!({}),
        );
        safe.observe(
            workspace.path(),
            "write_file",
            Some("success"),
            &json!({"path": "notes/token.txt"}),
            &json!({}),
        );
        safe.observe(
            workspace.path(),
            "edit_file",
            Some("success"),
            &json!({"path": "../secret.txt"}),
            &json!({}),
        );
        safe.observe(
            workspace.path(),
            "write_file",
            Some("success"),
            &json!({"path": "notes/api_key=abc.txt"}),
            &json!({}),
        );
        assert_eq!(
            safe.files,
            vec!["kept.txt".to_owned(), "notes/token.txt".to_owned()]
        );

        let mut facts = TurnActionFacts::default();
        let files: Vec<Value> = (0..9)
            .map(|index| json!({"path": format!("notes/file-{index}.txt")}))
            .collect();
        facts.observe(
            workspace.path(),
            "apply_patch",
            Some("success"),
            &json!({"files": files, "content": "secret=do-not-store"}),
            &json!({"content": "password=hidden"}),
        );
        let mut message = json!({"content": "写了几个文件。"});
        stamp_reply(&mut message, &facts);
        let written = message["meta"]["turnActionSummary"]["writtenFiles"]
            .as_array()
            .unwrap();
        assert_eq!(written.len(), 8);
        assert_eq!(
            message["meta"]["turnActionSummary"]["omittedWrittenFiles"],
            1
        );
        assert_eq!(written[0], "notes/file-0.txt");
        assert!(!written.iter().any(|path| path == "notes/file-8.txt"));
        let encoded = serde_json::to_string(&message).unwrap();
        assert!(!encoded.contains("secret=do-not-store"));
        assert!(!encoded.contains("password=hidden"));
        assert!(
            inject_host_fact("写了几个文件。", &message["meta"]).contains("1 more files omitted")
        );
    }

    #[test]
    fn old_replies_without_a_receipt_are_left_unchanged() {
        assert_eq!(inject_host_fact("plain", &json!({})), "plain");
        assert_eq!(inject_host_fact("plain", &json!(null)), "plain");
    }
}
