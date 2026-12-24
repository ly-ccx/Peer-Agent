use super::*;

impl ProjectAgentRunner {
    pub fn current_activity(&self) -> Option<ProjectAgentActivity> {
        let ws = self.last_workspace_id.lock().ok().and_then(|g| g.clone())?;
        self.activity_for(&ws)
    }

    pub fn activity_for(&self, workspace_id: &str) -> Option<ProjectAgentActivity> {
        let activities = self.activities.lock().ok()?;
        activities
            .by_conversation
            .get(&activities.key(workspace_id)?)
            .cloned()
    }

    pub fn activity_for_conversation(
        &self,
        workspace_id: &str,
        conversation_id: &str,
    ) -> Option<ProjectAgentActivity> {
        let activities = self.activities.lock().ok()?;
        activities
            .by_conversation
            .get(&(workspace_id.to_owned(), conversation_id.to_owned()))
            .cloned()
    }

    #[cfg(feature = "test-fixtures")]
    pub fn seed_activity_for_test(&self, activity: ProjectAgentActivity) {
        self.init_activity_with_priority(activity, true);
    }

    pub fn activity_for_turn(
        &self,
        workspace_id: &str,
        turn_id: &str,
    ) -> Option<ProjectAgentActivity> {
        let activities = self.activities.lock().ok()?;
        activities
            .by_conversation
            .values()
            .find(|row| row.workspace_id == workspace_id && row.turn_id == turn_id)
            .cloned()
    }
    pub fn select_activity(&self, workspace: &str, turn: &str) {
        if let Ok(mut activities) = self.activities.lock()
            && let Some(conversation) = activities
                .by_conversation
                .values()
                .find(|row| row.workspace_id == workspace && row.turn_id == turn)
                .map(|row| row.conversation_id.clone())
        {
            activities.latest.insert(workspace.to_owned(), conversation);
        }
    }
}
/// Project only display-safe public tool fields, under the same per-turn
/// budget as live activity. No reasoning, provider credentials or reply drafts.
pub fn process_previews(rounds: &[Value]) -> Vec<Value> {
    let mut budget = PreviewBudget::default();
    rounds
        .iter()
        .flat_map(|round| round["toolCalls"].as_array().into_iter().flatten())
        .filter_map(|call| {
            let name = call["name"].as_str()?;
            let id = call["toolCallId"].as_str()?;
            if name == "post_reply" || id.is_empty() {
                return None;
            }
            let mut trace = json!({});
            for key in ["verb", "commandPreview", "targetSummary", "errorSummary"] {
                if let Some(field) = call["trace"][key].as_str() {
                    trace[key] =
                        budget.project(&ToolPreview::new(&json!(field)), INPUT_LIMIT)["text"]
                            .clone();
                }
            }
            Some(json!({"kind":"tool","id":id,"name":name,"trace":trace,
                "input":budget.project(&ToolPreview::new(&call["input"]),INPUT_LIMIT),
                "result":budget.project(&ToolPreview::new(&call["result"]),RESULT_LIMIT)}))
        })
        .take(100)
        .collect()
}

