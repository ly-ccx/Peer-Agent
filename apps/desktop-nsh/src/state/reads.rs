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

/// Provable internal read-failure classification (R3). Unrecognized errors stay
/// `Unknown`; carries zero user content, paths, or private identifiers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadFailureReason {
    Timeout,
    Disconnected,
    Cancelled,
    RpcRejected,
    IdentityMismatch,
    OutOfOrder,
    Unknown,
}
impl ReadFailureReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Timeout => "timeout",
            Self::Disconnected => "disconnected",
            Self::Cancelled => "cancelled",
            Self::RpcRejected => "rpc_rejected",
            Self::IdentityMismatch => "identity_mismatch",
            Self::OutOfOrder => "out_of_order",
            Self::Unknown => "unknown",
        }
    }
}

pub(crate) fn classify_rpc_error(err: &peer_core_rpc::LocalCoreError) -> ReadFailureReason {
    match err {
        peer_core_rpc::LocalCoreError::Timeout { .. } => ReadFailureReason::Timeout,
        peer_core_rpc::LocalCoreError::Disconnected { .. }
        | peer_core_rpc::LocalCoreError::Shutdown => ReadFailureReason::Disconnected,
        peer_core_rpc::LocalCoreError::Cancelled => ReadFailureReason::Cancelled,
        peer_core_rpc::LocalCoreError::Rpc(_) => ReadFailureReason::RpcRejected,
        _ => ReadFailureReason::Unknown,
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Window {
    pub head: Read,
    pub older: Read,
    pub(crate) approvals: Option<u64>,
    // A refresh can be pending or failed without revoking a confirmed empty page.
    pub confirmed: bool,
    pub last_failure: Option<ReadFailureReason>,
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
    #[cfg(test)]
    pub(super) fn finish(
        &mut self,
        ticket: u64,
        cursor: Option<&str>,
        current: Option<&str>,
        ok: bool,
    ) -> bool {
        self.finish_with_reason(
            ticket,
            cursor,
            current,
            ok,
            (!ok).then_some(ReadFailureReason::Unknown),
        )
    }
    pub(super) fn finish_with_reason(
        &mut self,
        ticket: u64,
        cursor: Option<&str>,
        current: Option<&str>,
        ok: bool,
        reason: Option<ReadFailureReason>,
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
        if ok {
            if !self.failed() {
                self.last_failure = None;
            }
        } else {
            self.last_failure = Some(reason.unwrap_or(ReadFailureReason::Unknown));
        }
        ok
    }
    fn invalidate(&mut self, connected: bool) {
        self.head = if connected { Read::Idle } else { Read::Failed };
        self.older = Read::Idle;
        self.last_failure = if connected {
            None
        } else {
            Some(ReadFailureReason::Disconnected)
        };
        self.approvals = None;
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

/// Monotonic per-target request fence for `matter_details` / `matter_detail_errors` (R1).
/// Tracks the latest admitted request, latest user-initiated request (`UserOpen` /
/// `workspace_link`), and latest settled outcome so stale same-generation or
/// cross-generation completions never overwrite newer data or clear newer errors.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MatterReadFence {
    pub latest_seq: u64,
    pub user_seq: u64,
    pub settled_seq: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MatterReadTicket {
    pub workspace_id: String,
    pub trimmed_ref: String,
    pub key: String,
    pub generation: u64,
    pub connection_epoch: u64,
    pub workspace_epoch: u64,
    pub bot_id: String,
    pub registration: String,
    pub seq: u64,
}

/// Workspace-scoped key for `RuntimeSnapshot::matter_detail_errors` and
/// `RuntimeSnapshot::matter_detail_reads` so `#number` aliases never collide across workspaces.
pub(crate) fn matter_detail_key(workspace_id: &str, matter_ref: &str) -> String {
    format!("{workspace_id}\0{matter_ref}")
}

pub(crate) fn is_matter_detail_key_for_workspace(key: &str, workspace_id: &str) -> bool {
    key.strip_prefix(workspace_id)
        .is_some_and(|rest| rest.starts_with('\0'))
}

fn parse_positive_matter_number(matter_ref: &str) -> Option<u64> {
    let trimmed = matter_ref.trim();
    let digits = trimmed.strip_prefix('#').unwrap_or(trimmed);
    (!digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
        .then(|| digits.parse::<u64>().ok())
        .flatten()
        .filter(|&n| n > 0)
}

pub(crate) fn matter_detail_for_ref(
    s: &RuntimeSnapshot,
    workspace_id: &str,
    matter_ref: &str,
) -> Option<MatterDetailSnapshot> {
    let trimmed = matter_ref.trim();
    if trimmed.is_empty() || !s.bots.iter().any(|b| b.workspace_id == workspace_id) {
        return None;
    }
    if let Some(detail) = s
        .matter_details
        .get(trimmed)
        .filter(|d| d.workspace_id == workspace_id)
    {
        return Some(detail.clone());
    }
    let number = parse_positive_matter_number(trimmed)?;
    if let Some(proj) = s.projections.get(workspace_id)
        && let Some(item) = proj.items.iter().find(|m| m.number == Some(number))
        && let Some(detail) = s
            .matter_details
            .get(&item.matter_id)
            .filter(|d| d.workspace_id == workspace_id)
    {
        return Some(detail.clone());
    }
    s.matter_details
        .values()
        .find(|d| d.workspace_id == workspace_id && u64::from(d.number) == number)
        .cloned()
}

/// Strictly workspace-scoped error lookup across verified aliases (`#n`, `n`, and
/// canonical UUID backed by the active workspace's `matter_details`/`projections`).
/// Never treats unowned bare keys as authoritative (F3 / D3).
pub(crate) fn matter_detail_error_for_ref(
    s: &RuntimeSnapshot,
    workspace_id: &str,
    matter_ref: &str,
) -> Option<String> {
    let trimmed = matter_ref.trim();
    if trimmed.is_empty() || !s.bots.iter().any(|b| b.workspace_id == workspace_id) {
        return None;
    }
    for key in matter_alias_keys_from_cache(s, workspace_id, trimmed) {
        if let Some(msg) = s.matter_detail_errors.get(&key) {
            return Some(msg.clone());
        }
    }
    None
}

fn matter_alias_keys_from_cache(
    s: &RuntimeSnapshot,
    workspace_id: &str,
    trimmed_ref: &str,
) -> Vec<String> {
    let mut keys = vec![matter_detail_key(workspace_id, trimmed_ref)];
    let mut push_unique = |k: String| {
        if !keys.contains(&k) {
            keys.push(k);
        }
    };
    let ref_number = parse_positive_matter_number(trimmed_ref);
    if let Some(n) = ref_number {
        push_unique(matter_detail_key(workspace_id, &format!("#{n}")));
        push_unique(matter_detail_key(workspace_id, &n.to_string()));
    }
    if let Some(detail) = s.matter_details.values().find(|d| {
        d.workspace_id == workspace_id
            && (d.matter_id == trimmed_ref || ref_number.is_some_and(|n| u64::from(d.number) == n))
    }) {
        push_unique(matter_detail_key(workspace_id, &detail.matter_id));
        if detail.number > 0 {
            push_unique(matter_detail_key(
                workspace_id,
                &format!("#{}", detail.number),
            ));
            push_unique(matter_detail_key(workspace_id, &detail.number.to_string()));
        }
    }
    if let Some(proj) = s.projections.get(workspace_id)
        && let Some(item) = proj
            .items
            .iter()
            .find(|m| m.matter_id == trimmed_ref || ref_number.is_some_and(|n| m.number == Some(n)))
    {
        push_unique(matter_detail_key(workspace_id, &item.matter_id));
        if let Some(n) = item.number.filter(|&n| n > 0) {
            push_unique(matter_detail_key(workspace_id, &format!("#{n}")));
            push_unique(matter_detail_key(workspace_id, &n.to_string()));
        }
    }
    keys
}

fn matter_alias_keys_for_detail(
    workspace_id: &str,
    trimmed_ref: &str,
    detail: &MatterDetailSnapshot,
) -> Vec<String> {
    let mut keys = vec![matter_detail_key(workspace_id, trimmed_ref)];
    let mut push_unique = |k: String| {
        if !keys.contains(&k) {
            keys.push(k);
        }
    };
    push_unique(matter_detail_key(workspace_id, &detail.matter_id));
    if detail.number > 0 {
        push_unique(matter_detail_key(
            workspace_id,
            &format!("#{}", detail.number),
        ));
        push_unique(matter_detail_key(workspace_id, &detail.number.to_string()));
    }
    keys
}

pub(crate) fn matter_detail_matches_ref(
    workspace_id: &str,
    trimmed_ref: &str,
    detail: &MatterDetailSnapshot,
) -> bool {
    detail.workspace_id == workspace_id
        && (detail.matter_id == trimmed_ref
            || (detail.number > 0
                && (format!("#{}", detail.number) == trimmed_ref
                    || detail.number.to_string() == trimmed_ref)))
}

fn matter_ticket_matches_identity(s: &RuntimeSnapshot, ticket: &MatterReadTicket) -> bool {
    if !s.connected
        || s.generation != ticket.generation
        || s.read_connection_epoch != ticket.connection_epoch
        || s.workspace_read_epoch(&ticket.workspace_id) != ticket.workspace_epoch
    {
        return false;
    }
    s.bots.iter().any(|bot| {
        bot.workspace_id == ticket.workspace_id
            && bot.effective_bot_id() == ticket.bot_id
            && registration(bot) == ticket.registration
    })
}

pub(crate) fn begin_matter_detail_read(
    s: &mut RuntimeSnapshot,
    workspace_id: &str,
    matter_ref: &str,
    user_initiated: bool,
) -> Option<MatterReadTicket> {
    let trimmed_ref = matter_ref.trim();
    if trimmed_ref.is_empty() || !s.connected {
        return None;
    }
    let bot = s.bots.iter().find(|b| b.workspace_id == workspace_id)?;
    let bot_id = bot.effective_bot_id().to_owned();
    let reg = registration(bot).to_owned();
    let seq = s.revision.saturating_add(1);
    let connection_epoch = s.read_connection_epoch;
    let workspace_epoch = s.workspace_read_epoch(workspace_id);
    let key = matter_detail_key(workspace_id, trimmed_ref);
    let keys = matter_alias_keys_from_cache(s, workspace_id, trimmed_ref);
    for k in keys {
        let slot = s.matter_detail_reads.entry(k).or_default();
        slot.latest_seq = slot.latest_seq.max(seq);
        if user_initiated {
            slot.user_seq = slot.user_seq.max(seq);
        }
    }
    Some(MatterReadTicket {
        workspace_id: workspace_id.to_owned(),
        trimmed_ref: trimmed_ref.to_owned(),
        key,
        generation: s.generation,
        connection_epoch,
        workspace_epoch,
        bot_id,
        registration: reg,
        seq,
    })
}

pub(crate) fn accept_matter_detail(
    s: &mut RuntimeSnapshot,
    ticket: &MatterReadTicket,
    mut detail: MatterDetailSnapshot,
) -> bool {
    if !matter_ticket_matches_identity(s, ticket)
        || !matter_detail_matches_ref(&ticket.workspace_id, &ticket.trimmed_ref, &detail)
        || !s.matter_detail_reads.contains_key(&ticket.key)
    {
        return false;
    }
    let alias_keys =
        matter_alias_keys_for_detail(&ticket.workspace_id, &ticket.trimmed_ref, &detail);
    for k in &alias_keys {
        if let Some(slot) = s.matter_detail_reads.get(k)
            && (ticket.seq < slot.user_seq || ticket.seq < slot.settled_seq)
        {
            return false;
        }
    }
    let canonical_id = detail.matter_id.clone();
    detail.finalization_retryable =
        decisions::finalization(s, &ticket.workspace_id, &canonical_id, "check").is_some();
    if !decisions::index::accept(s, detail) {
        return false;
    }
    for k in &alias_keys {
        let slot = s.matter_detail_reads.entry(k.clone()).or_default();
        slot.latest_seq = slot.latest_seq.max(ticket.seq);
        slot.settled_seq = slot.settled_seq.max(ticket.seq);
        s.matter_detail_errors.remove(k);
    }
    true
}

pub(crate) fn fail_matter_detail(
    s: &mut RuntimeSnapshot,
    ticket: &MatterReadTicket,
    msg: String,
) -> bool {
    if !matter_ticket_matches_identity(s, ticket)
        || !s.matter_detail_reads.contains_key(&ticket.key)
    {
        return false;
    }
    let alias_keys = matter_alias_keys_from_cache(s, &ticket.workspace_id, &ticket.trimmed_ref);
    for k in &alias_keys {
        if let Some(slot) = s.matter_detail_reads.get(k)
            && (ticket.seq < slot.user_seq || ticket.seq < slot.settled_seq)
        {
            return false;
        }
    }
    for k in &alias_keys {
        let slot = s.matter_detail_reads.entry(k.clone()).or_default();
        slot.latest_seq = slot.latest_seq.max(ticket.seq);
        slot.settled_seq = slot.settled_seq.max(ticket.seq);
        if k != &ticket.key {
            s.matter_detail_errors.remove(k);
        }
    }
    s.matter_detail_errors.insert(ticket.key.clone(), msg);
    true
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
        s.edits.preference_capability = crate::state_wave4::edits::PreferenceCapability::Unknown;
        s.edits.last_read_error = None;
        s.edits.last_writer.clear();
        s.edits.queued_writer.clear();
        s.model_feedback.clear();
        s.probing_instance = None;
        s.settings_saved = None;
        s.read_connection_epoch = s.read_connection_epoch.saturating_add(1);
        s.matter_detail_errors.clear();
        s.matter_detail_reads.clear();
        s.edits.saved_domain = None;
        s.projection_reads.clear();
        for c in s.conversations.values_mut() {
            c.read.invalidate(s.connected);
            approvals::detach(c);
        }
        for g in s.group_threads.values_mut() {
            g.read.invalidate(s.connected)
        }
    }
    if old.bots != s.bots {
        for prior in &old.bots {
            let ws = &prior.workspace_id;
            let evict_workspace = match s.bots.iter().find(|b| b.workspace_id == *ws) {
                None => true,
                Some(next) => {
                    let cid = old.main_runtime_conversation_id(ws);
                    let new = s.main_runtime_conversation_id(ws);
                    prior.effective_bot_id() != next.effective_bot_id()
                        || registration(prior) != registration(next)
                        || (cid.is_some() && new.is_some() && cid != new)
                }
            };
            if evict_workspace {
                let epoch = s.workspace_read_epochs.entry(ws.clone()).or_default();
                *epoch = epoch.saturating_add(1);
                s.conversations.remove(ws);
                s.projections.remove(ws);
                s.projection_reads.remove(ws);
                if s.matter_details.values().any(|d| d.workspace_id == *ws) {
                    s.matter_details.retain(|_, d| d.workspace_id != *ws);
                }
                s.matter_detail_errors
                    .retain(|k, _| !is_matter_detail_key_for_workspace(k, ws));
                s.matter_detail_reads
                    .retain(|k, _| !is_matter_detail_key_for_workspace(k, ws));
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
    let outcome = match rpc
        .read_conversation(&conversation_request(ws, before.clone()))
        .await
    {
        Ok(p) if p.ok => Ok(p),
        Ok(_) => Err(ReadFailureReason::RpcRejected),
        Err(err) => Err(classify_rpc_error(&err)),
    };
    trace("response");
    let mut applied = false;
    let mut stale = false;
    let mut recorded_failure = None;
    b.update_snapshot(|s| {
        let expected = s.main_runtime_conversation_id(ws);
        let Some(c) = s.conversations.get_mut(ws) else {
            return;
        };
        let validated = match outcome {
            Ok(p) => {
                if expected
                    .as_ref()
                    .is_none_or(|id| p.logical_conversation_id.as_ref() == Some(id))
                {
                    Ok(p)
                } else {
                    Err(ReadFailureReason::IdentityMismatch)
                }
            }
            Err(reason) => Err(reason),
        };
        // A pushed row or a newer page must survive a late head. Issue one
        // replacement read via the existing worker, never replay a user input.
        if cursor.is_none()
            && c.read.head == Read::Pending(ticket)
            && c.messages != rows
            && validated.is_ok()
        {
            c.read.head = Read::Idle;
            stale = true;
            return;
        }
        let ok = validated.is_ok();
        let fail_reason = validated.as_ref().err().copied();
        let was_pending = if cursor.is_some() {
            c.read.older == Read::Pending(ticket)
        } else {
            c.read.head == Read::Pending(ticket)
        };
        if !c
            .read
            .finish_with_reason(ticket, cursor, c.next_before.as_deref(), ok, fail_reason)
        {
            let slot_failed = if cursor.is_some() {
                c.read.older == Read::Failed
            } else {
                c.read.head == Read::Failed
            };
            if !ok && was_pending && slot_failed {
                recorded_failure = fail_reason;
            }
            return;
        }
        if let Ok(page) = validated {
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
    } else if let Some(reason) = recorded_failure {
        trace_failure(reason);
    }
}

fn parse_read_trace_env(val: Option<&std::ffi::OsStr>) -> bool {
    let Some(raw) = val else {
        return false;
    };
    let Some(s) = raw.to_str().map(str::trim) else {
        return false;
    };
    !s.is_empty()
        && !s.eq_ignore_ascii_case("0")
        && !s.eq_ignore_ascii_case("false")
        && !s.eq_ignore_ascii_case("off")
}

/// Opt-in read-only first-read diagnostics independent of `PEER_NSH_CAPTURE_DIR` (R4).
/// Default OFF; never alters materials, motion, compositing, or offscreen capture.
pub(crate) fn tracing_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED
        .get_or_init(|| parse_read_trace_env(std::env::var_os("PEER_NSH_READ_TRACE").as_deref()))
}

fn format_trace_line(stage: &str) -> Option<String> {
    let allowed = matches!(
        stage,
        "request"
            | "response"
            | "merged"
            | "row-layout"
            | "editor-change"
            | "shell-waiting"
            | "shell-failed"
            | "shell-empty"
            | "shell-content"
            | "shell-refresh-failed"
    );
    allowed.then(|| format!("first-read {stage}"))
}

pub(crate) fn trace(stage: &str) {
    if tracing_enabled()
        && let Some(line) = format_trace_line(stage)
    {
        eprintln!("{line}");
    }
}

fn format_failure_trace_line(reason: ReadFailureReason) -> String {
    format!("first-read failed reason={}", reason.as_str())
}

pub(crate) fn trace_failure(reason: ReadFailureReason) {
    if tracing_enabled() {
        eprintln!("{}", format_failure_trace_line(reason));
    }
}

#[cfg(test)]
mod tests;
