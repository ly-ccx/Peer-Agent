use super::*;
use event_waits::{
    clock::{Clock, HostClock},
    recovery,
};
use std::{collections::HashMap, time::Duration};

pub(super) fn start(host: &Arc<ProjectHostRuntime>, cancel: &CancellationToken) {
    let mut changes = recovery::subscribe();
    let cancel = cancel.child_token();
    let host = Arc::downgrade(host);
    tokio::spawn(async move {
        let mut schedule = HashMap::<String, i64>::new();
        let mut retries = HashMap::<String, (usize, bool)>::new();
        let mut startup = true;
        let mut refresh = vec![];
        let mut restore = false;
        loop {
            let Some(rt) = host.upgrade() else { return };
            if cancel.is_cancelled() {
                return;
            }
            if startup {
                refresh = rt.host().profiles().list_workspace_ids();
            }
            for ws in refresh.drain(..) {
                schedule.remove(&ws);
                let native = rt.host().clone();
                let key = ws.clone();
                let (attempt, failed_restore) = retries.remove(&ws).unwrap_or_default();
                let reload = startup || restore || failed_restore;
                let result = tokio::task::spawn_blocking(move || {
                    if !native.holds_lease(&key)
                        || native.profiles().read(&key).is_none_or(|p| !p.is_active())
                    {
                        return Ok((None, false));
                    }
                    let deadline =
                        recovery::reconcile(native.data_home(), &key, reload, &HostClock)?;
                    let wake = recovery::dispatch(&native, &key)?;
                    Ok::<_, peer_store::matter::MatterStoreError>((deadline, wake))
                })
                .await;
                if let Ok(Ok((deadline, wake))) = result {
                    if let Some(d) = deadline {
                        schedule.insert(ws.clone(), d);
                    }
                    if wake {
                        rt.wake_workspace(&ws);
                    }
                } else if let Some(delay) = [250, 1000, 4000].get(attempt) {
                    // A busy writer must not strand a timer or an outbox. Bound
                    // retries and retain the durable intent for the next recovery.
                    schedule.insert(ws.clone(), HostClock.now_ms() + delay);
                    retries.insert(ws, (attempt + 1, reload));
                }
            }
            startup = false;
            restore = false;
            let next = schedule.values().min().copied();
            tokio::select! {
                _=cancel.cancelled()=>return,
                msg=changes.recv()=>match msg{
                    Ok(c) if c.home==rt.host().data_home()=>{
                        if let Some((id,rev)) = c.revision {
                            rt.emit_matter_changed(&c.workspace,&id,rev);
                            if c.wake { rt.wake_workspace(&c.workspace); }
                        }
                        restore=c.restore;
                        refresh.push(c.workspace);
                    },
                    Ok(_)=>(),
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_))=>startup=true,
                    Err(_)=>return
                },
                _=async{
                    if let Some(d) = next {
                        let delay=d.saturating_sub(HostClock.now_ms()).max(0);
                        tokio::time::sleep(Duration::from_millis(delay as u64)).await
                    } else {
                        std::future::pending::<()>().await
                    }
                } => {
                    let now=HostClock.now_ms();
                    refresh.extend(schedule.iter().filter(|(_,d)|**d<=now).map(|(ws,_)|ws.clone()));
                }
            }
        }
    });
}