impl ProjectAgentRunner {
    fn status_for_phase(phase: &str) -> &'static str {
        match phase {
            "error" => "error",
            "done" | "stopped" | "idle" => "idle",
            "waiting" | "waiting_provider" => "waiting_provider",
            _ => "thinking",
        }
    }

    #[cfg(test)]
    pub(super) fn init_activity(&self, activity: ProjectAgentActivity) {
        self.init_activity_with_priority(activity, true);
    }

    pub(super) fn init_activity_with_priority(
        &self,
        activity: ProjectAgentActivity,
        prefer_latest: bool,
    ) {
        let status = Self::status_for_phase(&activity.phase).to_owned();
        let ws = activity.workspace_id.clone();
        let mut update_workspace_status = true;
        if let Ok(mut guard) = self.activities.lock() {
            let conversation = activity.conversation_id.clone();
            guard
                .by_conversation
                .retain(|(workspace, _), row| workspace != &ws || row.finished_at.is_none());
            let keep_existing_latest = !prefer_latest
                && guard
                    .latest
                    .get(&ws)
                    .filter(|existing| existing.as_str() != conversation.as_str())
                    .and_then(|existing| guard.by_conversation.get(&(ws.clone(), existing.clone())))
                    .is_some_and(|row| row.finished_at.is_none());
            if keep_existing_latest {
                update_workspace_status = false;
            } else {
                guard.latest.insert(ws.clone(), conversation.clone());
            }
            guard
                .by_conversation
                .insert((ws.clone(), conversation), activity.clone());
        }
        if update_workspace_status && let Ok(mut guard) = self.statuses.lock() {
            guard.insert(ws, status.clone());
        }
        let listener = self.activity_listener.lock().ok().and_then(|g| g.clone());
        if let Some(cb) = listener {
            cb(activity, status);
        }
    }

    pub(super) fn update_activity(
        &self,
        workspace_id: &str,
        update: impl FnOnce(&mut ProjectAgentActivity),
    ) {
        let (updated, primary_status) = if let Ok(mut guard) = self.activities.lock()
            && let Some(key) = guard.key(workspace_id)
            && let Some(act) = guard.by_conversation.get_mut(&key)
        {
            act.revision += 1;
            update(act);
            // A missing tool result is not evidence of success. End its live
            // indicator before publishing the terminal activity revision.
            if act.finished_at.is_some() {
                for step in &mut act.segments {
                    if step["kind"] == "tool"
                        && matches!(
                            step["status"].as_str(),
                            Some("running" | "in_progress" | "pending")
                        )
                    {
                        step["status"] = json!("unknown");
                    }
                }
            }
            let act = act.clone();
            let primary_status = guard
                .latest
                .get(workspace_id)
                .filter(|latest| latest.as_str() != act.conversation_id.as_str())
                .and_then(|latest| {
                    guard
                        .by_conversation
                        .get(&(workspace_id.to_owned(), latest.clone()))
                })
                .filter(|row| row.finished_at.is_none())
                .map(|row| Self::status_for_phase(&row.phase).to_owned());
            (Some(act), primary_status)
        } else {
            (None, None)
        };
        if let Some(act) = updated {
            let status = Self::status_for_phase(&act.phase).to_owned();
            let ws_status = primary_status.unwrap_or_else(|| status.clone());
            if let Ok(mut guard) = self.statuses.lock() {
                guard.insert(workspace_id.to_owned(), ws_status);
            }
            let listener = self.activity_listener.lock().ok().and_then(|g| g.clone());
            if let Some(cb) = listener {
                cb(act, status);
            }
        }
    }

    pub(crate) fn set_activity_phase(
        &self,
        workspace_id: &str,
        phase: &str,
        text: Option<&str>,
        finished: bool,
    ) {
        self.update_activity(workspace_id, |act| {
            act.phase = phase.to_owned();
            if let Some(t) = text {
                act.reply_text = clip_utf8_bytes(t, MAX_STREAM_TEXT_BYTES).to_owned();
            }
            if finished {
                act.finished_at = Some(now_iso());
            }
        });
    }

    pub(crate) fn set_error_status(&self, workspace_id: &str) {
        self.dispose_activity(workspace_id);
        self.set_status_only(workspace_id, "error");
    }

    pub(super) fn set_status_only(&self, workspace_id: &str, status: &str) {
        if status == "idle"
            && let Ok(activities) = self.activities.lock()
            && activities
                .by_conversation
                .values()
                .any(|row| row.workspace_id == workspace_id && row.finished_at.is_none())
        {
            return;
        }
        if let Ok(mut guard) = self.statuses.lock() {
            guard.insert(workspace_id.to_owned(), status.to_owned());
        }
    }

    pub(super) fn dispose_activity(&self, workspace_id: &str) {
        let (disposed, has_other_active) = if let Ok(mut guard) = self.activities.lock() {
            let disposed = if let Some(key) = guard.key(workspace_id)
                && let Some(mut act) = guard.by_conversation.remove(&key)
            {
                act.revision += 1;
                act.phase = "disposed".to_owned();
                act.reply_text.clear();
                act.segments.clear();
                act.model_spans.clear();
                act.finished_at = Some(now_iso());
                Some(act)
            } else {
                None
            };
            let has_other_active = guard
                .by_conversation
                .values()
                .any(|row| row.workspace_id == workspace_id && row.finished_at.is_none());
            (disposed, has_other_active)
        } else {
            (None, false)
        };
        if !has_other_active {
            self.set_status_only(workspace_id, "idle");
        }
        if let Some(act) = disposed {
            let listener = self.activity_listener.lock().ok().and_then(|g| g.clone());
            if let Some(cb) = listener {
                cb(act, "idle".to_owned());
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn record_activity_tool_start(
        &self,
        workspace_id: &str,
        call_id: &str,
        name: &str,
        summary: Option<&str>,
        started_at: &str,
        input: Value,
        trace: Option<&ReplyTraceTool>,
        model_spans: Option<Vec<ReplyTraceModelSpan>>,
    ) {
        const MAX_ACTIVITY_SEGMENTS: usize = 100;
        self.update_activity(workspace_id, |act| {
            if let Some(spans) = model_spans {
                act.model_spans = spans;
            }
            act.phase = "tool".to_owned();
            if act.segments.len() < MAX_ACTIVITY_SEGMENTS {
                let mut seg = json!({
                    "kind": "tool",
                    "id": call_id,
                    "name": name,
                    "status": "running",
                    "startedAt": started_at,
                    "input": input,
                });
                if let Some(s) = summary.filter(|s| !s.is_empty()) {
                    seg["summary"] = json!(s);
                }
                if let Some(trace) = trace {
                    seg["trace"] = json!(trace);
                }
                if let Some(ms) = parse_iso_ms(started_at) {
                    seg["startedAtMs"] = json!(ms);
                }
                act.segments.push(seg);
            }
        });
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn record_activity_tool_finish(
        &self,
        workspace_id: &str,
        call_id: &str,
        ok: bool,
        finished_at: &str,
        result: Value,
        trace: Option<&ReplyTraceTool>,
        timing: Option<(i64, i64, u64)>,
        model_spans: Option<Vec<ReplyTraceModelSpan>>,
        tool_projection: Option<(&str, Value)>,
    ) {
        let status = if ok { "done" } else { "error" };
        self.update_activity(workspace_id, |act| {
            if let Some(spans) = model_spans {
                act.model_spans = spans;
            }
            if let Some(seg) = act
                .segments
                .iter_mut()
                .rev()
                .find(|s| s["kind"] == "tool" && s["id"].as_str() == Some(call_id))
            {
                seg["status"] = json!(status);
                seg["finishedAt"] = json!(finished_at);
                seg["result"] = result;
                if let Some((name, input)) = tool_projection {
                    seg["name"] = json!(name);
                    seg["input"] = input;
                }
                if let Some(trace) = trace {
                    seg["trace"] = json!(trace);
                }
                if let Some((start, end, duration)) = timing {
                    seg["startedAtMs"] = json!(start);
                    seg["endedAtMs"] = json!(end);
                    seg["durationMs"] = json!(duration);
                } else if let Some(end) = parse_iso_ms(finished_at) {
                    seg["endedAtMs"] = json!(end);
                    if let Some(start) = seg["startedAtMs"].as_i64() {
                        seg["durationMs"] = json!(end.saturating_sub(start).max(0));
                    }
                }
            }
        });
    }
}
