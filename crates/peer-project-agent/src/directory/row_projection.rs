use super::*;

impl BotDirectory {
    // One guarded connection per catalog pass. Every row gets its own
    // authorized snapshot covering preview, attention and frozen runtime.
    pub(super) fn catalog_row(
        &self,
        kernel: &std::cell::OnceCell<Option<peer_store::matter::v10::MatterKernelV10>>,
        profile: BotProfile,
        sessions: &HashMap<String, Vec<BotListSession>>,
        now: i64,
    ) -> (BotRowProjection, Vec<Value>) {
        let facts = kernel
            .get_or_init(|| {
                peer_store::matter::v10::MatterKernelV10::open_live(&self.data_home).ok()
            })
            .as_ref()
            .and_then(|k| Self::read_summary(k, &profile).ok())
            .unwrap_or_default();
        self.summary_row(profile, facts, sessions, now)
    }

    pub(super) fn summary_row(
        &self,
        mut profile: BotProfile,
        facts: LogicalSummary,
        sessions: &HashMap<String, Vec<BotListSession>>,
        now: i64,
    ) -> (BotRowProjection, Vec<Value>) {
        profile.active_conversation_id = facts.logical.clone();
        let preview = last_summary_message(&facts.messages);
        let mut row = self.project_row_with_preview(
            profile,
            &facts.messages,
            preview.as_ref(),
            sessions,
            now,
        );
        row.item.active_runtime_binding = facts.runtime;
        row.item.logical_conversation_id = facts.logical;
        (row, facts.messages)
    }
    pub(super) fn project_row(
        &self,
        profile: BotProfile,
        messages: &[Value],
        sessions_by_workspace: &HashMap<String, Vec<BotListSession>>,
        now_ms: i64,
    ) -> BotRowProjection {
        let profile = self.presented_profile(profile);
        let last_msg = last_summary_message(messages);
        self.project_row_with_preview(
            profile,
            messages,
            last_msg.as_ref(),
            sessions_by_workspace,
            now_ms,
        )
    }

    pub(super) fn project_row_with_preview(
        &self,
        profile: BotProfile,
        messages: &[Value],
        last_msg: Option<&BotListMessage>,
        sessions_by_workspace: &HashMap<String, Vec<BotListSession>>,
        now_ms: i64,
    ) -> BotRowProjection {
        self.project_row_inputs(
            profile,
            messages,
            last_msg,
            sessions_by_workspace,
            now_ms,
            None,
        )
    }

    fn project_attention_runtime_identities(
        &self,
        workspace_id: &str,
        attention: &mut [AttentionItem],
        approvals: &[Value],
        sessions: &[BotListSession],
    ) {
        let mut supervisor = None;
        let mut plans = HashMap::new();
        for item in attention
            .iter_mut()
            .filter(|item| item.kind == AttentionKind::Approval)
        {
            let Some(card) = item.card.as_mut() else {
                continue;
            };
            let Some(id) = card["refs"]["approvalId"].as_str() else {
                continue;
            };
            let Some(approval) = approvals.iter().find(|row| row["approvalId"] == id) else {
                continue;
            };
            let plan_id = sessions
                .iter()
                .find(|session| {
                    item.session_id.as_deref().map_or_else(
                        || {
                            session
                                .plan_id
                                .as_deref()
                                .is_some_and(|id| approval["planId"] == id)
                        },
                        |id| session.session_id == id,
                    )
                })
                .and_then(|session| session.plan_id.as_deref());
            let Some(plan_id) = plan_id else { continue };
            let plan = plans.entry(plan_id).or_insert_with(|| {
                supervisor
                    .get_or_insert_with(|| SessionSupervisor::new(&self.data_home, None))
                    .read_projection_plan(plan_id)
                    .ok()
            });
            if let Some(plan) = plan
                && plan["delegationOrigin"]["workspaceId"] == workspace_id
                && let Some(identity) =
                    crate::session_projection::approval_runtime_identity(plan, approval)
            {
                card["runtimeIdentity"] = identity.clone();
            }
        }
    }

    pub(super) fn project_row_inputs(
        &self,
        profile: BotProfile,
        messages: &[Value],
        last_msg: Option<&BotListMessage>,
        sessions_by_workspace: &HashMap<String, Vec<BotListSession>>,
        now_ms: i64,
        row_cache: Option<&Mutex<Option<CachedBotRow>>>,
    ) -> BotRowProjection {
        let workspace_id = profile.workspace_id.clone();
        let sessions = sessions_by_workspace
            .get(&workspace_id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let approvals = self
            .approvals
            .list(Some(&workspace_id), None)
            .unwrap_or_default();
        let resolutions =
            cards::read_card_resolutions(&self.data_home, &workspace_id).unwrap_or_default();
        let waiting_sessions: Vec<&BotListSession> = sessions
            .iter()
            .filter(|s| s.status == "waiting_user")
            .collect();
        let has_open_reply_question = project_reply_questions(messages, now_ms)
            .values()
            .any(|st| st.state == QuestionState::Open);
        let queued = if profile.registration_id.is_none()
            && (has_open_reply_question || !waiting_sessions.is_empty())
        {
            InputQueue::new(&self.data_home)
                .list_unconsumed_meta(&workspace_id)
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let task_question_cards = cards::project_waiting_user_question_cards_with_queued(
            &self.data_home,
            &workspace_id,
            messages,
            &queued,
            &waiting_sessions,
            &resolutions,
        );
        let mut attention = project_bot_attention_with_cards_and_queued(
            &profile,
            messages,
            &queued,
            sessions,
            &approvals,
            &task_question_cards,
            &resolutions,
            now_ms,
        );
        self.project_attention_runtime_identities(
            &workspace_id,
            &mut attention,
            &approvals,
            sessions,
        );
        let cursor = self.read_cursor(&workspace_id);
        let active_runtime_binding = self.active_runtime_binding(&profile);
        let logical = profile
            .registration_id
            .as_ref()
            .and(profile.active_conversation_id.clone());
        let mut cache = row_cache.map(|slot| slot.lock().unwrap_or_else(|e| e.into_inner()));
        let active_workers = super::list_projection::build_active_workers(
            &self.data_home,
            &workspace_id,
            sessions,
            now_ms,
        );
        if let Some(previous) = cache.as_deref().and_then(Option::as_ref)
            && logical.is_none()
            && previous.row.item.logical_conversation_id.is_none()
            && previous.row.item.profile == profile
            && previous.sessions == sessions
            && previous.cursor == cursor
            && previous.row.attention == attention
        {
            let mut row = previous.row.clone();
            row.item.active_runtime_binding = active_runtime_binding;
            row.item.active_workers = active_workers;
            return row;
        }
        let mut item =
            project_bot_list_item(profile, last_msg, sessions, &attention, cursor.as_deref());
        item.active_runtime_binding = active_runtime_binding;
        item.logical_conversation_id = logical;
        item.active_workers = active_workers;
        let titles = sessions
            .iter()
            .filter(|s| !s.title.is_empty())
            .map(|s| s.title.clone())
            .collect();
        let row = BotRowProjection {
            item,
            attention,
            titles,
        };
        if let Some(slot) = cache.as_deref_mut() {
            *slot = None;
            if serde_json::to_vec(&(&row.item.profile, sessions, &row.attention, &cursor))
                .is_ok_and(|bytes| bytes.len() <= ROW_INPUT_BUDGET)
            {
                *slot = Some(CachedBotRow {
                    sessions: sessions.to_vec(),
                    cursor,
                    row: row.clone(),
                });
            }
        }
        row
    }
}
