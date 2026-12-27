//! A request is owned by one resident window, never by the selected pane.
//! The bridge lock serializes admission and publication only. The publication
//! revision is a unique local ticket, not a replacement for any Core version.
use super::*;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Read {
    #[default]
    Idle,
    Pending(u64),
    Confirmed,
    Failed,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Window {
    pub head: Read,
    pub older: Read,
    // A refresh can be pending or failed without revoking a confirmed empty page.
    pub confirmed: bool,
}
impl Window {
    pub fn ready() -> Self {
        Self {
            head: Read::Confirmed,
            confirmed: true,
            ..Self::default()
        }
    }
    pub fn needs_head(&self) -> bool {
        matches!(self.head, Read::Idle)
    }
    pub fn failed(&self) -> bool {
        self.head == Read::Failed || self.older == Read::Failed
    }
    fn slot(&mut self, older: bool) -> &mut Read {
        if older {
            &mut self.older
        } else {
            &mut self.head
        }
    }
    pub(super) fn begin(
        &mut self,
        ticket: u64,
        cursor: Option<&str>,
        current: Option<&str>,
    ) -> bool {
        if cursor.is_some() && (!self.confirmed || cursor != current) {
            return false;
        }
        let slot = self.slot(cursor.is_some());
        if matches!(slot, Read::Pending(_)) {
            return false;
        }
        *slot = Read::Pending(ticket);
        true
    }
    pub(super) fn finish(
        &mut self,
        ticket: u64,
        cursor: Option<&str>,
        current: Option<&str>,
        ok: bool,
    ) -> bool {
        let slot = self.slot(cursor.is_some());
        if *slot != Read::Pending(ticket) {
            return false;
        }
        if cursor.is_some() && cursor != current {
            *slot = Read::Idle;
            return false;
        }
        *slot = if ok { Read::Confirmed } else { Read::Failed };
        if ok && cursor.is_none() {
            self.confirmed = true
        }
        ok
    }
    fn invalidate(&mut self, connected: bool) {
        self.head = if connected { Read::Idle } else { Read::Failed };
        self.older = Read::Idle;
    }
}

// The profile can carry the registration before the roster has its bot id.
pub(crate) fn registration(bot: &BotListItem) -> &str {
    bot.profile
        .registration_id
        .as_deref()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| bot.effective_bot_id())
}

pub(super) fn changed(old: &RuntimeSnapshot, s: &mut RuntimeSnapshot) {
    if (old.ready || old.connected)
        && (old.generation != s.generation || old.connected != s.connected)
    {
        // An attachment can be replaced even if the transport reports the
        // same generation. Never revive pre-disconnect reads or editor tokens.
        s.edits.source.attachment += 1;
        s.edits.source.connection = 0;
        s.edits.preferences += 1;
        s.edits.directory += 1;
        s.edits.probe += 1;
        s.edits.conditions.clear();
        s.edits.catalog = None;
        s.providers.clear();
        crate::state_wave4::edits::clear_peer(&mut s.runtime_catalog);
        s.edits.providers = Default::default();
        s.edits.routing_revision.clear();
        s.edits.revisions.clear();
        s.model_feedback.clear();
        s.probing_instance = None;
        s.settings_saved = None;
        s.projection_reads.clear();
        for c in s.conversations.values_mut() {
            c.read.invalidate(s.connected)
        }
        for g in s.group_threads.values_mut() {
            g.read.invalidate(s.connected)
        }
    }
    if old.bots != s.bots {
        for prior in &old.bots {
            let ws = &prior.workspace_id;
            let Some(next) = s.bots.iter().find(|b| b.workspace_id == *ws) else {
                s.conversations.remove(ws);
                s.projections.remove(ws);
                s.projection_reads.remove(ws);
                continue;
            };
            let cid = old.main_runtime_conversation_id(ws);
            let new = s.main_runtime_conversation_id(ws);
            if prior.effective_bot_id() != next.effective_bot_id()
                || registration(prior) != registration(next)
                || cid.is_some() && new.is_some() && cid != new
            {
                s.conversations.remove(ws);
                s.projections.remove(ws);
                s.projection_reads.remove(ws);
            }
        }
    }
    send_check::invalidate(old, s);
    if old.groups != s.groups {
        for old in &old.groups {
            if !s
                .groups
                .iter()
                .any(|g| g.meta.id == old.meta.id && !g.meta.archived)
            {
                s.group_threads.remove(&old.meta.id);
            }
        }
    }
}

