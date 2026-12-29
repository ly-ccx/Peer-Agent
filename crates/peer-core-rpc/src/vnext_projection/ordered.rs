//! Per-connection, authorized projection journals. Nothing here is an execution log.
//! A lost journal forces a fresh snapshot, never a replay of a user operation.
use super::{live, projection::MatterWindow};
use crate::{protocol::RpcError, server::ServerContext, transport::FrameWriter};
use peer_contract::{
    NotificationSpec, ProjectionDeltaNotification as Delta,
    projection::{ReadProjectionV1Request as Query, ReadProjectionV1Response as Page},
    registry::*,
    wire::{ConversationPage, Interaction},
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex, Weak},
};

const WINDOW: usize = 32;
const MAX_SUBSCRIPTIONS: usize = 32;
#[derive(Default)]
struct PublishCoalescer {
    in_flight: bool,
    dirty: bool,
}

#[derive(Default)]
pub(crate) struct Journals {
    streams: Mutex<HashMap<String, Stream>>,
    publish: Mutex<HashMap<String, PublishCoalescer>>,
}
struct Stream {
    query: Query,
    history: VecDeque<Page>,
    source_seq: u64,
    subscribed: bool,
    tail: Vec<Interaction>,
    frames: VecDeque<Delta>,
}
fn unavailable() -> RpcError {
    RpcError::internal_error("Projection journal unavailable")
}
fn tail(
    ctx: &ServerContext,
    q: &Query,
    limit: usize,
) -> Result<(Vec<Interaction>, bool), RpcError> {
    let raw = crate::project_bot_read::handle_bot_read_conversation(
        ctx,
        json!({"workspaceId":q.workspace_id,"view":"interactions","limit":limit}),
    )?;
    let page: ConversationPage = serde_json::from_value(raw).map_err(|_| unavailable())?;
    if !page.ok
        || page
            .logical_conversation_id
            .as_ref()
            .or(page.conversation_id.as_ref())
            .is_some_and(|l| l != &q.logical_conversation_id)
    {
        return Err(unavailable());
    }
    Ok((
        page.messages.or(page.items).unwrap_or_default(),
        page.next_cursor.is_some()
            || page.next_before.is_some()
            || page.has_more == Some(true)
            || page.has_older == Some(true),
    ))
}
fn diff(old: &Page, new: &Page) -> Page {
    let mut result = new.clone();
    macro_rules! changes {
        ($field:ident,$key:ident,$prefix:literal) => {{
            let mut before: HashMap<_, _> = old.$field.iter().map(|e| (&e.$key, e)).collect();
            result.$field.retain(|v| before.remove(&v.$key) != Some(v));
            result
                .tombstones
                .extend(before.keys().map(|k| format!("{}:{k}", $prefix)));
        }};
    }
    changes!(items, matter_id, "item");
    changes!(attempts, attempt_id, "attempt");
    changes!(rail, event_id, "rail");
    changes!(actions, action_id, "action");
    result.tombstones.sort();
    result
}
fn positions(page: &Page, delta: &Page) -> peer_contract::DeltaPositions {
    macro_rules! indices {
        ($field:ident,$id:ident) => {{
            let mut changes = delta.$field.iter().peekable();
            page.$field
                .iter()
                .enumerate()
                .filter_map(|(i, row)| {
                    if changes.peek().is_some_and(|c| c.$id == row.$id) {
                        changes.next();
                        Some(i)
                    } else {
                        None
                    }
                })
                .collect()
        }};
    }
    peer_contract::DeltaPositions {
        items: indices!(items, matter_id),
        attempts: indices!(attempts, attempt_id),
        rail: indices!(rail, event_id),
        actions: indices!(actions, action_id),
    }
}
impl Stream {
    fn replay(&self, seq: u64, mut page: Page) -> Value {
        let positions = positions(self.current(), &page);
        let mut messages = vec![];
        let mut expected = seq;
        for frame in self
            .frames
            .iter()
            .filter(|d| d.projection.snapshot_seq > seq)
        {
            if frame.projection.reset_required
                || expected.checked_add(1) != Some(frame.projection.snapshot_seq)
            {
                break;
            }
            expected = frame.projection.snapshot_seq;
            for key in frame
                .projection
                .tombstones
                .iter()
                .filter_map(|s| s.strip_prefix("message:"))
            {
                messages.retain(|m: &Interaction| {
                    m.id.as_deref().or(m.message_id.as_deref()) != Some(key)
                });
                page.tombstones.push(format!("message:{key}"));
            }
            messages.extend(frame.messages.iter().cloned());
        }
        if expected != page.snapshot_seq {
            let mut full = self.current().clone();
            full.reset_required = true;
            return json!(full);
        }
        json!(Delta {
            workspace_id: self.query.workspace_id.clone(),
            projection: page,
            messages,
            positions
        })
    }

