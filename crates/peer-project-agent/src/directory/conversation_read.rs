use super::*;

impl BotDirectory {
    /// Canonical readConversation entry point serving default paginated view, `view: "cards"`,
    /// `view: "interactions"` (coordination-isolated), and `processFor` trace drilldown.
    pub fn read_conversation(&self, workspace_id: &str, opts: &ReadConversationOptions) -> Value {
        self.read_conversation_with_turns(workspace_id, opts, &mut Default::default())
    }
    pub fn read_conversation_with_turns(
        &self,
        workspace_id: &str,
        opts: &ReadConversationOptions,
        quiet: &mut peer_store::QuietWindow,
    ) -> Value {
        if let Some(pf) = opts.process_for.as_deref()
            && (pf.trim().is_empty() || pf.encode_utf16().count() > 500 || opts.presentation_only)
        {
            return json!({"ok":false,"code":"INVALID_INPUT"});
        }
        let mut logical_page = None;
        if let Some(profile) = self
            .profiles
            .read(workspace_id)
            .filter(BotProfile::is_active)
            && let Some(bot) = profile.registration_id.as_deref()
        {
            use peer_store::matter::v10::MatterKernelV10;
            let Ok(k) = MatterKernelV10::open_live_readonly(&self.data_home) else {
                return json!({"ok":false,"code":"MATTER_STORE_UNAVAILABLE"});
            };
            let Ok(Some(l)) = k.logical_for_bot(workspace_id, bot) else {
                return json!({"ok":false,"code":"NOT_FOUND"});
            };
            let requested = opts.conversation_id.as_deref();
            if requested == Some(&l)
                || requested.is_none()
                || requested == profile.agent_conversation_id.as_deref()
            {
                if opts.view.as_deref() == Some("interactions") && opts.process_for.is_none() {
                    let mut page = crate::vnext::conversation::interactions(
                        &self.data_home,
                        &k,
                        crate::vnext::projection::Main {
                            workspace: workspace_id,
                            bot,
                            logical: &l,
                        },
                        opts,
                        quiet,
                    );
                    if page["ok"] == true
                        && opts.before.is_none()
                        && !profile.is_global()
                        && profile.familiarize.is_none()
                    {
                        page["familiarizeOffer"] = json!(default_familiarize_offer());
                    }
                    return page;
                }
                if opts.view.as_deref() != Some("cards") || opts.process_for.is_some() {
                    let page = crate::vnext::conversation::window(
                        &k,
                        crate::vnext::projection::Main {
                            workspace: workspace_id,
                            bot,
                            logical: &l,
                        },
                        opts,
                        quiet,
                    );
                    if page["ok"] != true
                        || opts.process_for.is_some()
                        || page["status"] == "unchanged"
                    {
                        return page;
                    }
                    logical_page = Some(page);
                }
            }
        }
        let before = opts.before.as_deref().filter(|s| !s.is_empty());

        if opts.process_for.is_none() && opts.view.as_deref() == Some("interactions") {
            let size = opts.limit.filter(|&l| l > 0).unwrap_or(50).min(100);
            let thread = opts
                .conversation_id
                .as_deref()
                .and_then(|id| {
                    self.profiles.read(workspace_id).map(|profile| {
                        crate::host::conversation_runtime::thread_target(&profile, id)
                    })
                })
                .unwrap_or(ConversationThreadTarget::MainChat);
            let deadline = Instant::now() + REBUILD_WAIT;
            let pending = before
                .is_none()
                .then(|| self.project_pending_inputs_until(workspace_id, &thread, false, deadline));
            let mut result = match self.read_interaction_window_until(
                workspace_id,
                size,
                before,
                opts,
                false,
                deadline,
            ) {
                Ok(page) => {
                    *quiet = page.quiet;
                    use peer_store::InteractionChange;
                    match page.change {
                        InteractionChange::Unchanged => json!({
                            "ok": true, "status": "unchanged", "sourceVersion": page.window_source_version,
                        }),
                        InteractionChange::Window
                        | InteractionChange::Refresh
                        | InteractionChange::Delta { .. } => {
                            let mut out = json!({
                                "ok": true,
                                "messages": page.messages,
                                "nextCursor": page.next_cursor,
                                "sourceVersion": page.window_source_version,
                            });
                            if let Some(offer) = page.familiarize_offer {
                                out["familiarizeOffer"] = json!(offer);
                            }
                            match page.change {
                                InteractionChange::Refresh => out["status"] = json!("refresh"),
                                InteractionChange::Delta {
                                    base_source_version,
                                    ..
                                } => {
                                    out["status"] = json!("delta");
                                    out["baseSourceVersion"] = json!(base_source_version);
                                    out["hasMore"] = json!(!out["nextCursor"].is_null());
                                }
                                _ => {}
                            }
                            out
                        }
                    }
                }
                Err(err) if err.code == "NOT_FOUND" => {
                    return json!({ "ok": false, "code": err.code });
                }
                Err(err) => {
                    json!({
                        "ok": false,
                        "code": err.code,
                        "availability": interaction_availability(err.code),
                    })
                }
            };
            if let Some(Value::Object(pending)) = pending {
                result.as_object_mut().unwrap().extend(pending);
            }
            return result;
        }

        if opts.process_for.is_none() && opts.view.as_deref() == Some("cards") {
            let parent_messages = match self.interaction_card_facts(workspace_id) {
                Ok(rows) => rows,
                Err(err) if err.code == "NOT_FOUND" => {
                    return json!({ "ok": false, "code": err.code });
                }
                Err(err) => return json!({ "ok": false, "cards": [], "code": err.code }),
            };
            return match cards::project_workspace_cards(
                &self.data_home,
                workspace_id,
                &parent_messages,
                &now_iso(),
            ) {
                Ok(projected) => json!({ "ok": true, "cards": projected }),
                Err(err) => json!({ "ok": false, "cards": [], "code": err.code }),
            };
        }

        let Some(profile) = self
            .profiles
            .read(workspace_id)
            .filter(BotProfile::is_active)
        else {
            return json!({ "ok": false, "code": "NOT_FOUND" });
        };
        if let Some(pf) = opts.process_for.as_deref()
            && (pf.trim().is_empty() || pf.encode_utf16().count() > 500 || opts.presentation_only)
        {
            return json!({ "ok": false, "code": "INVALID_INPUT" });
        }

        let parent_messages = if let Some(page) = logical_page.as_mut() {
            page["messages"]
                .as_array_mut()
                .map(std::mem::take)
                .unwrap_or_default()
        } else {
            let conversation = if let Some(id) = opts.conversation_id.as_deref() {
                match self.conversations.read_metadata(id) {
                    Ok(snapshot)
                        if snapshot.metadata.as_ref().is_some_and(|meta| {
                            crate::runtime_binding::direct_conversation_owned(&profile, id, meta)
                        }) =>
                    {
                        Some(id)
                    }
                    _ => return json!({"ok":false,"code":"NOT_FOUND"}),
                }
            } else {
                profile.agent_conversation_id.as_deref()
            };
            match self.read_parent_messages(conversation) {
                Ok(msgs) => msgs,
                Err(err) => return json!({ "ok": false, "code": err.code }),
            }
        };

        let projected_cards = match cards::project_workspace_cards(
            &self.data_home,
            workspace_id,
            &parent_messages,
            &now_iso(),
        ) {
            Ok(c) => c,
            Err(err) => return json!({ "ok": false, "code": err.code }),
        };

        let mut process_message_id: Option<String> = None;
        let filtered: Vec<Value> = if let Some(pf) = opts.process_for.as_deref() {
            let (narrowed, pmid) =
                Self::resolve_process_messages(parent_messages, &projected_cards, pf);
            process_message_id = pmid;
            narrowed
        } else {
            let allowed: Option<HashSet<&str>> = opts
                .kinds
                .as_ref()
                .map(|ks| ks.iter().map(String::as_str).collect());
            parent_messages
                .into_iter()
                .filter(|m| {
                    if let Some(set) = allowed.as_ref() {
                        set.contains(message_kind(m))
                    } else {
                        is_visible_bot_message(m) || message_kind(m) == "agent_turn"
                    }
                })
                .collect()
        };

        let size = opts.limit.filter(|&l| l > 0).unwrap_or(50).min(100);
        let mut start = 0usize;
        let mut end = filtered.len();
        if let Some(cursor) = before.filter(|_| logical_page.is_none()) {
            let idx = filtered
                .iter()
                .position(|m| m["id"].as_str() == Some(cursor));
            if opts.latest {
                end = idx.unwrap_or(filtered.len());
            } else {
                start = idx.map_or(0, |i| i + 1);
            }
        }
        if opts.latest {
            start = end.saturating_sub(size);
        }

        let mut by_card: HashMap<&str, &Value> = HashMap::new();
        let mut by_reply: HashMap<&str, Vec<&Value>> = HashMap::new();
        for card in &projected_cards {
            if let Some(cid) = card["cardId"].as_str().filter(|s| !s.is_empty()) {
                by_card.insert(cid, card);
            }
            if let Some(rid) = card["refs"]["replyMessageId"]
                .as_str()
                .filter(|s| !s.is_empty())
            {
                by_reply.entry(rid).or_default().push(card);
            }
        }

        let slice_end = if opts.latest {
            end
        } else {
            (start + size).min(filtered.len())
        };
        let mut sessions_cache: Option<HashMap<String, Value>> = None;
        let mut page: Vec<Value> = filtered[start..slice_end]
            .iter()
            .map(|m| {
                self.decorate_page_message(
                    m,
                    workspace_id,
                    &by_card,
                    &by_reply,
                    &mut sessions_cache,
                )
            })
            .collect();

        let next_cursor: Value = if opts.latest {
            if start > 0 {
                page.first()
                    .and_then(|m| m["id"].as_str())
                    .map(|s| json!(s))
                    .unwrap_or(Value::Null)
            } else {
                Value::Null
            }
        } else if start + size < filtered.len() {
            page.last()
                .and_then(|m| m["id"].as_str())
                .map(|s| json!(s))
                .unwrap_or(Value::Null)
        } else {
            Value::Null
        };

        if before.is_none() && opts.process_for.is_none() {
            let mut present: HashSet<&str> = HashSet::new();
            for m in &filtered {
                if let Some(arr) = m["cards"].as_array() {
                    for c in arr {
                        if let Some(cid) = c["cardId"].as_str() {
                            present.insert(cid);
                        }
                    }
                }
            }
            for card in &projected_cards {
                let cid = card["cardId"].as_str().unwrap_or("");
                let has_reply = card["refs"]["replyMessageId"]
                    .as_str()
                    .is_some_and(|s| !s.is_empty());
                if !has_reply
                    && !present.contains(cid)
                    && card["resolvedState"].as_str() != Some("resolved")
                {
                    page.push(json!({
                        "id": cid,
                        "role": "assistant",
                        "kind": "system_card",
                        "content": "",
                        "cards": [card],
                    }));
                }
            }
        }

        let active_reply_question_id = projected_cards
            .iter()
            .find(|c| {
                c["kind"].as_str() == Some("question")
                    && c["resolvedState"].as_str() != Some("resolved")
                    && c["refs"]["replyMessageId"]
                        .as_str()
                        .is_some_and(|s| !s.is_empty())
            })
            .and_then(|c| c["refs"]["replyMessageId"].as_str())
            .map(|s| json!(s))
            .unwrap_or(Value::Null);

        let mut out = json!({
            "ok": true,
            "messages": page,
            "nextCursor": next_cursor,
            "activeReplyQuestionId": active_reply_question_id,
        });
        if let Some(original) = logical_page {
            for key in [
                "nextCursor",
                "hasMore",
                "sourceVersion",
                "conversationId",
                "logicalConversationId",
            ] {
                out[key] = original[key].clone();
            }
        }
        if let Some(map) = out.as_object_mut() {
            if opts.process_for.is_some() {
                map.insert("processMessageId".into(), json!(process_message_id));
            } else if before.is_none() && (!profile.is_global() && profile.familiarize.is_none()) {
                map.insert(
                    "familiarizeOffer".into(),
                    json!(default_familiarize_offer()),
                );
            }
        }
        out
    }
}
