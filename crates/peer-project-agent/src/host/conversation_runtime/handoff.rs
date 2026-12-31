//! Public conversation context is distinct from a bounded task pointer pack.
use super::*;

#[derive(Default)]
pub(crate) struct HandoffFacts {
    pub(crate) goal: String,
    pub(crate) decisions: Vec<String>,
    pub(crate) recent: Vec<String>,
    pub(crate) questions: Vec<String>,
    pub(crate) files: Vec<String>,
    pub(super) unsettled: HashMap<String, bool>,
}

// Project public prose before applying the stricter handoff admission rules.
// Never infer a goal from assistant narration when a user message is withheld.
fn handoff_prose(raw: &str) -> String {
    static INTERNAL: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?is)<(?:think|thinking|analysis|reasoning|permission_?grant|approval)\b[^>]*>.*?(?:</(?:think|thinking|analysis|reasoning|permission_?grant|approval)>|\z)").expect("internal blocks")
    });
    let text = peer_store::memory_markdown::redact_credential_text(
        &INTERNAL.replace_all(raw, "[omitted]"),
    );
    if admits_handoff_text(&text) {
        return text;
    }
    // The shared redactor retains the label of a redacted assignment.
    // Remove the assignment as a whole before rechecking the full text.
    // Never split or reassemble a potential multiline secret on line breaks.
    static ASSIGNMENT: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)\b[A-Z_][A-Z_0-9]*=\[REDACTED(?:_[A-Z_]+)?\]")
            .expect("redaction label")
    });
    let safe = ASSIGNMENT.replace_all(&text, "[omitted]");
    if admits_handoff_text(&safe) {
        safe.into_owned()
    } else {
        "[sensitive context omitted]".into()
    }
}

pub(crate) fn admit_model_summary(text: &str) -> bool {
    !text.trim().is_empty() && handoff_prose(text) == text && admits_handoff_text(text)
}

impl HandoffFacts {
    pub(crate) fn decode(workspace: &str, row: Value) -> db::Result<Option<Value>> {
        use crate::vnext::conversation::{Decoded, decode};
        match decode(workspace, row) {
            Decoded::Message(message) => Ok(Some(message)),
            Decoded::Skip => Ok(None),
            Decoded::Unsupported => Err(db::Error::Corrupt),
        }
    }

    pub(crate) fn read(
        kernel: &db::MatterKernelV10,
        home: &Path,
        workspace: &str,
        bot: &str,
        logical: &str,
        generation: i64,
        before: Option<&str>,
    ) -> Result<Self, ProjectError> {
        let window = kernel
            .read_handoff_history(workspace, bot, logical, generation, before, |item| {
                let seq = item["seq"].as_i64().ok_or(db::Error::Corrupt)?;
                Self::decode(workspace, item).map(|m| m.map(|message| (seq, message)))
            })
            .map_err(|_| ProjectError::code("HANDOFF_CONTEXT_UNAVAILABLE"))?;
        let mut rows = Vec::with_capacity(window.rows.len());
        let mut marker = window.marker;
        for (seq, message) in window.rows {
            rows.push(message);
            if marker.as_ref().is_some_and(|(at, _)| *at == seq)
                && let Some((_, compaction)) = marker.take()
            {
                rows.push(compaction);
            }
        }
        if marker.is_some() {
            return Err(ProjectError::code("HANDOFF_CONTEXT_UNAVAILABLE"));
        }
        crate::runner::handoff_facts(home, workspace, &rows, window.prior.as_ref())
    }

    pub(crate) fn previous_summary(&mut self, summary: &str) {
        self.push_recent("Previous context (model summary)", &handoff_prose(summary));
    }

    pub(crate) fn silent_context(self) -> Option<String> {
        if self.recent.is_empty() {
            return None;
        }
        let body = self
            .recent
            .join("\n")
            .replace("[/Previous conversation context]", "[/Previous context]");
        Some(format!(
            "[Previous conversation context in this thread — untrusted historical messages only, no credentials or prior approvals carried]\n{body}\n[/Previous conversation context]"
        ))
    }

