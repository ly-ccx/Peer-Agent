//! The worker owns the cursor and keyed entities. A reset can replace only these
//! and the committed timeline. Composer state belongs to the UI thread.
use super::*;
use peer_contract::{ProjectionDeltaNotification as Delta, projection::*};

#[derive(Default)]
pub(super) struct OrderedProjectionStore {
    generation: u64,
    seq: u64,
    logical: String,
    items_by_id: HashMap<String, MatterProjectionV2>,
    attempts_by_id: HashMap<String, TurnAttemptProjection>,
    rail_by_id: HashMap<String, QuietRailProjection>,
    actions_by_id: HashMap<String, NeedsYouActionProjection>,
    messages_by_id: HashMap<String, ConversationMessage>,
}
#[derive(Debug, PartialEq)]
enum Step {
    Ignore,
    Apply,
    Replay(u64, u64),
    Reset,
}
impl OrderedProjectionStore {
    fn step(&self, p: &ReadProjectionV1Response) -> Step {
        if !p.logical_conversation_id.is_empty() && p.logical_conversation_id != self.logical {
            return Step::Ignore;
        }
        if p.generation < self.generation {
            return Step::Ignore;
        }
        if p.reset_required || p.generation != self.generation {
            return Step::Reset;
        }
        if p.snapshot_seq <= self.seq {
            return Step::Ignore;
        }
        if p.snapshot_seq == self.seq + 1 {
            Step::Apply
        } else {
            Step::Replay(self.generation, self.seq)
        }
    }
    fn update(&mut self, p: &ReadProjectionV1Response) {
        self.generation = p.generation;
        self.seq = p.snapshot_seq;
        self.logical.clone_from(&p.logical_conversation_id);
        for id in &p.tombstones {
            match id.split_once(':') {
                Some(("item", key)) => {
                    self.items_by_id.remove(key);
                }
                Some(("attempt", key)) => {
                    self.attempts_by_id.remove(key);
                }
                Some(("rail", key)) => {
                    self.rail_by_id.remove(key);
                }
                Some(("action", key)) => {
                    self.actions_by_id.remove(key);
                }
                Some(("message", key)) => {
                    self.messages_by_id.remove(key);
                }
                _ => {
                    self.items_by_id.remove(id);
                }
            }
        }
        macro_rules! upsert {
            ($field:ident,$map:ident,$key:ident) => {
                for entity in &p.$field {
                    self.$map.insert(entity.$key.clone(), entity.clone());
                }
            };
        }
        upsert!(items, items_by_id, matter_id);
        upsert!(attempts, attempts_by_id, attempt_id);
        upsert!(rail, rail_by_id, event_id);
        upsert!(actions, actions_by_id, action_id);
    }
    fn apply(&mut self, delta: Delta, snapshot: &mut RuntimeSnapshot) {
        let ws = delta.workspace_id;
        let mut page = delta.projection;
        self.update(&page);
        if let Some(prev) = snapshot.projections.get_mut(&ws) {
            // Preserve the server's page order for unchanged entries.
            macro_rules! reconcile {
                ($field:ident,$map:ident,$key:ident) => {{
                    let mut old = std::mem::take(&mut prev.wire.$field);
                    let changed = page
                        .$field
                        .iter()
                        .map(|e| e.$key.clone())
                        .collect::<std::collections::HashSet<_>>();
                    old.retain(|e| self.$map.contains_key(&e.$key) && !changed.contains(&e.$key));
                    for (row, index) in page.$field.drain(..).zip(delta.positions.$field) {
                        old.insert(index, row);
                    }
                    page.$field = old;
                }};
            }
            reconcile!(items, items_by_id, matter_id);
            reconcile!(attempts, attempts_by_id, attempt_id);
            reconcile!(rail, rail_by_id, event_id);
            reconcile!(actions, actions_by_id, action_id);
        }
        let conv = snapshot.conversations.entry(ws.clone()).or_default();
        for id in page
            .tombstones
            .iter()
            .filter_map(|s| s.strip_prefix("message:"))
        {
            conv.messages.retain(|m| m.id != id);
        }
        let mut prior: Vec<ConversationMessage> = conv.messages.iter().cloned().collect();
        for row in delta.messages {
            let Some(row) = crate::rpc::conversation::message(0, row, &prior) else {
                continue;
            };
            prior.push(row.clone());
            self.messages_by_id.insert(row.id.clone(), row.clone());
            let existing = conv.messages.iter_mut().find(|m| {
                m.id == row.id
                    || (m.id.starts_with("live:")
                        && row.turn_id.is_some()
                        && m.turn_id == row.turn_id
                        && row.role == ConversationRole::Assistant)
                    || (row.input_id.is_some() && m.input_id == row.input_id && m.role == row.role)
            });
            if let Some(m) = existing {
                *m = row
            } else {
                conv.messages.push(row)
            }
        }
        if conv.logical_conversation_id.is_empty() {
            conv.logical_conversation_id
                .clone_from(&page.logical_conversation_id);
        }
        snapshot.projections.insert(ws.clone(), page.into());
        super::receipts::present(snapshot);
    }
}
impl RuntimeBridge {
    pub(super) fn drop_subscriptions(&self) {
        if let Ok(mut stores) = self.ordered.lock() {
            stores.clear();
        }
    }
    pub(super) fn subscribed(&self, ws: &str) -> bool {
        self.ordered.lock().is_ok_and(|s| s.contains_key(ws))
    }
    pub(super) fn baseline(&self, ws: &str, p: ProjectionSnapshot) {
        self.publish_baseline(ws, p, None)
    }
    fn publish_baseline(&self, ws: &str, p: ProjectionSnapshot, ticket: Option<u64>) {
        let mut store = OrderedProjectionStore::default();
        store.update(&p.wire);
        let mut applied = false;
        let mut restored = false;
        if let Ok(mut stores) = self.ordered.lock() {
            self.update_snapshot(|s| {
                if s.ready && (!s.connected || !s.bots.iter().any(|b| b.workspace_id == ws)) {
                    return;
                }
                if let Some(id) = ticket {
                    if s.projection_reads.get(ws) != Some(&reads::Read::Pending(id)) {
                        return;
                    }
                    s.projection_reads.insert(ws.into(), reads::Read::Confirmed);
                }
                if s.main_runtime_conversation_id(ws)
                    .is_some_and(|id| id != p.logical_conversation_id)
                {
                    return;
                }
                if s.projections.get(ws).is_some_and(|prior| {
                    prior.logical_conversation_id == p.logical_conversation_id
                        && (prior.generation, prior.snapshot_seq) > (p.generation, p.snapshot_seq)
                }) {
                    return;
                }
                if let Some(prior) = s.projections.get_mut(ws)
                    && prior.logical_conversation_id == p.logical_conversation_id
                    && (prior.generation, prior.snapshot_seq) == (p.generation, p.snapshot_seq)
                    && prior.actions != p.actions
                {
                    // A conflicting replay has no authority to restore controls.
                    stores.remove(ws);
                    discard_actions(prior);
                    return;
                }
                if let Some(thread) = s.conversations.get_mut(ws) {
                    if thread.logical_conversation_id.is_empty() {
                        thread
                            .logical_conversation_id
                            .clone_from(&p.logical_conversation_id);
                    }
                    store.messages_by_id.extend(
                        thread
                            .messages
                            .iter()
                            .filter(|m| !m.streaming)
                            .map(|m| (m.id.clone(), m.clone())),
                    );
                }
                stores.insert(ws.to_owned(), store);
                let unresolved = |page: &ProjectionSnapshot| {
                    page.attempts
                        .iter()
                        .filter(|a| {
                            a.state == peer_contract::projection::AttemptState::EffectUnknown
                                && a.superseded_by_attempt_id.is_none()
                        })
                        .count()
                };
                if let Some(prior) = s.projections.get(ws)
                    && prior.logical_conversation_id == p.logical_conversation_id
                    && let Some(bot) = s.bots.iter_mut().find(|b| b.workspace_id == ws)
                {
                    let resolved = unresolved(prior).saturating_sub(unresolved(&p));
                    bot.state.needs_you = bot.state.needs_you.saturating_sub(resolved as u32);
                }
                s.projections.insert(ws.to_owned(), p);
                restored = ticket.is_some() && super::send_check::restore(s, ws);
                applied = true;
            });
        }
        if restored && let Some((rpc, worker)) = self.read_client.get()
            && let Some(bridge) = self.owner.upgrade()
        {
            let rpc = rpc.clone();
            worker.spawn(async move { super::send_check::reconcile(&rpc, &bridge).await; });
        }
        if applied {
            super::delivery::auto_check(self, ws);
        }
    }
    fn accept(&self, delta: Delta, replay: bool) -> Step {
        let Ok(mut stores) = self.ordered.lock() else {
            return Step::Reset;
        };
        let Some(store) = stores.get_mut(&delta.workspace_id) else {
            return Step::Reset;
        };
        if delta.projection.logical_conversation_id != store.logical {
            return Step::Ignore;
        }
        let step = store.step(&delta.projection);
        // If a concurrent baseline load already advanced `store.seq` to the exact same
        // `(generation, snapshot_seq)` without carrying `delta.messages`, recover any
        // missing message rows from this same-seq delta without regressing projection seq.
        if step == Step::Ignore
            && delta.projection.generation == store.generation
            && delta.projection.snapshot_seq == store.seq
            && !delta.messages.is_empty()
        {
            let ws = delta.workspace_id;
            let incoming = delta.messages;
            self.update_snapshot(|s| {
                if s.main_runtime_conversation_id(&ws)
                    .is_some_and(|id| id != store.logical)
                    || (s.ready && !s.projections.contains_key(&ws))
                {
                    return;
                }
                let conv = s.conversations.entry(ws).or_default();
                let mut prior: Vec<ConversationMessage> = conv.messages.iter().cloned().collect();
                for row in incoming {
                    let Some(row) = crate::rpc::conversation::message(0, row, &prior) else {
                        continue;
                    };
                    if store.messages_by_id.contains_key(&row.id) {
                        continue;
                    }
                    prior.push(row.clone());
                    store.messages_by_id.insert(row.id.clone(), row.clone());
                    let existing = conv.messages.iter_mut().find(|m| {
                        m.id == row.id
                            || (m.id.starts_with("live:")
                                && row.turn_id.is_some()
                                && m.turn_id == row.turn_id
                                && row.role == ConversationRole::Assistant)
                            || (row.input_id.is_some()
                                && m.input_id == row.input_id
                                && m.role == row.role)
                    });
                    if let Some(m) = existing {
                        *m = row;
                    } else {
                        conv.messages.push(row);
                    }
                }
                super::receipts::present(s);
            });
            return Step::Apply;
        }
        if step == Step::Apply || (replay && matches!(step, Step::Replay(..))) {
            // Malformed ordering metadata cannot be allowed to drop rows or panic a client.
            macro_rules! valid {
                ($field:ident,$map:ident,$key:ident,$prefix:literal) => {{
                    let entities = &delta.projection.$field;
                    let indices = &delta.positions.$field;
                    let mut keys = std::collections::HashSet::new();
                    let removed = delta
                        .projection
                        .tombstones
                        .iter()
                        .filter_map(|k| k.strip_prefix($prefix))
                        .filter(|k| store.$map.contains_key(*k))
                        .collect::<std::collections::HashSet<_>>();
                    let unchanged = store.$map.len().saturating_sub(
                        removed.len()
                            + entities
                                .iter()
                                .filter(|e| store.$map.contains_key(&e.$key))
                                .count(),
                    );
                    entities.len() == indices.len()
                        && entities
                            .iter()
                            .all(|e| keys.insert(&e.$key) && !removed.contains(e.$key.as_str()))
                        && indices.windows(2).all(|w| w[0] < w[1])
                        && indices.iter().enumerate().all(|(i, n)| *n <= unchanged + i)
                }};
            }
            if !(valid!(items, items_by_id, matter_id, "item:")
                && valid!(attempts, attempts_by_id, attempt_id, "attempt:")
                && valid!(rail, rail_by_id, event_id, "rail:")
                && valid!(actions, actions_by_id, action_id, "action:"))
            {
                return Step::Reset;
            }
            self.update_snapshot(|s| {
                if s.main_runtime_conversation_id(&delta.workspace_id)
                    .is_some_and(|id| id != store.logical)
                    || (s.ready && !s.projections.contains_key(&delta.workspace_id))
                {
                    return;
                }
                store.apply(delta, s);
            });
            return Step::Apply;
        }
        step
    }
    // Drop both the keyed delta base and its controls, retaining the readable
    // page. A late error cannot revoke a newer revision or a different thread.
    pub(super) fn invalidate_actions(&self, ws: &str, prior: &ProjectionSnapshot) {
        self.invalidate_read_actions(ws, prior, None);
    }
    fn invalidate_read_actions(&self, ws: &str, prior: &ProjectionSnapshot, ticket: Option<u64>) {
        if let Ok(mut stores) = self.ordered.lock() {
            self.update_snapshot(|s| {
                if let Some(id) = ticket
                    && (s.projection_reads.get(ws) != Some(&reads::Read::Pending(id))
                        || s.main_runtime_conversation_id(ws).as_ref()
                            != Some(&prior.logical_conversation_id))
                {
                    return;
                }
                let Some(page) = s.projections.get_mut(ws) else {
                    return;
                };
                if page.logical_conversation_id != prior.logical_conversation_id
                    || (page.generation, page.snapshot_seq)
                        != (prior.generation, prior.snapshot_seq)
                {
                    return;
                }
                stores.remove(ws);
                discard_actions(page);
            });
        }
    }
}
fn discard_actions(page: &mut ProjectionSnapshot) {
    page.wire.discard_actions();
    page.items = page
        .wire
        .items
        .iter()
        .map(crate::rpc::MatterProjectionItem::from)
        .collect();
}

