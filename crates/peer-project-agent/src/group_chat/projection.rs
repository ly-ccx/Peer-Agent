//! Derived membership intervals and public views. No journal payload is returned wholesale.
use super::*;
use peer_protocol::orchestration::{page_cursor, page_offset};

#[derive(Default)]
pub(super) struct Index {
    pub(super) last_action: Option<Value>,
    pub(super) joined: HashMap<String, (u64, Option<String>)>,
    pub(super) charges: Vec<Value>,
    pub(super) activity: Activity,
    pub(super) receipts: HashMap<String, (String, Value)>,
}
fn fold(index: &mut Index, event: GroupEvent) {
    index.activity.observe(&event);
    let p = &event.payload;
    if event.kind == GroupEventKind::MemberChanged
        && let Some(ids) = p["meta"]["memberBotIds"].as_array()
    {
        index.joined.retain(|id, _| ids.iter().any(|v| v == id));
        for id in ids.iter().filter_map(Value::as_str) {
            index.joined.entry(id.to_owned()).or_insert_with(|| {
                (
                    event.seq,
                    p["registrations"][id].as_str().map(str::to_owned),
                )
            });
        }
    }
    if p["triggerRef"].is_object() {
        let r = &p["receipt"];
        if r["ok"] == true && r["groupChatId"] == event.group_id {
            let post = if r["status"] == "created" {
                &r["opening"]
            } else {
                r
            };
            let actor = event
                .author_bot_id
                .as_deref()
                .or_else(|| r["createdBy"]["botId"].as_str());
            index.last_action = Some(
                json!({"groupChatId":event.group_id,"actorBotId":actor,"seq":event.seq,"messageId":event.message_id,
                "status":if post.is_null(){&r["status"]}else{&post["status"]}}),
            );
        }
        index.charges.push(p["triggerRef"].clone());
        if let Some(key) = p["operation"]["key"].as_str() {
            index.receipts.insert(
                key.into(),
                (
                    p["operation"]["fingerprint"]
                        .as_str()
                        .unwrap_or_default()
                        .into(),
                    p["receipt"].clone(),
                ),
            );
        }
    }
}
pub(super) fn index(j: &GroupJournal) -> Result<std::sync::Arc<Index>> {
    use std::sync::Arc;
    type Entry = (String, (GroupCheckpoint, Arc<Index>));
    static CACHE: OnceLock<Mutex<VecDeque<Entry>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Mutex::default);
    let id = &j.snapshot().ok_or(StoreError::NotFound)?.meta.id;
    let prior = {
        let mut lock = cache.lock().unwrap_or_else(|e| e.into_inner());
        lock.iter()
            .position(|(key, _)| key == id)
            .and_then(|i| lock.remove(i))
            .and_then(|(_, (stamp, idx))| Arc::try_unwrap(idx).ok().map(|x| (stamp, x)))
    };
    let (stamp, idx) = j.fold_observation(prior, fold)?;
    let idx = Arc::new(idx);
    if let Some(stamp) = stamp {
        let mut lock = cache.lock().unwrap_or_else(|e| e.into_inner());
        lock.push_front((id.clone(), (stamp, idx.clone())));
        lock.truncate(256);
    }
    Ok(idx)
}
impl Index {
    pub(super) fn floor(&self, p: &BotProfile) -> Result<u64> {
        self.joined
            .get(&p.workspace_id)
            .filter(|(_, reg)| reg.is_none() || reg == &p.registration_id)
            .map(|(seq, _)| *seq)
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))
    }
}
pub(super) fn public(s: &str) -> bool {
    crate::memory_secret_reason(s).is_none() && crate::redact_shell_output(s) == s
}
fn safe(s: &str) -> &str {
    if public(s) { s } else { "[redacted]" }
}
fn stale() -> ProjectError {
    ProjectError::code("STALE_CURSOR")
}
impl GroupChatOrchestrator {
    pub(super) fn list_for(&self, actor: &BotProfile, args: &Value) -> Result<Value> {
        let mut rows = vec![];
        for id in self.store.ids()? {
            let row = self.store.transact(&id, false, |j| -> Result<_> {
                let Some(s) = j.snapshot() else { return Ok(None) };
                if s.meta.archived || !s.meta.member_bot_ids.contains(&actor.workspace_id) {
                    return Ok(None);
                }
                let idx = index(j)?;
                if idx.floor(actor).is_err() {
                    return Ok(None);
                }
                let ids = s.meta.member_bot_ids.iter().filter(|id| self.profile(id).is_some_and(|p| idx.floor(&p).is_ok())).collect::<Vec<_>>();
                Ok(Some(json!({"groupChatId":id,"title":safe(&s.meta.title),"memberBotIds":ids,"coordinatorBotId":s.meta.coordinator_bot_id,
                    "revision":s.meta.revision,"latestSeq":s.latest_seq,"updatedAt":s.meta.updated_at,"busy":idx.activity.busy()})))
            })?;
            if let Some(row) = row {
                rows.push(row)
            }
        }
        rows.sort_by(|a, b| {
            b["updatedAt"]
                .as_str()
                .cmp(&a["updatedAt"].as_str())
                .then(a["groupChatId"].as_str().cmp(&b["groupChatId"].as_str()))
        });
        let binding = json!(sha256_json(&json!([
            actor.workspace_id,
            actor.registration_id,
            rows
        ])));
        let start = page_offset(&binding, args["cursor"].as_str())
            .filter(|n| *n <= rows.len() as u64)
            .ok_or_else(stale)? as usize;
        let mut end = (start + args["limit"].as_u64().unwrap_or(10) as usize).min(rows.len());
        let mut cut = false;
        loop {
            let out = json!({"ok":true,"items":&rows[start..end],"snapshotRevision":binding,"nextCursor":(end<rows.len()).then(||page_cursor(&binding,end as u64)),"truncated":cut});
            if out.to_string().len() <= 12 * 1024 {
                return Ok(out);
            }
            if end <= start + 1 {
                return Err(ProjectError::code("SOURCE_UNAVAILABLE"));
            }
            end -= 1;
            cut = true;
        }
    }
    pub(super) fn read_for(&self, actor: &BotProfile, args: &Value) -> Result<Value> {
        let id = args["group_id"].as_str().ok_or_else(stale)?;
        self.store.transact(id, false, |j| {
            let s = j.snapshot().filter(|s| !s.meta.archived && s.meta.member_bot_ids.contains(&actor.workspace_id)).ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
            let idx = index(j)?;
            let floor = s.boundary_seq.max(idx.floor(actor)?);
            let members = s
                .meta
                .member_bot_ids
                .iter()
                .filter_map(|id| self.profile(id))
                .filter(|p| idx.floor(p).is_ok())
                .map(|p| json!({"botId":p.workspace_id,"name":safe(&p.display_name)}))
                .collect::<Vec<_>>();
            let creator = s.meta.created_by_bot_id.as_ref().zip(s.meta.created_by_name.as_ref()).map(|(bot, name)| json!({"botId":bot,"name":safe(name)}));
            let mut out = json!({"ok":true,"group":{"groupChatId":id,"title":safe(&s.meta.title),"revision":s.meta.revision,"coordinatorBotId":s.meta.coordinator_bot_id,"members":members,"createdBy":creator},
                "messages":[],"latestSeq":s.latest_seq,"snapshotSeq":s.latest_seq,"nextBeforeCursor":null,"nextAfterSeq":null,"truncated":false});
            let binding = json!([actor.registration_id, id, s.meta.revision, floor]);
            let forward = args["after_seq"].is_u64();
            let mut seq = if forward {
                args["after_seq"].as_u64().unwrap().max(floor) + 1
            } else if let Some(c) = args["before_cursor"].as_str() {
                page_offset(&binding, Some(c)).filter(|n| *n <= s.latest_seq).ok_or_else(stale)?
            } else {
                s.latest_seq
            };
            let limit = args["limit"].as_u64().unwrap_or(12) as usize;
            let mut scanned = 0;
            while seq > floor && seq <= s.latest_seq && scanned < 100 && out["messages"].as_array().unwrap().len() < limit {
                let ev = j.event(seq)?.ok_or(StoreError::HistoryCorrupt)?;
                if matches!(ev.kind, GroupEventKind::UserInput | GroupEventKind::BotMessage)
                    && let Some(raw) = ev.payload["text"].as_str()
                {
                    let text = safe(raw);
                    let mut n = text.len().min(2048);
                    while !text.is_char_boundary(n) {
                        n -= 1
                    }
                    let cut = n != raw.len() || text != raw;
                    let mut msg = json!({"seq":seq,"messageId":ev.message_id,"at":ev.at,"authorKind":ev.author_kind,"text":&text[..n],"truncated":cut});
                    if let Some(author) = ev.author_bot_id {
                        msg["authorBotId"] = author.into();
                        msg["authorName"] = json!(ev.payload["authorName"].as_str().map(safe));
                    }
                    out["messages"].as_array_mut().unwrap().push(msg);
                    if out.to_string().len() + 128 > 16384 {
                        out["messages"].as_array_mut().unwrap().pop();
                        if out["messages"] == json!([]) {
                            return Err(ProjectError::code("SOURCE_UNAVAILABLE"));
                        }
                        out["truncated"] = true.into();
                        break;
                    }
                    if cut {
                        out["truncated"] = true.into();
                    }
                }
                scanned += 1;
                if forward { seq += 1 } else { seq -= 1 }
            }
            if !forward {
                out["messages"].as_array_mut().unwrap().reverse();
            }
            if seq > floor && seq <= s.latest_seq {
                if forward {
                    out["nextAfterSeq"] = (seq - 1).into()
                } else {
                    out["nextBeforeCursor"] = page_cursor(&binding, seq).into()
                }
                if scanned == 100 {
                    out["truncated"] = true.into();
                }
            }
            Ok(out)
        })
    }
}