    fn current(&self) -> &Page {
        self.history.back().expect("initialized baseline")
    }
    fn advance(&mut self, mut next: Page, changed_messages: bool) -> Option<Page> {
        let old = self.current();
        if next.generation != old.generation || next.snapshot_seq < self.source_seq {
            self.source_seq = next.snapshot_seq;
            self.history.clear();
            self.frames.clear();
            self.history.push_back(next.clone());
            next.reset_required = true;
            return Some(next);
        }
        let source = next.snapshot_seq;
        next.snapshot_seq = old.snapshot_seq;
        if source == self.source_seq && !changed_messages && &next == old {
            return None;
        }
        next.snapshot_seq = if self.subscribed {
            old.snapshot_seq.checked_add(1)?
        } else {
            source
        };
        let delta = diff(old, &next);
        self.source_seq = source;
        self.history.push_back(next);
        if self.history.len() > WINDOW + 1 {
            self.history.pop_front();
        }
        Some(delta)
    }
    fn since(&self, seq: u64, generation: Option<u64>) -> Page {
        let now = self.current();
        if generation.map_or(!self.subscribed, |g| g == now.generation)
            && let Some(base) = self.history.iter().find(|p| p.snapshot_seq == seq)
        {
            return diff(base, now);
        }
        let mut page = now.clone();
        page.reset_required = true;
        page
    }
}
pub(super) fn read(ctx: &ServerContext, mut q: Query) -> Result<Value, RpcError> {
    let generation = q
        .cursor
        .as_deref()
        .and_then(|s| s.strip_prefix("ordered:v1:"))
        .map(|v| {
            v.parse::<u64>()
                .map_err(|_| RpcError::invalid_params("Invalid generation"))
        })
        .transpose()?;
    let ordered = generation.is_some() || q.cursor.as_deref() == Some("ordered:v1");
    if !ordered && q.cursor.is_some() {
        return live::snapshot(ctx, &q, MatterWindow::Paged).map(|p| json!(p));
    }
    q.cursor = None;
    let after = q.after_seq.take();
    // Layer 2 & 4 concurrency invariant (r45f): NEVER hold `ctx.journals.streams`
    // across SQLite WAL or conversation I/O. Fetch baseline + tail lock-free first,
    // then hold the in-memory journal lock only for microseconds of diff/advance.
    let window = if ordered {
        MatterWindow::WorkPanel
    } else {
        MatterWindow::Paged
    };
    let next = live::snapshot(ctx, &q, window)?;
    let tail_result = if ordered {
        Some(tail(ctx, &q, 8)?)
    } else {
        None
    };
    let mut streams = ctx.journals.streams.lock().map_err(|_| unavailable())?;
    if let Some(stream) = streams
        .get_mut(&q.workspace_id)
        .filter(|s| s.query == q && s.subscribed == ordered)
    {
        // Only absorb `tail` message diffs into `stream.tail` when returning a replay `Delta`
        // (which carries `messages`). For a snapshot read (`after.is_none()`), returning a bare
        // `ReadProjectionV1Response` without `messages` must NOT swallow unread tail diffs or
        // `schedule_publish` would suppress the assistant reply delta.
        let reset = if after.is_some()
            && let Some((rows, more)) = tail_result
        {
            apply_refresh_locked(stream, next, rows, more)
                .is_some_and(|d| d.projection.reset_required)
        } else {
            stream
                .advance(next, false)
                .is_some_and(|p| p.reset_required)
        };
        let mut page =
            after.map_or_else(|| stream.current().clone(), |a| stream.since(a, generation));
        if reset && after.is_some() {
            page = stream.current().clone();
            page.reset_required = true;
        }
        if ordered
            && !page.reset_required
            && let Some(seq) = after
        {
            return Ok(stream.replay(seq, page));
        }
        return Ok(json!(page));
    }
    if !streams.contains_key(&q.workspace_id) && streams.len() >= MAX_SUBSCRIPTIONS {
        if let Some(key) = streams.keys().find(|k| !streams[*k].subscribed).cloned() {
            streams.remove(&key);
        } else {
            return Err(unavailable());
        }
    }
    let messages = tail_result.map(|(rows, _)| rows).unwrap_or_default();
    let mut page = next.clone();
    page.reset_required = after.is_some();
    streams.insert(
        q.workspace_id.clone(),
        Stream {
            query: q,
            source_seq: next.snapshot_seq,
            history: VecDeque::from([next]),
            subscribed: ordered,
            tail: messages,
            frames: VecDeque::new(),
        },
    );
    Ok(json!(page))
}
// Action receipts must use the same sequence space as this connection's
// subscription. A raw database sequence can predate message-only deltas.
pub(super) fn recovery_snapshot(ctx: &ServerContext, query: &Query) -> Result<Page, RpcError> {
    let subscribed_query = {
        let streams = ctx.journals.streams.lock().map_err(|_| unavailable())?;
        streams
            .get(&query.workspace_id)
            .filter(|s| {
                s.subscribed
                    && s.query.bot_id == query.bot_id
                    && s.query.logical_conversation_id == query.logical_conversation_id
            })
            .map(|s| s.query.clone())
    };
    let Some(stream_query) = subscribed_query else {
        return live::snapshot(ctx, query, MatterWindow::Paged);
    };
    let page = live::snapshot(ctx, &stream_query, MatterWindow::WorkPanel)?;
    let (rows, more) = tail(ctx, &stream_query, 8)?;
    let mut streams = ctx.journals.streams.lock().map_err(|_| unavailable())?;
    let Some(stream) = streams
        .get_mut(&query.workspace_id)
        .filter(|s| s.subscribed && s.query == stream_query)
    else {
        return Ok(page);
    };
    let _ = apply_refresh_locked(stream, page, rows, more);
    Ok(stream.current().clone())
}

