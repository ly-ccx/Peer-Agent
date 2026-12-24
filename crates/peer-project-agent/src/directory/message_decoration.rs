use super::*;

impl BotDirectory {
    pub fn read_interaction_fragment(
        &self,
        workspace_id: &str,
        message: &str,
        attachment: Option<&str>,
        field: Option<&str>,
        offset: usize,
    ) -> Result<Value, ProjectError> {
        self.read_scoped_interaction_fragment(
            workspace_id,
            None,
            message,
            attachment,
            field,
            offset,
        )
    }

    pub fn read_scoped_interaction_fragment(
        &self,
        workspace_id: &str,
        conversation: Option<&str>,
        message: &str,
        attachment: Option<&str>,
        field: Option<&str>,
        offset: usize,
    ) -> Result<Value, ProjectError> {
        retry_version_changed(|| {
            let mut snapshot = self.active_profile_snapshot(workspace_id)?;
            if let Some(bot) = snapshot.profile.registration_id.as_deref() {
                let missing = || ProjectError::code("NOT_FOUND");
                let k = peer_store::matter::v10::MatterKernelV10::open_live(&self.data_home)
                    .map_err(|_| missing())?;
                let l = k
                    .logical_for_bot(workspace_id, bot)
                    .map_err(|_| missing())?
                    .ok_or_else(missing)?;
                if conversation.is_some_and(|id| {
                    id != l && Some(id) != snapshot.profile.agent_conversation_id.as_deref()
                }) {
                    return Err(missing());
                }
                let tx = k
                    .interaction_snapshot(workspace_id, bot, &l, None)
                    .map_err(|_| missing())?;
                let row = tx.message(message).map_err(|_| missing())?;
                let m = crate::vnext::conversation::message(workspace_id, row)
                    .filter(is_visible_bot_message)
                    .ok_or_else(missing)?;
                snapshot.check()?;
                return peer_store::public_content_fragment(
                    &m, message, attachment, field, offset,
                )?
                .ok_or_else(missing);
            }
            if let Some(id) = conversation {
                self.scope_direct_snapshot(&mut snapshot, id)?;
            }
            let id = snapshot
                .profile
                .agent_conversation_id
                .as_deref()
                .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
            let fragment = self
                .conversations
                .interaction_reader(workspace_id, id, crate::bot_interactions::project)?
                .content_fragment(message, attachment, field, offset)?;
            snapshot.check()?;
            fragment.ok_or_else(|| ProjectError::code("NOT_FOUND"))
        })
    }

    pub(super) fn interaction_card_facts(
        &self,
        workspace_id: &str,
    ) -> Result<Vec<Value>, ProjectError> {
        retry_version_changed(|| {
            let snapshot = self.active_profile_snapshot(workspace_id)?;
            if let Some(messages) = self.logical_summary(&snapshot.profile)? {
                snapshot.check()?;
                return Ok(messages);
            }
            let reader = self.interaction_reader(&snapshot.profile)?;
            let facts = reader
                .map(|reader| reader.card_facts())
                .transpose()?
                .unwrap_or_default();
            snapshot.check()?;
            Ok(facts)
        })
    }

    pub(super) fn read_parent_messages(
        &self,
        conv_id: Option<&str>,
    ) -> Result<Vec<Value>, ProjectError> {
        let Some(cid) = conv_id.filter(|s| !s.is_empty()) else {
            return Ok(Vec::new());
        };
        match self
            .conversations
            .read_committed(cid, None, 8 * 1024 * 1024)
        {
            Ok(s) => Ok(s.history.messages),
            Err(peer_store::StoreError::NotFound) => Ok(Vec::new()),
            Err(peer_store::StoreError::HistoryLimit) => {
                match self
                    .conversations
                    .read_conversation_window(cid, None, None, true)
                {
                    Ok(Some(page)) => Ok(page["window"].as_array().cloned().unwrap_or_default()),
                    Ok(None) => Ok(Vec::new()),
                    Err(e) => Err(e.into()),
                }
            }
            Err(e) => Err(e.into()),
        }
    }

