use super::*;
use QuietItemDetail as Detail;
use redact_quiet_preview as clean;
#[derive(Debug, PartialEq, Eq)]
pub enum QuietFeedError {
    NotFound,
}
pub fn read_quiet_item_detail(
    data_home: &Path,
    host: &NativeProjectHost,
    workspace_id: &str,
    target: &Target,
) -> Result<Detail, QuietFeedError> {
    lookup(data_home, host, workspace_id, target)
        .filter(|d| serde_json::to_vec(d).is_ok_and(|v| v.len() <= 65536 - 32))
        .ok_or(QuietFeedError::NotFound)
}
fn lookup(home: &Path, host: &NativeProjectHost, ws: &str, target: &Target) -> Option<Detail> {
    if !crate::is_valid_workspace_id(ws) {
        return None;
    }
    let profile = host
        .profiles()
        .read(ws)
        .filter(|p| p.is_active() && p.workspace_id == ws)?;
    let text = |v: &Value, k: &str, n| clean(v[k].as_str().unwrap_or_default(), n);
    Some(match target {
        Target::SilentTurn { turn_id } => {
            let bot = profile.registration_id.as_deref()?;
            let k = peer_store::matter::v10::MatterKernelV10::open_live(home).ok()?;
            let l = k.logical_for_bot(ws, bot).ok()??;
            let turn = if let Some(m) = k.quiet_background_turn(ws, bot, &l, turn_id).ok()? {
                m
            } else {
                let mut matches = k
                    .read_logical_timeline_page(ws, &l, None, 512)
                    .ok()?
                    .messages
                    .into_iter()
                    .filter(|row| row["entityKind"] == "legacy")
                    .map(|mut row| row["payload"]["message"].take())
                    .filter(|m| m["kind"] == "agent_turn" && m["turnId"] == *turn_id);
                let m = matches.next()?;
                if matches.next().is_some() {
                    return None;
                }
                m
            };
            Detail::SilentTurn {
                turn_id: turn_id.clone(),
                trace_ref: turn["traceRef"]
                    .as_str()
                    .filter(|s| *s == turn_id)
                    .map(|s| clean(s, 96)),
                summary: summary::read_summary(&turn)?,
            }
        }
        Target::CrossBotMail {
            message_id,
            delivery_id,
        } => {
            let mail = BotBusStore::open_reader(home)
                .ok()??
                .bot_mail_detail(ws, message_id, delivery_id.as_deref())
                .ok()??;
            let sender_id = if mail.direction == "inbound" {
                &mail.peer_bot_id
            } else {
                ws
            };
            let sender = sources::bot_actor(host, sender_id);
            Detail::CrossBotMail {
                sender,
                delivery_id: mail.delivery_id,
                delivery_state: mail.delivery_state,
                correlation_id: clean(&mail.correlation_id, 96),
                message_id: mail.message_id,
                subject: clean(&mail.subject, 140),
                body: clean(&mail.preview, 8192),
            }
        }
        Target::Matter {
            matter_id,
            session_id,
        } => {
            let doc = MatterStore::new(home)
                .read::<_, MatterStoreError>(ws, |db| {
                    let db = db.ok_or(MatterStoreError::NotFound)?;
                    if let Some(s) = session_id
                        && db.session_owner(s)?.as_ref() != Some(matter_id)
                    {
                        return Err(MatterStoreError::NotFound);
                    }
                    db.get(matter_id)
                })
                .ok()?;
            Detail::Matter {
                matter_id: matter_id.clone(),
                title: text(&doc, "title", 140),
                status: text(&doc, "status", 64),
                summary: text(&doc, "goal", 8192),
            }
        }
        Target::EventWait { wait_id } => {
            let wait = MatterStore::new(home)
                .read::<_, MatterStoreError>(ws, |db| {
                    db.ok_or(MatterStoreError::NotFound)?.wait(wait_id)
                })
                .ok()?;
            let live = sources::live_wait(&wait);
            Detail::EventWait {
                wait_kind: live.wait_kind,
                created_at: live.created_at,
                deadline_at: live.deadline_at,
                external_url: live.external_url,
                wait_id: wait_id.clone(),
                title: live.title,
                summary: sources::outcome(&wait).unwrap_or_default(),
                status: wait.status,
            }
        }
        Target::WorkSession { session_id } => {
            let report = host.supervisor().read_report(ws, session_id).ok()?;
            if report.summary.workspace_id != ws || report.summary.session_id != *session_id {
                return None;
            }
            Detail::WorkSession {
                session_id: session_id.clone(),
                title: clean(&report.summary.title, 140),
                status: clean(&report.summary.status, 64),
                summary: clean(&report.worker_output, 8192),
            }
        }
    })
}
