use super::*;

impl NativeProjectHost {
    pub fn read_interactive_result_summary(
        &self,
        workspace_id: &str,
        locator: &str,
    ) -> Result<InteractiveResultSummary, ProjectError> {
        let reference = InteractiveResultReference::parse(locator)
            .ok_or_else(|| ProjectError::code("interactive_reference_invalid"))?;
        if reference.owner.workspace_id != workspace_id {
            return Err(ProjectError::code("interactive_scope_denied"));
        }
        let profile = self
            .profiles
            .read(workspace_id)
            .filter(BotProfile::is_active)
            .ok_or_else(|| ProjectError::code("interactive_scope_denied"))?;
        if self.logical_main(&profile)? != reference.owner.conversation_id {
            return Err(ProjectError::code("interactive_scope_denied"));
        }
        read_interactive_result(&self.data_home, &reference)
            .map_err(|e| ProjectError::code(e.code()))
    }

    pub fn read_task_result(
        &self,
        workspace_id: &str,
        session_id: &str,
        locator: &str,
    ) -> Result<InteractiveResultSummary, ProjectError> {
        let rep = self
            .supervisor
            .read_report(workspace_id, session_id)
            .map_err(|_| ProjectError::code("interactive_scope_denied"))?;
        let allowed = task_result_references(&rep.evidence_refs);
        if !allowed.iter().any(|r| r == locator) {
            return Err(ProjectError::code("interactive_scope_denied"));
        }
        self.read_interactive_result_summary(workspace_id, locator)
    }

    fn search_messages(&self, w: &str, out: &mut Vec<(String, Value)>) -> Result<(), ProjectError> {
        let Some(p) = self.profiles.read(w).filter(BotProfile::is_active) else {
            return Ok(());
        };
        let fg = foreground::Foreground::open(self, &p)?;
        let mut snap = fg
            .kernel
            .interaction_snapshot(w, &fg.bot, &fg.logical, None)
            .map_err(foreground::error)?;
        while let Some(row) = snap.previous_raw().map_err(foreground::error)? {
            if let Some(m) = crate::vnext::conversation::message(w, row) {
                out.push((w.to_owned(), m));
            }
        }
        Ok(())
    }

    pub fn search_workspace(
        &self,
        workspace_id: &str,
        query: &str,
        limit: usize,
    ) -> Result<Vec<ConversationSearchHit>, ProjectError> {
        let mut msg_storage: Vec<(String, Value)> = Vec::new();
        self.search_messages(workspace_id, &mut msg_storage)?;
        let msg_refs: Vec<(&str, &Value)> =
            msg_storage.iter().map(|(ws, m)| (ws.as_str(), m)).collect();
        let tasks: Vec<Value> = self
            .supervisor
            .list_sessions(workspace_id)
            .into_iter()
            .filter_map(|s| serde_json::to_value(s).ok())
            .collect();
        let memories = self.memory.visible_search_items(Some(workspace_id));
        let docs = collect_conversation_search_documents(&[], &msg_refs, &tasks, &memories);
        let db_path = self
            .data_home
            .join("project-runtime")
            .join(workspace_id)
            .join("search-index.sqlite");
        let idx = ConversationSearchIndex::open(&db_path)?;
        idx.sync(&docs)?;
        idx.search(query, Some(workspace_id), None, limit)
    }

    pub fn search_all(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<Vec<ConversationSearchHit>, ProjectError> {
        let bots_val = bot_list_json(self);
        let bots: Vec<Value> = bots_val
            .as_array()
            .or_else(|| bots_val["items"].as_array())
            .cloned()
            .unwrap_or_default();
        let mut msg_storage: Vec<(String, Value)> = Vec::new();
        let mut tasks: Vec<Value> = Vec::new();
        for bot in &bots {
            let Some(ws_id) = bot["workspaceId"].as_str() else {
                continue;
            };
            self.search_messages(ws_id, &mut msg_storage)?;
            for s in self.supervisor.list_sessions(ws_id) {
                if let Ok(v) = serde_json::to_value(s) {
                    tasks.push(v);
                }
            }
        }
        let msg_refs: Vec<(&str, &Value)> =
            msg_storage.iter().map(|(ws, m)| (ws.as_str(), m)).collect();
        let memories = self.memory.visible_search_items(None);
        let docs = collect_conversation_search_documents(&bots, &msg_refs, &tasks, &memories);
        let idx = ConversationSearchIndex::open_in_memory()?;
        idx.rebuild(&docs)?;
        idx.search(query, None, None, limit)
    }
}