fn refresh(ctx: &ServerContext, workspace: &str) -> Result<Option<Delta>, RpcError> {
    let query = {
        let streams = ctx.journals.streams.lock().map_err(|_| unavailable())?;
        let Some(stream) = streams.get(workspace).filter(|s| s.subscribed) else {
            return Ok(None);
        };
        stream.query.clone()
    };
    // Perform SQLite WAL read-only snapshot + tail read completely outside the lock.
    let page = live::snapshot(ctx, &query, MatterWindow::WorkPanel)?;
    let (rows, more) = tail(ctx, &query, 8)?;
    let mut streams = ctx.journals.streams.lock().map_err(|_| unavailable())?;
    let Some(stream) = streams
        .get_mut(workspace)
        .filter(|s| s.subscribed && s.query == query)
    else {
        return Ok(None);
    };
    Ok(apply_refresh_locked(stream, page, rows, more))
}
fn apply_refresh_locked(
    stream: &mut Stream,
    page: Page,
    rows: Vec<Interaction>,
    more: bool,
) -> Option<Delta> {
    let old = &stream.tail;
    let id = |row: &Interaction| row.id.clone().or_else(|| row.message_id.clone());
    let mut deleted = Vec::new();
    let mut reset = false;
    if rows != *old {
        let start = rows
            .first()
            .and_then(|r| old.iter().position(|m| id(m) == id(r)));
        if more && start.is_none() {
            reset = true
        }
        for row in old
            .iter()
            .skip(if more { start.unwrap_or_default() } else { 0 })
        {
            if !rows.iter().any(|r| id(r) == id(row))
                && let Some(key) = id(row)
            {
                deleted.push(format!("message:{key}"));
            }
        }
    }
    let messages = rows
        .iter()
        .filter(|row| !old.contains(row))
        .cloned()
        .collect();
    let mut projection = stream.advance(page, rows != *old)?;
    projection.reset_required |= reset;
    projection.tombstones.extend(deleted);
    stream.tail = rows;
    let frame = Delta {
        workspace_id: stream.query.workspace_id.clone(),
        positions: positions(stream.current(), &projection),
        projection,
        messages,
    };
    stream.frames.push_back(frame.clone());
    if stream.frames.len() > WINDOW {
        stream.frames.pop_front();
    }
    Some(frame)
}