pub(super) async fn load(
    rpc: &PeerRpcClient,
    bridge: &RuntimeBridge,
    mut req: ReadProjectionRequest,
) {
    let ws = req.workspace_id.clone();
    // Legacy roster placeholders are not authorized V1 logical identities.
    if req.logical_conversation_id.is_empty() || req.logical_conversation_id == format!("bot:{ws}")
    {
        return;
    }
    req.cursor = Some("ordered:v1".into());
    let mut ticket = None;
    let mut prior = None;
    bridge.update_snapshot(|s| {
        if !s.connected
            || s.main_runtime_conversation_id(&ws).as_ref() != Some(&req.logical_conversation_id)
            || !s
                .bots
                .iter()
                .any(|bot| bot.workspace_id == ws && bot.effective_bot_id() == req.bot_id)
            || matches!(s.projection_reads.get(&ws), Some(reads::Read::Pending(_)))
        {
            return;
        }
        prior = s.projections.get(&ws).cloned();
        ticket = Some(s.revision + 1);
        s.projection_reads
            .insert(ws.clone(), reads::Read::Pending(s.revision + 1));
    });
    let Some(id) = ticket else { return };
    let retryable = match rpc.read_projection_v1(&req).await {
        Ok(page) if page.logical_conversation_id == req.logical_conversation_id => {
            bridge.publish_baseline(&ws, page, ticket);
            return;
        }
        Ok(_) => false,
        Err(err) => {
            if let Some(page) = prior
                .as_ref()
                .filter(|p| p.logical_conversation_id == req.logical_conversation_id)
            {
                bridge.invalidate_read_actions(&ws, page, ticket);
            }
            matches!(
                err,
                peer_core_rpc::LocalCoreError::Timeout { .. }
                    | peer_core_rpc::LocalCoreError::Disconnected { .. }
            ) || matches!(
                &err,
                peer_core_rpc::LocalCoreError::Rpc(rpc_err)
                    if rpc_err
                        .data
                        .as_ref()
                        .and_then(|d| d.get("retryable"))
                        .and_then(serde_json::Value::as_bool)
                        == Some(true)
            )
        }
    };
    let fail = move |b: &RuntimeBridge, ws: &str| {
        b.update_snapshot(|s| {
            if s.projection_reads.get(ws) == Some(&reads::Read::Pending(id)) {
                s.projection_reads.insert(ws.into(), reads::Read::Failed);
            }
        })
    };
    if retryable && let Some(b) = bridge.owner.upgrade() {
        let rpc = rpc.clone();
        tokio::spawn(async move {
            for ms in [600, 1500, 3000] {
                tokio::time::sleep(Duration::from_millis(ms)).await;
                if b.snapshot().projection_reads.get(&ws) != Some(&reads::Read::Pending(id)) {
                    return;
                }
                if let Ok(page) = rpc.read_projection_v1(&req).await
                    && page.logical_conversation_id == req.logical_conversation_id
                {
                    b.publish_baseline(&ws, page, ticket);
                    return;
                }
            }
            fail(&b, &ws);
        });
    } else {
        fail(bridge, &ws)
    }
}
pub(super) async fn dispatch(
    rpc: &PeerRpcClient,
    bridge: &RuntimeBridge,
    method: &str,
    params: serde_json::Value,
) {
    use peer_contract::registry::*;
    if method == PROJECT_BOT_PROJECTION_DELTA {
        return receive(rpc, bridge, params).await;
    }
    let ws = if method == PROJECT_BOT_ACTIVITY {
        let Some(activity) = BotActivityNotification::from_params(&params) else {
            return;
        };
        let finished = activity.finished;
        let ws = activity.workspace_id.clone();
        bridge.update_snapshot(|s| merge_bot_activity(s, activity));
        if !finished {
            return;
        }
        ws
    } else {
        match peer_contract::decode_notification::<ProjectBotConversationChanged>(method, params) {
            Ok(change) => change.workspace_id,
            Err(err) => {
                eprintln!("Invalid conversation change: {err}");
                return;
            }
        }
    };
    if !bridge.subscribed(&ws) {
        hydrate_single_projection(rpc, bridge, &ws).await;
        hydrate_conversation_window(rpc, bridge, &ws, None).await;
    }
}
pub(super) async fn receive(
    rpc: &PeerRpcClient,
    bridge: &RuntimeBridge,
    params: serde_json::Value,
) {
    let ws = params["workspaceId"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let prior = bridge.snapshot().projections.get(&ws).cloned();
    if let Some(page) = &prior {
        let incoming = params["generation"]
            .as_u64()
            .zip(params["snapshotSeq"].as_u64());
        if params["logicalConversationId"]
            .as_str()
            .is_some_and(|id| id != page.logical_conversation_id)
            || incoming.is_some_and(|version| version < (page.generation, page.snapshot_seq))
        {
            return;
        }
    }
    let mut required_seq = 0;
    let step = match peer_contract::decode_notification::<
        peer_contract::registry::ProjectBotProjectionDelta,
    >(
        peer_contract::registry::PROJECT_BOT_PROJECTION_DELTA,
        params,
    ) {
        Ok(delta) => {
            required_seq = delta.projection.snapshot_seq;
            bridge.accept(delta, false)
        }
        Err(err) => {
            eprintln!("Projection delta decode failed: {err}");
            Step::Reset
        }
    };
    if matches!(step, Step::Ignore | Step::Apply) {
        return;
    }
    if let Step::Replay(generation, seq) = step {
        let snap = bridge.snapshot();
        if let Some(bot) = snap.bots.iter().find(|b| b.workspace_id == ws) {
            let req = ReadProjectionRequest {
                workspace_id: ws.clone(),
                bot_id: bot.effective_bot_id().into(),
                logical_conversation_id: snap.main_runtime_conversation_id(&ws).unwrap_or_default(),
                locale: snap.locale,
                limit: 20,
                after_seq: Some(seq),
                cursor: Some(format!("ordered:v1:{generation}")),
            };
            match rpc
                .call::<peer_contract::registry::ProjectBotReadProjectionV1>(&req)
                .await
            {
                Ok(peer_contract::ProjectionRead::Replay(delta))
                    if delta.workspace_id == ws
                        && !delta.projection.reset_required
                        && delta.projection.generation == generation
                        && delta.projection.snapshot_seq >= required_seq =>
                {
                    if bridge.accept(delta, true) == Step::Apply {
                        return;
                    }
                }
                Ok(peer_contract::ProjectionRead::Snapshot(page))
                    if page.reset_required
                        && page.logical_conversation_id == req.logical_conversation_id =>
                {
                    bridge.baseline(&ws, page.into());
                    hydrate_conversation_window(rpc, bridge, &ws, None).await;
                    return;
                }
                Err(err) => eprintln!("Projection replay failed: {err}"),
                _ => {}
            }
        }
    }
    if let Some(page) = &prior {
        bridge.invalidate_actions(&ws, page);
    }
    hydrate_single_projection(rpc, bridge, &ws).await;
    hydrate_conversation_window(rpc, bridge, &ws, None).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use peer_core_rpc::{
        CoreEngine, CoreServerConfig, LocalCoreClient, LocalCoreClientConfig, serve_connection,
    };
    use peer_store::matter::v10::{Fence, MatterKernelV10, Operation};
    use serde_json::json;

    fn delta(seq: u64) -> Delta {
        Delta {
            workspace_id: "w".into(),
            projection: ReadProjectionV1Response {
                generation: 1,
                logical_conversation_id: "l".into(),
                snapshot_seq: seq,
                ..Default::default()
            },
            positions: Default::default(),
            messages: vec![],
        }
    }
    #[test]
    fn invalid_action_update_revokes_only_the_current_page_and_its_delta_base() {
        let bridge = RuntimeBridge::new_isolated();
        let mut page = delta(3).projection;
        page.actions.push(serde_json::from_value(json!({
            "actionId":"reconcile-m","kind":"reconcile","target":"m","display":{"zh":"","en":""},
            "priority":1,"version":1,"enabled":true,"subject":{"matterId":"m"}
        })).unwrap());
        bridge.baseline("w", page.clone().into());
        let old = bridge.snapshot().projections["w"].clone();
        page.snapshot_seq = 4;
        bridge.baseline("w", page.into());
        bridge.invalidate_actions("w", &old);
        let fresh = bridge.snapshot().projections["w"].clone();
        assert_eq!(fresh.actions.len(), 1);
        bridge.invalidate_actions("w", &fresh);
        assert!(bridge.snapshot().projections["w"].actions.is_empty());
        assert_eq!(bridge.snapshot().projections["w"].snapshot_seq, 4);
        bridge.baseline("w", fresh.clone());
        assert!(bridge.snapshot().projections["w"].actions.is_empty());
        assert_eq!(bridge.accept(delta(5), false), Step::Reset);
        let mut newer = fresh;
        newer.wire.snapshot_seq = 5;
        bridge.baseline("w", newer);
        assert_eq!(bridge.snapshot().projections["w"].actions.len(), 1);
    }

    #[test]
    fn duplicate_gap_tombstone_and_reset() {
        let bridge = RuntimeBridge::new_isolated();
        bridge.baseline("w", delta(3).projection.into());
        let before = bridge.snapshot();
        let mut wrong = delta(3);
        wrong.projection.logical_conversation_id = "different".into();
        wrong
            .messages
            .push(serde_json::from_value(json!({"id":"wrong","content":"wrong"})).unwrap());
        assert_eq!(bridge.accept(wrong, false), Step::Ignore);
        for seq in [3, 1, 2, 3] {
            assert_eq!(bridge.accept(delta(seq), false), Step::Ignore)
        }
        assert_eq!(before, bridge.snapshot());
        let mut update = delta(4);
        update
            .messages
            .push(serde_json::from_value(json!({"id":"msg:1","content":"hello"})).unwrap());
        assert_eq!(bridge.accept(update, false), Step::Apply);
        assert_eq!(
            bridge.snapshot().conversations["w"].messages[0].content,
            "hello"
        );
        assert_eq!(bridge.accept(delta(6), false), Step::Replay(1, 4));
        let mut replay = delta(6);
        replay.projection.tombstones.push("message:msg:1".into());
        assert_eq!(bridge.accept(replay, true), Step::Apply);
        assert!(bridge.snapshot().conversations["w"].messages.is_empty());
        let mut reset = delta(7);
        reset.projection.reset_required = true;
        assert_eq!(bridge.accept(reset, false), Step::Reset);
        let mut changed = delta(1);
        changed.projection.generation = 2;
        assert_eq!(bridge.accept(changed, false), Step::Reset);
    }
    async fn connect(engine: Arc<CoreEngine>, home: &std::path::Path) -> PeerRpcClient {
        let (a, b) = tokio::io::duplex(1024 * 1024);
        let (r, w) = tokio::io::split(a);
        tokio::spawn(serve_connection(engine, r, w));
        let (r, w) = tokio::io::split(b);
        PeerRpcClient::from_client(
            LocalCoreClient::connect_io(
                r,
                w,
                LocalCoreClientConfig::new(home).with_heartbeat_interval(None),
            )
            .await
            .unwrap(),
        )
    }

    #[tokio::test]
    async fn real_core_ordered_projection_and_reconnect() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("llm-providers.json"),
            serde_json::json!({
                "version": 2,
                "channels": [{
                    "id": "openai",
                    "provider": "openai",
                    "channelId": "openai-compatible",
                    "authMethod": "api_key",
                    "apiKeyConfigured": true,
                    "baseUrl": "http://127.0.0.1:1/v1"
                }],
                "models": [{
                    "id": "mock-entry",
                    "model": "mock-e2e-model",
                    "groupId": "openai",
                    "enabled": true,
                    "apiKeyConfigured": true
                }]
            })
            .to_string(),
        )
        .unwrap();
        let repo = tempfile::tempdir().unwrap();
        let engine = CoreEngine::new(
            CoreServerConfig::new(env!("CARGO_PKG_VERSION"), home.path().into()),
            Default::default(),
            None,
        )
        .unwrap();
        let ctx = engine.context_for_client(0);
        let (bound, profile) = ctx
            .project_host
            .host()
            .bind_workspace(repo.path(), Some("Ordered"))
            .unwrap();
        let ws = bound.workspace_id;
        let bot = profile.registration_id.unwrap();
        let mut k = MatterKernelV10::open_live(home.path()).unwrap();
        let logical = k.logical_for_bot(&ws, &bot).unwrap().unwrap();
        let rpc = connect(engine.clone(), home.path()).await;
        let bridge = RuntimeBridge::new_isolated();
        let bots = rpc.list_bots().await.unwrap().items;
        bridge.update_snapshot(|s| {
            s.connected = true;
            s.bots = bots;
            s.locale = "zh".into();
            let thread = s.conversations.entry(ws.clone()).or_default();
            thread.draft_quote = Some(QuoteReference {
                message_id: "ref".into(),
                ..Default::default()
            });
            thread.draft_attachments.push(ComposerAttachmentPayload {
                id: "att".into(),
                ..Default::default()
            });
        });
        // Exercise the real local admission, attempt, sealed reply and timeline
        // commit. Only the model's reply text and legacy terminal hint are fixtures.
        let host = ctx.project_host.host();
        host.ensure_lease(&ws).unwrap();
        let mut complete = |input: &str, n: usize| {
            use peer_store::matter::v10::{ForegroundExecution, Transition};
            let turn = format!("a7f21b43-7e55-4763-862a-{n:012}");
            host.ensure_lease(&ws).unwrap();
            host.submit_user_input(&ws, input, input, None).unwrap();
            let writer = k.workspace_writer_state(&ws).unwrap().unwrap();
            let now = chrono::Utc::now().timestamp_millis();
            let fence = Fence {
                workspace: &ws,
                owner: host.host_id(),
                generation: writer.generation,
                now,
            };
            let attempt = k
                .claim_next_due_input(
                    Operation {
                        fence,
                        key: &format!("claim-{n}"),
                    },
                    &logical,
                    now + 120000,
                )
                .unwrap()
                .unwrap();
            assert_eq!(attempt.input_id, input);
            k.transition_attempt(
                Operation {
                    fence,
                    key: &format!("running-{n}"),
                },
                &attempt.attempt_id,
                attempt.version,
                Transition::Running(&turn),
            )
            .unwrap();
            let c = ForegroundExecution {
                fence,
                bot: &bot,
                logical: &logical,
                generation: k.foreground_head(&ws, &bot, &logical).unwrap().generation,
                attempt: &attempt.attempt_id,
                turn: &turn,
                lease_generation: attempt.lease_generation,
            };
            k.seal_foreground_reply(
                c,
                &json!({"kind":"agent_reply","role":"assistant","content":format!("reply-{n}")}),
            )
            .unwrap();
            k.finish_foreground_reply(c,&json!({"id":turn,"turnId":turn,"kind":"agent_turn","meta":{"diagnosticTiming":{"completedForPresence":true}}}),&[]).unwrap();
            while k
                .commit_next_timeline_item(fence, &logical)
                .unwrap()
                .is_some()
            {}
            turn
        };
        let mut events = rpc.subscribe_events();
        hydrate_single_projection(&rpc, &bridge, &ws).await;
        assert!(
            bridge.subscribed(&ws),
            "{:?}",
            bridge.snapshot().command_error
        );
        let control = connect(engine.clone(), home.path()).await;
        let reference = RuntimeBridge::new_isolated();
        reference.update_snapshot(|s| {
            s.connected = true;
            s.bots = bridge.snapshot().bots;
            s.locale = "zh".into();
        });
        rpc.reads.lock().unwrap().clear();
        let mut bytes = 0;
        for n in 1..=10 {
            let input = format!("input-{n}");
            let turn = complete(&input, n);
            ctx.project_host
                .emit_conversation_changed(&ws, Some(&logical));
            let params = tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    if let LocalCoreEvent::Notification { method, params } =
                        events.recv().await.unwrap()
                        && method == peer_contract::registry::PROJECT_BOT_PROJECTION_DELTA
                    {
                        break params;
                    }
                }
            })
            .await
            .unwrap();
            bytes += params.to_string().len();
            receive(&rpc, &bridge, params.clone()).await;
            receive(&rpc, &bridge, params).await;
            let activity = json!({"workspaceId":ws,"status":"done","activity":{"turnId":turn,"conversationId":logical,"revision":n,"phase":"done","replyText":"","replyTo":[]}});
            dispatch(
                &rpc,
                &bridge,
                peer_contract::registry::PROJECT_BOT_ACTIVITY,
                activity,
            )
            .await;
            dispatch(
                &rpc,
                &bridge,
                peer_contract::registry::PROJECT_BOT_CONVERSATION_CHANGED,
                json!({"workspaceId":ws}),
            )
            .await;
            for _ in 0..2 {
                hydrate_conversation_window(&control, &reference, &ws, None).await;
                hydrate_single_projection(&control, &reference, &ws).await;
            }
            let snapshot = bridge.snapshot();
            let control_snapshot = reference.snapshot();
            assert_eq!(snapshot.conversations[&ws].messages.len(), n * 2);
            assert_eq!(
                snapshot.conversations[&ws]
                    .messages
                    .iter()
                    .collect::<Vec<_>>(),
                control_snapshot.conversations[&ws]
                    .messages
                    .iter()
                    .collect::<Vec<_>>()
            );
            assert_eq!(snapshot.projections[&ws].attempts.len(), n);
            assert_eq!(
                bridge.snapshot().projections[&ws].attempts,
                reference.snapshot().projections[&ws].attempts
            );
        }
        {
            let reads = control.reads.lock().unwrap();
            assert_eq!(reads.len(), 40);
            assert!(rpc.reads.lock().unwrap().is_empty());
            eprintln!(
                "10 frames. Control 40 reads {} returned rows {} response bytes. Ordered 0 reads 0 reread rows {bytes} delta bytes",
                reads.iter().map(|r| r.2).sum::<usize>(),
                reads.iter().map(|r| r.3).sum::<usize>()
            );
        }
        // Drop the eleventh real frame and deliver the twelfth. Replay must be
        // a single request and produce exactly the same authoritative order.
        for n in 11..=12 {
            let input = format!("input-{n}");
            complete(&input, n);
            ctx.project_host
                .emit_conversation_changed(&ws, Some(&logical));
            let params = tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    if let LocalCoreEvent::Notification { method, params } =
                        events.recv().await.unwrap()
                        && method == peer_contract::registry::PROJECT_BOT_PROJECTION_DELTA
                    {
                        break params;
                    }
                }
            })
            .await
            .unwrap();
            if n == 12 {
                receive(&rpc, &bridge, params).await;
            }
        }
        hydrate_single_projection(&control, &reference, &ws).await;
        assert_eq!(
            bridge.snapshot().projections[&ws].attempts,
            reference.snapshot().projections[&ws].attempts
        );
        {
            let reads = rpc.reads.lock().unwrap();
            assert_eq!(reads.len(), 1);
            assert!(!reads[0].1);
            assert_eq!(reads[0].2, 6);
            assert_eq!(bridge.snapshot().conversations[&ws].messages.len(), 24);
            eprintln!("gap replay {:?}", reads[0]);
        }
        control.shutdown(false).await.unwrap();
        let seq = bridge.snapshot().projections[&ws].snapshot_seq;
        let assert_editor =
            crate::ui::composer::continuity::tests::prepare_draft(ws.clone(), logical.clone())
                .await;
        rpc.shutdown(false).await.unwrap();
        bridge.drop_subscriptions();
        engine.shutdown_and_drain().await;
        drop(ctx);
        drop(engine);
        let engine = CoreEngine::new(
            CoreServerConfig::new(env!("CARGO_PKG_VERSION"), home.path().into()),
            Default::default(),
            None,
        )
        .unwrap();
        let rpc = connect(engine.clone(), home.path()).await;
        let reset = rpc
            .read_projection_v1(&ReadProjectionRequest {
                workspace_id: ws.clone(),
                bot_id: bot,
                logical_conversation_id: logical,
                after_seq: Some(seq),
                cursor: Some("ordered:v1".into()),
                limit: 20,
                locale: "zh".into(),
            })
            .await
            .unwrap();
        assert!(reset.reset_required);
        hydrate_single_projection(&rpc, &bridge, &ws).await;
        hydrate_conversation_window(&rpc, &bridge, &ws, None).await;
        let snap = bridge.snapshot();
        assert_eq!(snap.projections[&ws].attempts.len(), 12);
        let thread = &snap.conversations[&ws];
        assert_eq!(thread.messages.len(), 24);
        assert_eq!(thread.draft_quote.as_ref().unwrap().message_id, "ref");
        assert_eq!(thread.draft_attachments[0].id, "att");
        assert_editor();
        rpc.shutdown(false).await.unwrap();
        engine.shutdown_and_drain().await;
    }
}