pub(super) async fn hydrate_conversation_window(
    rpc: &PeerRpcClient,
    b: &RuntimeBridge,
    ws: &str,
    before: Option<String>,
) {
    let cursor = before.as_deref();
    let mut start = None;
    b.update_snapshot(|s| {
        if !s.connected || !s.bots.iter().any(|bot| bot.workspace_id == ws) {
            return;
        }
        let id = s.revision + 1;
        let c = s.conversations.entry(ws.into()).or_default();
        if c.read.begin(id, cursor, c.next_before.as_deref()) {
            start = Some((id, c.messages.clone()));
        }
    });
    let Some((ticket, rows)) = start else { return };
    trace("request");
    let page = rpc
        .read_conversation(&conversation_request(ws, before.clone()))
        .await
        .ok()
        .filter(|p| p.ok);
    trace("response");
    let mut applied = false;
    let mut stale = false;
    b.update_snapshot(|s| {
        let expected = s.main_runtime_conversation_id(ws);
        let Some(c) = s.conversations.get_mut(ws) else {
            return;
        };
        let page = page.filter(|p| {
            expected
                .as_ref()
                .is_none_or(|id| p.logical_conversation_id.as_ref() == Some(id))
        });
        // A pushed row or a newer page must survive a late head. Issue one
        // replacement read via the existing worker, never replay a user input.
        if cursor.is_none()
            && c.read.head == Read::Pending(ticket)
            && c.messages != rows
            && page.is_some()
        {
            c.read.head = Read::Idle;
            stale = true;
            return;
        }
        if !c
            .read
            .finish(ticket, cursor, c.next_before.as_deref(), page.is_some())
        {
            return;
        }
        if let Some(page) = page {
            b.apply_persisted_dismissals_for(ws, c);
            merge_conversation_page(c, page, cursor.is_some());
            applied = true;
        }
    });
    if stale {
        b.send_worker_command(AppCommand::RequestConversation {
            workspace_id: ws.into(),
            before: None,
        });
    } else if applied && cursor.is_none() {
        trace("merged");
        approvals::refresh(rpc, b, ws).await;
    }
}

pub(crate) fn tracing_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var_os("PEER_NSH_CAPTURE_DIR").is_some()
            && std::env::var_os("PEER_NSH_READ_TRACE").is_some()
    })
}
pub(crate) fn trace(stage: &str) {
    if tracing_enabled() {
        eprintln!("first-read {stage}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keyed_head_paging_and_late_completions() {
        let mut a = Window::default();
        let mut b = Window::default();
        assert!(a.begin(1, None, None));
        assert!(b.begin(2, None, None));
        assert!(!a.begin(3, None, None));
        assert!(!a.begin(4, Some("old"), Some("old")));
        assert!(b.finish(2, None, None, true));
        assert!(!a.confirmed);
        a.invalidate(false);
        assert!(a.failed());
        a.invalidate(true);
        assert!(a.begin(5, None, None));
        assert!(!a.finish(1, None, None, true));
        assert_eq!(a.head, Read::Pending(5));
        assert!(a.finish(5, None, None, true));
        assert!(!a.begin(6, Some("stale"), Some("cursor")));
        assert!(a.begin(7, Some("cursor"), Some("cursor")));
        assert!(a.begin(8, None, None));
        assert!(a.finish(8, None, None, true));
        assert!(!a.finish(7, Some("cursor"), Some("new"), true));
        assert!(a.begin(9, None, None));
        assert!(!a.finish(9, None, None, false));
        assert!(a.confirmed && a.failed() && b.confirmed);
        a.invalidate(true);
        assert!(a.confirmed && a.needs_head());
    }

    #[test]
    fn promotion_preserves_pending_but_registration_and_logical_switch_revoke_it() {
        let b = RuntimeBridge::new_isolated();
        b.update_snapshot(|s| {
            s.bots.push(BotListItem {
                workspace_id: "w".into(),
                bot_id: "r".into(),
                ..Default::default()
            });
            s.connected = true;
            s.ready = true;
            assert!(
                s.conversations
                    .entry("w".into())
                    .or_default()
                    .read
                    .begin(1, None, None)
            );
        });
        b.update_snapshot(|s| s.bots[0].logical_conversation_id = "first".into());
        assert_eq!(b.snapshot().conversations["w"].read.head, Read::Pending(1));
        b.update_snapshot(|s| s.bots[0].logical_conversation_id = "second".into());
        assert!(!b.snapshot().conversations.contains_key("w"));
        b.update_snapshot(|s| {
            s.conversations.entry("w".into()).or_default().read = Window::ready();
            s.projection_reads.insert("w".into(), Read::Pending(4));
        });
        b.update_snapshot(|s| s.bots[0].bot_id = "replaced".into());
        assert!(!b.snapshot().conversations.contains_key("w"));
        assert!(!b.snapshot().projection_reads.contains_key("w"));
    }
}