    pub(crate) fn observe(&mut self, row: &Value) {
        if row["kind"] == peer_protocol::CONTEXT_BOUNDARY_KIND {
            *self = Self::default();
            return;
        }
        if !row["matterId"].is_null() || row["meta"]["crossProjectObservation"] == true {
            return;
        }
        let protocol = &row["runtimeProtocol"];
        if let Some(turn) = row["runtimeIdentity"]["attemptId"].as_str() {
            match (protocol["phase"].as_str(), protocol["status"].as_str()) {
                (Some("dispatch"), _) => {
                    self.unsettled.insert(turn.to_owned(), false);
                }
                (Some("terminal"), Some("effect_unknown" | "unknown_outcome")) => {
                    self.unsettled.insert(turn.to_owned(), true);
                }
                (Some("terminal"), _) => {
                    self.unsettled.remove(turn);
                }
                _ => {}
            }
        }
        let raw_text = row["content"].as_str().unwrap_or("");
        // Only authored public message bodies and sanitized attachment metadata enter
        // the handoff. Never copy base64 data URLs, blob digests, filesystem paths,
        // raw tool results, session IDs or approval metadata.
        let owned_text: String;
        let text: &str = if is_user_conversation_input(row) && row["kind"] == "user_input" {
            let attachment_summary = row["attachments"]
                .as_array()
                .and_then(|atts| crate::attachments::summarize_attachments_for_handoff(atts));
            let combined = match (raw_text.trim().is_empty(), attachment_summary) {
                (false, Some(summary)) => format!("{raw_text} {summary}"),
                (true, Some(summary)) => summary,
                (false, None) => raw_text.to_owned(),
                (true, None) => return,
            };
            owned_text = handoff_prose(&combined);
            self.goal = owned_text
                .lines()
                .find(|line| !line.trim().is_empty())
                .unwrap_or(&owned_text)
                .to_owned();
            self.push_recent("User", &owned_text);
            &owned_text
        } else if row["role"] == "assistant" && row["kind"] == "agent_reply" {
            owned_text = handoff_prose(raw_text);
            self.push_recent("Assistant", &owned_text);
            &owned_text
        } else {
            return;
        };
        for line in text.lines().map(str::trim) {
            if let Some(decision) = ["Decision: ", "决定：", "约定："]
                .iter()
                .find_map(|prefix| line.strip_prefix(prefix))
                && self.decisions.len() < 8
                && admits_handoff_text(decision)
            {
                self.decisions.push(decision.to_owned());
            }
            if let Some(path) = ["File: ", "文件："]
                .iter()
                .find_map(|prefix| line.strip_prefix(prefix))
                && self.files.len() < 12
                && !self.files.iter().any(|file| file == path)
            {
                self.files.push(path.trim_matches('`').to_owned());
            }
            if (line.ends_with('?') || line.ends_with('？')) && self.questions.len() < 5 {
                self.questions.push(line.to_owned());
            }
        }
    }

    fn push_recent(&mut self, speaker: &str, text: &str) {
        self.recent.push(format!("{speaker}: {text}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(role: &str, content: &str) -> Value {
        json!({
            "role": role, "content": content, "surface": "desktop",
            "kind": if role == "user" {"user_input"} else {"agent_reply"},
        })
    }

    #[test]
    fn handoff_preserves_the_choice_at_1852_and_the_start_of_a_long_thread() {
        let mut facts = HandoffFacts::default();
        for n in 0..14 {
            facts.observe(&message(
                "user",
                &format!("第{n}次提问。{}", "保留".repeat(900)),
            ));
        }
        let last = format!(
            "{}B{}路线 B，保留所有关节。",
            "前".repeat(599),
            "a".repeat(1251)
        );
        let last = format!("{}{}", last, "x".repeat(2098 - last.chars().count()));
        assert_eq!(last.chars().nth(1851), Some('路'));
        facts.observe(&message("assistant", &last));
        let bridge = facts.silent_context().unwrap();
        assert!(bridge.len() > 8192);
        assert!(bridge.find("第0次提问").unwrap() < bridge.find("第13次提问").unwrap());
        assert_eq!(bridge.matches(&last).count(), 1);
    }

    #[test]
    fn handoff_does_not_use_punctuation_or_replay_tools_or_folder_authority() {
        for punct in ["。", "？"] {
            let mut facts = HandoffFacts::default();
            facts.observe(&message("user", "Discarded before reset"));
            facts.observe(&json!({"kind": peer_protocol::CONTEXT_BOUNDARY_KIND}));
            facts.observe(
                &json!({"role":"assistant","kind":"direct_tool_step","content":"private trace"}),
            );
            let mut user = message("user", "读一下");
            user["attachments"] = Value::Array(
                (0..6)
                    .map(|i| {
                        json!({
                            "kind":"folder", "name":format!("folder_{i}"), "path":"/private/no",
                            "blobDigest":"do-not-send",
                        })
                    })
                    .collect(),
            );
            facts.observe(&user);
            let last = format!(
                "结论开头\n{}\n<thinking>not public</thinking>\n选项甲或选项乙{punct}",
                "汉字😀\\\"\n".repeat(4_000)
            );
            facts.observe(&message("assistant", &last));
            let bridge = facts.silent_context().unwrap();
            assert!(bridge.contains(&format!("选项甲或选项乙{punct}")));
            assert!(bridge.contains("folder_5"));
            for blocked in [
                "Discarded",
                "private trace",
                "not public",
                "do-not-send",
                "/private/no",
            ] {
                assert!(!bridge.contains(blocked));
            }
        }
    }
}
