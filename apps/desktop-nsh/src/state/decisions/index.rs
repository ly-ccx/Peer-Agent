use super::*;

impl ConversationThreadState {
    /// Fallback active-turn predicate used when `WorkerQueueStore` has not yet
    /// received a versioned `ProjectedTurnState` (`state_revision == 0`).
    pub(crate) fn is_turn_active(&self) -> bool {
        self.has_preparing_attempt
            || self.live_turn.as_ref().is_some_and(|lt| !lt.finished)
            || self.messages.iter().any(|m| {
                (m.role == ConversationRole::Assistant && m.streaming)
                    || (m.role == ConversationRole::User
                        && m.delivery_state == DeliveryReceiptState::Responding)
            })
    }

    /// True once the currently streaming turn has already emitted visible prose.
    pub(crate) fn has_visible_streaming_text(&self) -> bool {
        self.live_turn
            .as_ref()
            .is_some_and(|lt| !lt.finished && !lt.reply_text.trim().is_empty())
            || self.messages.iter().any(|m| {
                m.role == ConversationRole::Assistant && m.streaming && !m.content.trim().is_empty()
            })
    }

    /// Reported engine `(runtime_kind, runtime_manifest_id)` of the active streaming
    /// assistant row, if any.
    pub(crate) fn active_streaming_brand(&self) -> Option<(Option<String>, Option<String>)> {
        self.messages
            .iter()
            .rev()
            .find(|m| {
                m.role == ConversationRole::Assistant
                    && m.streaming
                    && !m.id.starts_with("processing:")
                    && m.runtime_kind.is_some()
            })
            .map(|m| (m.runtime_kind.clone(), m.runtime_manifest_id.clone()))
    }

    pub(crate) fn display_rows(&self) -> History<ConversationMessage> {
        let mut rows = self.messages.clone();
        // ADR 176 Domain 1: never display synthetic `processing:*` rows inside the
        // virtualized timeline; the single footer slot renders `正在处理…` exclusively.
        rows.retain(|m| !m.id.starts_with("processing:"));
        if !self.dismissed_failed_inputs.is_empty() {
            rows.retain(|m| {
                if self.dismissed_failed_inputs.contains(&m.id)
                    || m.input_id
                        .as_ref()
                        .is_some_and(|id| self.dismissed_failed_inputs.contains(id))
                {
                    return false;
                }
                if m.role == ConversationRole::Assistant
                    && m.cards
                        .iter()
                        .any(|c| matches!(c, ConversationCard::Failure(_)))
                    && !m.reply_to.is_empty()
                    && m.reply_to
                        .iter()
                        .all(|id| self.dismissed_failed_inputs.contains(id))
                {
                    return false;
                }
                true
            });
        }
        let mut placements = Vec::new();
        for g in &self.decisions {
            let is_open = matches!(
                g.status,
                DecisionGateStatus::Open
                    | DecisionGateStatus::Pending
                    | DecisionGateStatus::UnknownPending
                    | DecisionGateStatus::Staged
            );
            let turn = g.source_turn.as_ref().and_then(|id| {
                rows.iter()
                    .enumerate()
                    .rev()
                    .find(|(_, m)| m.turn_id.as_ref() == Some(id))
                    .map(|(i, _)| i + 1)
            });
            let time_pos = {
                // Anchor settled gates at their answered/creation instant so later replies
                // always scroll underneath old decision receipts (r45 Chain D).
                let anchor_str = if !is_open {
                    g.answered_time
                        .as_deref()
                        .filter(|s| !s.trim().is_empty())
                        .or_else(|| {
                            (!g.created_at.trim().is_empty()).then_some(g.created_at.as_str())
                        })
                } else {
                    (!g.created_at.trim().is_empty()).then_some(g.created_at.as_str())
                };
                anchor_str
                    .and_then(crate::local_time::instant)
                    .map(|dt| dt.timestamp_millis())
                    .map(|stamp| {
                        rows.iter()
                            .position(|m| m.details.created_ms.is_some_and(|t| t > stamp))
                            .unwrap_or(rows.len())
                    })
            };
            let Some(index) = turn.or(time_pos).or_else(|| is_open.then_some(rows.len())) else {
                // Unanchored legacy settled receipts stay in Matter detail history,
                // never pinned permanently at the bottom of the main chat.
                continue;
            };
            placements.push((index, g));
        }
        placements.sort_by_key(|(i, _)| *i);
        for (index, g) in placements.into_iter().rev() {
            rows.edit().insert(
                index,
                Arc::new(ConversationMessage {
                    id: g.row_id(),
                    role: ConversationRole::System,
                    cards: vec![ConversationCard::DecisionGate(g.clone())],
                    ..Default::default()
                }),
            );
        }
        rows
    }
}

