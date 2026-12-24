use super::*;

impl BotDirectory {
    /// Only the conversations read path may project this payload.
    pub fn pending_input_projection(
        &self,
        workspace_id: &str,
        thread: &ConversationThreadTarget,
    ) -> Value {
        self.project_pending_inputs(workspace_id, thread, true)
    }

    fn project_pending_inputs(
        &self,
        workspace_id: &str,
        thread: &ConversationThreadTarget,
        verify_on_miss: bool,
    ) -> Value {
        self.project_pending_inputs_until(
            workspace_id,
            thread,
            verify_on_miss,
            Instant::now() + REBUILD_WAIT,
        )
    }

    pub(super) fn project_pending_inputs_until(
        &self,
        workspace_id: &str,
        thread: &ConversationThreadTarget,
        verify_on_miss: bool,
        deadline: Instant,
    ) -> Value {
        match self.read_pending_inputs_until(workspace_id, thread, verify_on_miss, deadline) {
            Ok((rows, total)) => json!({
                "pendingInputsTruncated": total > rows.len(),
                "pendingInputs": rows,
                "pendingInputsTotal": total,
            }),
            Err(error) => pending_inputs_failure(&error),
        }
    }

    fn read_pending_inputs_until(
        &self,
        workspace_id: &str,
        thread: &ConversationThreadTarget,
        verify_on_miss: bool,
        deadline: Instant,
    ) -> Result<(Vec<Value>, usize), ProjectError> {
        read_settling(deadline, || {
            retry_version_changed(|| {
                self.read_pending_inputs_once(workspace_id, thread, verify_on_miss)
            })
        })
    }

    fn read_pending_inputs_once(
        &self,
        workspace_id: &str,
        thread: &ConversationThreadTarget,
        verify_on_miss: bool,
    ) -> Result<(Vec<Value>, usize), ProjectError> {
        const LIMIT: usize = 50;
        const PREVIEW_CHARS: usize = 4_096;
        let snapshot = self.active_profile_snapshot(workspace_id)?;
        let mut queued: Vec<_> = InputQueue::new(&self.data_home)
            .display_unread(workspace_id)?
            .into_iter()
            .filter(|row| &row.thread_target == thread)
            .collect();
        if queued.is_empty() {
            snapshot.check()?;
            return Ok((Vec::new(), 0));
        }
        if let Some(parent) = &snapshot.profile.agent_conversation_id {
            let ids: HashSet<_> = queued.iter().map(|row| row.input_id.as_str()).collect();
            let reader = self.conversations.interaction_reader(
                workspace_id,
                thread.conversation(parent),
                crate::bot_interactions::project,
            );
            match reader {
                Ok(reader) => {
                    let present = reader.delivered(&ids, verify_on_miss)?;
                    queued.retain(|row| !present.contains(&row.input_id));
                }
                Err(StoreError::NotFound) => {}
                Err(error) => return Err(error.into()),
            }
        }
        snapshot.check()?;
        let total = queued.len();
        let rows = queued
            .into_iter()
            .skip(total.saturating_sub(LIMIT))
            .map(|row| {
                let mut chars = row.conversation_text().chars();
                let mut text: String = chars.by_ref().take(PREVIEW_CHARS).collect();
                if chars.next().is_some() {
                    text.push('…');
                }
                json!({
                    "inputId": row.input_id,
                    "createdAt": row.created_at,
                    "text": text,
                    "threadTarget": thread,
                    "surface": row.surface,
                })
            })
            .collect();
        Ok((rows, total))
    }
}
