//! One deadline per Matter, one timer per host. Rebuild after lease transfer
//! or a missed broadcast. Heartbeats do not walk the Matter table.
use super::*;
use crate::project_host::OrphanSignal;
use peer_project_agent::matter::orphan::{GRACE_MS, Inspection};
use std::{collections::HashMap, time::Duration};
use tokio::sync::broadcast::error::RecvError;

fn now() -> i64 {
    peer_project_agent::parse_iso_ms(&peer_project_agent::now_iso()).expect("host clock")
}
pub(super) fn start(host: &Arc<ProjectHostRuntime>, cancel: &CancellationToken) {
    let mut rx = host.orphan_changes.subscribe();
    let cancel = cancel.clone();
    let weak = Arc::downgrade(host);
    let mut queue = host
        .host()
        .owned_workspaces()
        .into_iter()
        .map(|ws| (ws, None))
        .collect::<Vec<_>>();
    tokio::spawn(async move {
        let mut deferred = HashMap::<String, std::collections::HashSet<String>>::new();
        let mut deadlines = HashMap::<(String, String), i64>::new();
        loop {
            if cancel.is_cancelled() {
                break;
            }
            if queue.is_empty() {
                let first = deadlines
                    .iter()
                    .min_by_key(|(_, due)| **due)
                    .map(|(key, due)| (key.clone(), *due));
                let wait = async {
                    if let Some(((ws, id), due)) = first {
                        tokio::time::sleep(Duration::from_millis(
                            due.saturating_sub(now()).max(0) as u64
                        ))
                        .await;
                        (ws, Some(id))
                    } else {
                        std::future::pending().await
                    }
                };
                tokio::select! {
                    _=cancel.cancelled()=>break,
                    item=wait=>queue.push(item),
                    next=rx.recv()=>match next{
                        Ok(OrphanSignal::Changed(ws,id))=>queue.push((ws,Some(id))),
                        Ok(OrphanSignal::Restore(ws))=>queue.push((ws,None)),
                        Ok(OrphanSignal::TurnSettled(ws))=>{
                            if let Some(ids)=deferred.remove(&ws){
                                queue.extend(ids.into_iter().map(|id|(ws.clone(),Some(id))));
                            }
                        },
                        Err(RecvError::Closed)=>break,
                        Err(RecvError::Lagged(_))=>{
                            let Some(host)=weak.upgrade() else{break};
                            queue.extend(host.host().owned_workspaces().into_iter().map(|ws|(ws,None)));
                        }
                    }
                }
            }
            let Some((ws, item)) = queue.pop() else {
                continue;
            };
            let Some(host) = weak.upgrade() else { break };
            if let Some(id) = &item {
                deadlines.remove(&(ws.clone(), id.clone()));
                if let Some(ids) = deferred.get_mut(&ws) {
                    ids.remove(id);
                }
            } else {
                deferred.remove(&ws);
                deadlines.retain(|(scope, _), _| scope != &ws)
            }
            if !host.is_enabled() || !host.is_workspace_ready(&ws) {
                continue;
            }
            let Some(generation) = host.host().lease_epoch(&ws) else {
                continue;
            };
            let service = MatterService::new(host.host().data_home());
            let Some(id) = item else {
                let scope = ws.clone();
                if let Ok(Ok(ids)) =
                    tokio::task::spawn_blocking(move || service.orphan_candidates(&scope)).await
                {
                    queue.extend(ids.into_iter().map(|id| (ws.clone(), Some(id))));
                }
                continue;
            };
            let runtime = host.clone();
            let scope = ws.clone();
            let matter = id.clone();
            let stop = cancel.clone();
            let result = tokio::task::spawn_blocking(move || {
                let native = runtime.host();
                let paused = || {
                    runtime.is_paused_after_failure(&scope)
                        || native.failure_hold(&scope).is_some()
                        || native
                            .failure_hold(&format!("{scope}/matter/{matter}"))
                            .is_some()
                };
                service.inspect_orphan(native.supervisor(), &scope, &matter, now, GRACE_MS, || {
                    if stop.is_cancelled()
                        || !runtime.is_enabled()
                        || !native.holds_lease_generation(&scope, &generation)
                    {
                        return None;
                    }
                    Some(!paused())
                })
            })
            .await;
            match result {
                Ok(Ok(Inspection::Due(at))) => {
                    deadlines.insert((ws, id), at);
                }
                Ok(Ok(Inspection::Fired(rev))) => {
                    host.emit_matter_changed(&ws, &id, rev);
                    host.wake_workspace(&ws);
                }
                Ok(Ok(Inspection::Deferred)) => {
                    deferred.entry(ws).or_default().insert(id);
                }
                Ok(Ok(Inspection::Dormant)) => (),
                _ => eprintln!(
                    "Matter orphan check deferred because ownership facts are unavailable"
                ),
            }
        }
    });
}