pub(super) fn identity(
    ws: &str,
    bot: &BotListItem,
    d: &MatterDetailSnapshot,
    source: &peer_contract::responses::GateView,
) -> String {
    operation(&json!([
        ws,
        bot.effective_bot_id(),
        bot.effective_conversation_id(),
        d.matter_id,
        source.gate_id,
        source.request_id,
        source.version,
        source.revision
    ]))
}

pub(crate) fn cards(d: &MatterDetailSnapshot) -> Vec<DecisionGateCardModel> {
    let Some(g) = d
        .open_gate
        .as_ref()
        .filter(|_| !d.is_terminal() && !d.cancel_settling)
    else {
        return d.last_answered_gate.clone().into_iter().collect();
    };
    let mut cards = Vec::new();
    for q in d.decision_source.questions.as_deref().unwrap_or_default() {
        let mut src = d.decision_source.clone();
        src.questions = Some(vec![q.clone()]);
        if let Some(mut card) = crate::rpc::matter::decode_gate(&src, &d.matter_id) {
            card.binding.clone_from(&g.binding);
            cards.push(card);
        }
    }
    if cards.is_empty() {
        cards.push(g.clone())
    }
    for card in &mut cards {
        card.number = d.number;
        if let Some(v) = d.decision_answers.get(&card.question_id) {
            card.selected_option_id.clone_from(&v.option_id);
            card.answered_summary = label(card, v);
        }
        card.rejected = matches!(d.submission, Phase::Rejected);
        if matches!(d.submission, Phase::UnknownPending(_)) {
            card.status = DecisionGateStatus::UnknownPending;
        } else if matches!(d.submission, Phase::Submitting(_)) {
            card.status = DecisionGateStatus::Pending
        } else if d.decision_answers.contains_key(&card.question_id) {
            card.status = DecisionGateStatus::Staged;
        }
    }
    cards
}
pub(super) fn label(
    g: &DecisionGateCardModel,
    v: &peer_contract::responses::GateAnswer,
) -> Option<String> {
    g.options
        .iter()
        .find(|o| v.option_id.as_deref() == Some(o.id.as_str()))
        .map(|o| o.label.clone())
        .or_else(|| v.text.clone())
}

pub(in crate::state) fn publish(s: &mut RuntimeSnapshot, ws: &str) {
    let Some(bot) = s.bots.iter().find(|b| b.workspace_id == ws) else {
        return;
    };
    let cid = bot.effective_conversation_id();
    let conv = s.conversations.entry(ws.into()).or_default();
    if !conv.logical_conversation_id.is_empty() && conv.logical_conversation_id != cid {
        return;
    }
    let mut all = Vec::new();
    for d in s.matter_details.values().filter(|d| d.workspace_id == ws) {
        if let Some(g) = &d.open_gate
            && g.binding != identity(ws, bot, d, &d.decision_source)
        {
            continue;
        }
        all.extend(cards(d));
    }
    all.sort_by(|a, b| {
        (
            &a.created_at,
            a.answered_time.as_deref().unwrap_or(""),
            &a.matter_id,
            &a.gate_id,
        )
            .cmp(&(
                &b.created_at,
                b.answered_time.as_deref().unwrap_or(""),
                &b.matter_id,
                &b.gate_id,
            ))
    });
    conv.needs_you_banner = all
        .iter()
        .find(|g| {
            matches!(
                g.status,
                DecisionGateStatus::Open
                    | DecisionGateStatus::Pending
                    | DecisionGateStatus::UnknownPending
                    | DecisionGateStatus::Staged
            )
        })
        .map(|g| NeedsYouBanner {
            matter_id: g.matter_id.clone(),
            action_id: g.row_id(),
            summary: format!("· #{} {}", g.number, g.prompt),
            focus_decision: true,
        });
    conv.decisions = all;
}