    pub(super) fn resolve_process_messages(
        messages: Vec<Value>,
        cards: &[Value],
        process_for: &str,
    ) -> (Vec<Value>, Option<String>) {
        let card = cards
            .iter()
            .find(|c| c["cardId"].as_str() == Some(process_for));
        let card_turn_id = card
            .and_then(|c| c["refs"]["turnId"].as_str())
            .filter(|s| !s.is_empty());
        let card_kind = card.and_then(|c| c["kind"].as_str());

        let target_idx = messages
            .iter()
            .position(|m| m["id"].as_str() == Some(process_for) && message_kind(m) != "agent_turn")
            .or_else(|| {
                card_turn_id.and_then(|tid| {
                    messages.iter().position(|m| {
                        m["turnId"].as_str() == Some(tid)
                            && m["card"].as_str().is_some()
                            && m["card"].as_str() == card_kind
                    })
                })
            })
            .or_else(|| {
                messages.iter().rposition(|m| {
                    m["turnId"].as_str() == Some(process_for) && message_kind(m) != "agent_turn"
                })
            })
            .or_else(|| {
                messages
                    .iter()
                    .position(|m| m["id"].as_str() == Some(process_for))
            });

        let mut turn_idx = target_idx.and_then(|ti| {
            messages[ti]["turnId"]
                .as_str()
                .filter(|s| !s.is_empty())
                .and_then(|tid| {
                    messages.iter().position(|m| {
                        m["id"].as_str() == Some(tid) && message_kind(m) == "agent_turn"
                    })
                })
        });

        if let Some(ti) = target_idx
            && message_kind(&messages[ti]) == "agent_reply"
            && messages[ti]["turnId"].as_str().is_none_or(str::is_empty)
        {
            turn_idx = None;
            for (idx, m) in messages.iter().enumerate() {
                if idx == ti {
                    break;
                }
                let k = message_kind(m);
                if k == "user_input" {
                    turn_idx = None;
                } else if k == "agent_turn" {
                    turn_idx = Some(idx);
                }
            }
        }

        let process_message_id =
            target_idx.and_then(|ti| messages[ti]["id"].as_str().map(str::to_owned));
        let narrowed = messages
            .into_iter()
            .enumerate()
            .filter(|(idx, _)| Some(*idx) == target_idx || Some(*idx) == turn_idx)
            .map(|(_, m)| m)
            .collect();
        (narrowed, process_message_id)
    }

    pub(super) fn decorate_page_message(
        &self,
        message: &Value,
        workspace_id: &str,
        by_card: &HashMap<&str, &Value>,
        by_reply: &HashMap<&str, Vec<&Value>>,
        sessions_cache: &mut Option<HashMap<String, Value>>,
    ) -> Value {
        let mut out = message.clone();
        let kind = message_kind(message);
        if kind == "agent_turn" {
            crate::runner::hydrate_agent_turn_record(&self.data_home, workspace_id, &mut out);
        }
        let Some(obj) = out.as_object_mut() else {
            return out;
        };
        let msg_id = message["id"].as_str().unwrap_or("");

        let has_sources = message["sources"].as_array().is_some_and(|a| !a.is_empty());
        let has_states = message["meta"]
            .get("sessionStates")
            .is_some_and(|v| !v.is_null() && v != false);
        if kind == "agent_reply" && (has_sources || has_states) {
            let map = sessions_cache.get_or_insert_with(|| {
                crate::session_projection::list_sessions_projected(
                    &self.data_home,
                    Some(workspace_id),
                    None,
                    None,
                    None,
                    None,
                )
                .into_iter()
                .filter_map(|s| {
                    let id = s["sessionId"]
                        .as_str()
                        .filter(|id| !id.is_empty())
                        .map(str::to_owned)?;
                    Some((id, s))
                })
                .collect()
            });
            let src_arr = message["sources"]
                .as_array()
                .or_else(|| message["meta"]["sources"].as_array());
            let mut seen_sids = HashSet::new();
            let mut refreshed_states = Vec::new();
            if let Some(arr) = src_arr {
                for sid in arr
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    if !seen_sids.insert(sid) {
                        continue;
                    }
                    if refreshed_states.len() >= 20 {
                        break;
                    }
                    if let Some(session) = map.get(sid) {
                        let mut st = serde_json::Map::new();
                        st.insert("sessionId".into(), json!(sid));
                        st.insert("status".into(), session["status"].clone());
                        if let Some(sr) =
                            session["sourceRevision"].as_str().filter(|s| !s.is_empty())
                        {
                            st.insert("sourceRevision".into(), json!(sr));
                        }
                        if let Some(orv) = session["observationRevision"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                        {
                            st.insert("observationRevision".into(), json!(orv));
                        }
                        refreshed_states.push(Value::Object(st));
                    }
                }
            }
            let mut meta_obj = message["meta"].as_object().cloned().unwrap_or_default();
            meta_obj.insert("sessionStates".into(), Value::Array(refreshed_states));
            obj.insert("meta".into(), Value::Object(meta_obj));
        }

        let has_cards = message
            .get("cards")
            .is_some_and(|v| !v.is_null() && v != false);
        let reply_cards = if kind == "agent_reply" {
            by_reply.get(msg_id)
        } else {
            None
        };
        if has_cards || reply_cards.is_some() {
            let mut merged: Vec<Value> = Vec::new();
            let mut index_by_id: HashMap<String, usize> = HashMap::new();
            if let Some(existing) = message["cards"].as_array() {
                for c in existing {
                    let Some(cid) = c["cardId"].as_str() else {
                        continue;
                    };
                    let val = by_card.get(cid).copied().unwrap_or(c).clone();
                    if let Some(&pos) = index_by_id.get(cid) {
                        merged[pos] = val;
                    } else {
                        index_by_id.insert(cid.to_owned(), merged.len());
                        merged.push(val);
                    }
                }
            }
            if let Some(rcs) = reply_cards {
                for &rc in rcs {
                    let Some(cid) = rc["cardId"].as_str() else {
                        continue;
                    };
                    if let Some(&pos) = index_by_id.get(cid) {
                        merged[pos] = rc.clone();
                    } else {
                        index_by_id.insert(cid.to_owned(), merged.len());
                        merged.push(rc.clone());
                    }
                }
            }
            obj.insert("cards".into(), Value::Array(merged));
        }

        out
    }
}