pub(crate) type Recipient = (Weak<ServerContext>, FrameWriter);
async fn emit<N: NotificationSpec>(
    writer: &FrameWriter,
    payload: N::Payload,
) -> std::io::Result<()> {
    writer
        .send_value(&json!({"jsonrpc":"2.0","method":N::METHOD,"params":payload}))
        .await
}
fn affected_workspaces<'a>(method: &str, params: &'a Value) -> Vec<&'a str> {
    match method {
        PROJECT_BOT_CHANGED => params["workspaceIds"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect(),
        PROJECT_BOT_ACTIVITY
            if params["activity"]["finishedAt"].is_null()
                && !matches!(
                    params["activity"]["phase"].as_str(),
                    Some("done" | "error" | "stopped" | "disposed" | "cancelled" | "canceled")
                ) =>
        {
            Vec::new()
        }
        PROJECT_BOT_ACTIVITY | PROJECT_MATTER_CHANGED | PROJECT_BOT_CONVERSATION_CHANGED => {
            params["workspaceId"].as_str().into_iter().collect()
        }
        _ => Vec::new(),
    }
}

pub(crate) fn schedule_publish(recipients: Vec<Recipient>, method: &str, params: &Value) {
    let ids: Vec<String> = affected_workspaces(method, params)
        .into_iter()
        .map(str::to_owned)
        .collect();
    if ids.is_empty() {
        return;
    }
    for (weak, writer) in recipients {
        let Some(ctx) = weak.upgrade() else { continue };
        let subscribed_ids: Vec<String> = {
            let Ok(streams) = ctx.journals.streams.lock() else {
                continue;
            };
            ids.iter()
                .filter(|ws| streams.get(ws.as_str()).is_some_and(|s| s.subscribed))
                .cloned()
                .collect()
        };
        if subscribed_ids.is_empty() {
            continue;
        }
        for workspace in subscribed_ids {
            // Coalesce burst notifications per (client, workspace): at most one
            // in-flight refresh runs per workspace; concurrent arrivals mark `dirty`
            // and trigger exactly one trailing catch-up pass instead of storming CPU.
            let should_spawn = {
                let Ok(mut state) = ctx.journals.publish.lock() else {
                    continue;
                };
                let entry = state.entry(workspace.clone()).or_default();
                if entry.in_flight {
                    entry.dirty = true;
                    false
                } else {
                    entry.in_flight = true;
                    entry.dirty = false;
                    true
                }
            };
            if !should_spawn {
                continue;
            }
            let ctx = Arc::clone(&ctx);
            let writer = writer.clone();
            tokio::spawn(async move {
                loop {
                    let ctx_run = Arc::clone(&ctx);
                    let ws_run = workspace.clone();
                    let result =
                        tokio::task::spawn_blocking(move || refresh(&ctx_run, &ws_run)).await;
                    match result {
                        Ok(Ok(Some(delta))) => {
                            if !matches!(
                                tokio::time::timeout(
                                    std::time::Duration::from_secs(2),
                                    emit::<ProjectBotProjectionDelta>(&writer, delta)
                                )
                                .await,
                                Ok(Ok(()))
                            ) {
                                eprintln!("Projection delivery interrupted");
                            }
                        }
                        Ok(Ok(None)) => {}
                        _ => {
                            eprintln!("Projection refresh failed");
                            let reset = Delta {
                                workspace_id: workspace.clone(),
                                projection: Page {
                                    reset_required: true,
                                    ..Default::default()
                                },
                                positions: Default::default(),
                                messages: vec![],
                            };
                            let _ = tokio::time::timeout(
                                std::time::Duration::from_secs(2),
                                emit::<ProjectBotProjectionDelta>(&writer, reset),
                            )
                            .await;
                        }
                    }
                    let rerun = ctx
                        .journals
                        .publish
                        .lock()
                        .ok()
                        .and_then(|mut state| {
                            let entry = state.get_mut(&workspace)?;
                            if entry.dirty {
                                entry.dirty = false;
                                Some(true)
                            } else {
                                entry.in_flight = false;
                                Some(false)
                            }
                        })
                        .unwrap_or(false);
                    if !rerun {
                        break;
                    }
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn delta_routes_include_deleted_bots_and_terminal_turns() {
        let changes = json!({"workspaceIds":["created","changed","deleted"]});
        assert_eq!(
            affected_workspaces(PROJECT_BOT_CHANGED, &changes),
            ["created", "changed", "deleted"]
        );
        let mut frame = json!({"workspaceId":"w","activity":{"phase":"running"}});
        for method in [PROJECT_BOT_CONVERSATION_CHANGED, PROJECT_MATTER_CHANGED] {
            assert_eq!(affected_workspaces(method, &frame), ["w"]);
        }
        assert!(affected_workspaces(PROJECT_BOT_ACTIVITY, &frame).is_empty());
        frame["activity"]["phase"] = json!("cancelled");
        assert_eq!(affected_workspaces(PROJECT_BOT_ACTIVITY, &frame), ["w"]);
        frame["activity"] = json!({"phase":"settling","finishedAt":"now"});
        assert_eq!(affected_workspaces(PROJECT_BOT_ACTIVITY, &frame), ["w"]);
    }

    #[test]
    fn bounded_replay_diffs_and_generation_fence() {
        let page = Page {
            generation: 1,
            snapshot_seq: 8,
            logical_conversation_id: "l".into(),
            ..Default::default()
        };
        let mut stream = Stream {
            query: Query {
                workspace_id: "w".into(),
                bot_id: "b".into(),
                logical_conversation_id: "l".into(),
                after_seq: None,
                cursor: None,
                limit: 20,
                locale: "en".into(),
            },
            history: VecDeque::from([page.clone()]),
            source_seq: 8,
            subscribed: true,
            tail: vec![],
            frames: VecDeque::new(),
        };
        assert!(stream.advance(page.clone(), false).is_none());
        let mut next = page.clone();
        next.attempts.push(serde_json::from_value(json!({"inputId":"i","attemptId":"a","version":1,"state":"running","retryable":false,"actionIds":[]})).unwrap());
        assert_eq!(stream.advance(next, false).unwrap().snapshot_seq, 9);
        assert!(stream.since(8, None).reset_required);
        assert_eq!(stream.since(8, Some(1)).attempts.len(), 1);
        assert!(stream.since(9, Some(1)).attempts.is_empty());
        assert_eq!(
            stream.advance(page.clone(), false).unwrap().tombstones,
            ["attempt:a"]
        );
        assert_eq!(stream.since(9, Some(1)).tombstones, ["attempt:a"]);
        assert!(stream.since(8, Some(1)).tombstones.is_empty());
        for _ in 0..WINDOW {
            stream.advance(page.clone(), true);
        }
        assert!(stream.since(8, Some(1)).reset_required);
        assert!(stream.since(10, Some(2)).reset_required);
        assert!(
            stream
                .advance(
                    Page {
                        generation: 2,
                        ..page
                    },
                    false
                )
                .unwrap()
                .reset_required
        );
    }
}