pub(crate) fn accept(s: &mut RuntimeSnapshot, mut d: MatterDetailSnapshot) {
    let ws = d.workspace_id.clone();
    let Some(bot) = s.bots.iter().find(|b| b.workspace_id == ws) else {
        return;
    };
    let id = identity(&ws, bot, &d, &d.decision_source);
    if d.is_terminal() || d.cancel_settling {
        d.open_gate = None;
    }
    if let Some(g) = &mut d.open_gate {
        g.binding.clone_from(&id);
        g.number = d.number;
    }
    if let Some(g) = &mut d.last_answered_gate {
        g.number = d.number;
    }
    if let Some(old) = s
        .matter_details
        .get(&d.matter_id)
        .filter(|x| x.workspace_id == ws)
    {
        if old.revision > d.revision || (d.decision_only && !old.decision_only) {
            return;
        }
        if d.open_gate.is_none()
            && d.last_answered_gate.is_none()
            && old
                .last_answered_gate
                .as_ref()
                .is_some_and(|g| !g.binding.is_empty())
        {
            d.last_answered_gate.clone_from(&old.last_answered_gate);
        }
        if old.open_gate.as_ref().is_some_and(|g| g.binding == id)
            && d.open_gate.is_some()
            && old.decision_source == d.decision_source
        {
            d.submission = match &old.submission {
                Phase::UnknownPending(_) => Phase::Open,
                phase => phase.clone(),
            };
            d.decision_answers.clone_from(&old.decision_answers);
            d.open_gate.clone_from(&old.open_gate);
        }
    }
    if let Some(receipt) = s.conversations.get(&ws).and_then(|c| c.settled.get(&id)) {
        d.open_gate = None;
        d.last_answered_gate = Some(receipt.clone());
    }
    s.matter_details.insert(d.matter_id.clone(), d);
    publish(s, &ws);
}

fn gate_signature(p: &crate::rpc::ProjectionSnapshot) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for action in &p.actions {
        if action.kind == "decision_gate" {
            action.action_id.hash(&mut hasher);
            action.version.hash(&mut hasher);
            if let peer_contract::projection::ActionSubject::Gate { gate_id } = &action.subject {
                gate_id.hash(&mut hasher);
            }
        }
    }
    for item in &p.items {
        let needs_user = item
            .presentation
            .as_ref()
            .is_some_and(|pr| pr.phase == crate::rpc::MatterPresentationPhase::NeedsUser);
        if needs_user {
            item.matter_id.hash(&mut hasher);
            item.action_ids.hash(&mut hasher);
            if let Some(ref pr) = item.presentation {
                pr.badge_label.zh.hash(&mut hasher);
                pr.detail_line
                    .as_ref()
                    .map(|d| d.zh.as_str())
                    .hash(&mut hasher);
            }
            item.display
                .as_ref()
                .map(|d| d.zh.as_str())
                .hash(&mut hasher);
        }
    }
    hasher.finish()
}

// Single-flight on the bridge worker. Never load artifacts, checkouts or close previews here.
pub(in crate::state) async fn reconcile(
    rpc: &PeerRpcClient,
    b: &RuntimeBridge,
    ws: &str,
    changed: Option<&str>,
) {
    let snap = b.snapshot();
    let Some(p) = snap.projections.get(ws) else {
        return;
    };
    // Omit cosmetic `snapshot_seq` so background task progress never triggers
    // full-workspace `project.matter.list` scans.
    let stamp = (snap.generation, p.generation, gate_signature(p));
    if changed.is_none()
        && !snap
            .matter_details
            .values()
            .any(|d| d.workspace_id == ws && d.open_gate.is_some())
        && snap
            .conversations
            .get(ws)
            .is_some_and(|c| c.decision_stamp == Some(stamp))
    {
        return;
    }
    let mut ids = std::collections::BTreeSet::new();
    if let Some(mid) = changed {
        ids.insert(mid.to_owned());
    }
    if changed.is_none() {
        for item in &p.items {
            if p.actions
                .iter()
                .any(|a| a.kind == "decision_gate" && item.action_ids.contains(&a.action_id))
            {
                ids.insert(item.matter_id.clone());
            }
        }
        for d in snap
            .matter_details
            .values()
            .filter(|d| d.workspace_id == ws && d.open_gate.is_some())
        {
            ids.insert(d.matter_id.clone());
        }
    }
    let mut complete = true;
    if changed.is_none() {
        let mut args = peer_contract::params::ProjectMatterListParams {
            workspace_id: Some(ws.to_owned()),
            version: Some(1),
            page: Some(peer_contract::params::MatterListPageParams {
                limit: Some(100),
                delivered_limit: Some(1),
                needs_you_cursor: None,
            }),
        };
        let mut seen = std::collections::BTreeSet::new();
        loop {
            let Ok(page) = rpc
                .call::<peer_contract::registry::ProjectMatterList>(&args)
                .await
            else {
                complete = false;
                break;
            };
            let Some(rows) = page.needs_you else {
                complete = false;
                break;
            };
            for row in rows {
                if row.pending_decision == Some(true)
                    || row.decision_question.is_some()
                    || row.open_gate.is_some()
                {
                    ids.insert(row.matter_id);
                }
            }
            let Some(next) = page.needs_you_cursor else {
                break;
            };
            if !seen.insert(next.clone()) {
                complete = false;
                break;
            }
            if let Some(p) = args.page.as_mut() {
                p.needs_you_cursor = Some(next);
            }
        }
    }
    let mut details = Vec::new();
    for mid in ids {
        let full = snap
            .matter_details
            .get(&mid)
            .filter(|d| !d.decision_only && d.workspace_id == ws);
        let request = MatterGetRequest {
            workspace_id: ws.into(),
            matter_id: mid.clone(),
            after_seq: None,
            activity_limit: if full.is_some() { 50 } else { 1 },
            run_limit: if full.is_some() { 100 } else { 1 },
        };
        let read = if full.is_some() {
            rpc.matter_get(&request).await
        } else {
            rpc.decision_detail(&request).await
        };
        match read {
            Ok(Some(mut d)) if d.matter_id == mid => {
                if d.open_gate.is_some()
                    || d.last_answered_gate.is_some()
                    || snap.matter_details.contains_key(&mid)
                {
                    d.decision_only = full.is_none();
                    if let Some(old) = full {
                        if d.spec_artifact == old.spec_artifact {
                            d.spec_markdown.clone_from(&old.spec_markdown);
                        }
                        if d.report_artifact == old.report_artifact {
                            d.report_markdown.clone_from(&old.report_markdown);
                        }
                        if d.revision == old.revision {
                            d.close_preview_verified = old.close_preview_verified;
                            d.closing_blockers.clone_from(&old.closing_blockers);
                        }
                        d.finalization_retryable =
                            super::finalization(&snap, ws, &mid, "check").is_some();
                    }
                    details.push(d);
                }
            }
            _ => complete = false,
        }
    }
    b.update_snapshot(|s| {
        if s.generation != snap.generation || s.projections.get(ws) != Some(p) {
            return;
        }
        for d in details {
            accept(s, d)
        }
        if complete
            && changed.is_none()
            && let Some(t) = s.conversations.get_mut(ws)
        {
            t.decision_stamp = Some(stamp);
        }
    })
}

// Owned by the serial bridge loop. Repeated notifications raise the watermark
// without scheduling another read or applying an old Bot's response.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Target(String, String, String, String);
impl Target {
    fn current(s: &RuntimeSnapshot, ws: &str, mid: &str) -> Option<Self> {
        let bot = s.bots.iter().find(|bot| bot.workspace_id == ws)?;
        Some(Self(
            ws.into(),
            bot.effective_bot_id().into(),
            bot.effective_conversation_id(),
            mid.into(),
        ))
    }
}
#[derive(Default)]
pub(in crate::state) struct Dirty(std::collections::BTreeMap<Target, (u64, u8)>);
impl Dirty {
    #[cfg(test)]
    pub(in crate::state) fn mark(&mut self, s: &RuntimeSnapshot, ws: &str, mid: &str, rev: u64) {
        if let Some(key) = Target::current(s, ws, mid) {
            self.0
                .entry(key)
                .and_modify(|entry| *entry = (entry.0.max(rev), 0))
                .or_insert((rev, 0));
        }
    }
    pub(in crate::state) fn pending(&self) -> bool {
        !self.0.is_empty()
    }
    pub(in crate::state) async fn drain_one(&mut self, rpc: &PeerRpcClient, b: &RuntimeBridge) {
        let Some((key, (rev, attempt))) = self.0.pop_first() else {
            return;
        };
        let Target(ws, _, _, mid) = &key;
        if Target::current(&b.snapshot(), ws, mid).as_ref() != Some(&key) {
            return;
        }
        reconcile(rpc, b, ws, Some(mid)).await;
        let latest = b.snapshot();
        if Target::current(&latest, ws, mid).as_ref() != Some(&key) {
            return;
        }
        if rev > 0
            && latest
                .matter_details
                .get(mid)
                .is_none_or(|d| d.workspace_id != *ws || d.revision < rev)
            && attempt < 3
        {
            self.0.insert(key, (rev, attempt + 1));
            return;
        }
        hydrate_single_projection(rpc, b, ws).await;
    }
}
