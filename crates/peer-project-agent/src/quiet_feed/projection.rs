use super::*;
use crate::vnext::{
    Result, VNextError,
    projection::{Feed, Main},
};
use peer_protocol::projection::{ProjectionDisplay, QuietRailProjection};
use peer_store::matter::v10::MatterKernelV10;

fn rail(
    id: String,
    at: i64,
    code: &str,
    actor: String,
    zh: String,
    en: String,
) -> QuietRailProjection {
    QuietRailProjection {
        event_id: id.clone(),
        deep_link: id,
        sort_key: at.max(0) as u64,
        source: String::new(),
        result_id: None,
        attempt_id: None,
        semantic_code: code.into(),
        display: ProjectionDisplay { zh, en },
        actor_label: actor,
        folded_into_message_id: None,
        pinned: false,
    }
}
fn feed<'a>(scope: Main<'a>, source: &'static str, events: Vec<QuietRailProjection>) -> Feed<'a> {
    let watermark = events.iter().map(|e| e.sort_key).max().unwrap_or_default();
    Feed {
        scope,
        source,
        events,
        watermark,
    }
}
impl QuietFeedProjector<'_> {
    pub fn projection_feeds<'a>(
        &self,
        k: &MatterKernelV10,
        main: Main<'a>,
        limit: usize,
    ) -> Result<Vec<Feed<'a>>> {
        if self.workspace_id != main.workspace
            || k.logical_for_bot(main.workspace, main.bot)?.as_deref() != Some(main.logical)
        {
            return Err(VNextError::PermissionDenied);
        }
        let window = TimeWindow {
            start: 0,
            end: i64::MAX,
        };
        let mut mail = vec![];
        let bus = self.collect_bus_items(window);
        let available = bus.is_ok();
        for e in bus.unwrap_or_default() {
            let at = e.sort_key.occurred_at_ms;
            match e.payload {
                Payload::CrossBotMail {
                    subject, peer_bot, ..
                } => mail.push(rail(
                    e.id,
                    at,
                    "cross_bot_mail",
                    peer_bot.display_name,
                    subject.clone(),
                    subject,
                )),
                Payload::CoordinationEvent { actor, .. } => mail.push(rail(
                    e.id,
                    at,
                    "resource_lease",
                    actor.display_name,
                    "资源租约更新".into(),
                    "Resource lease updated".into(),
                )),
                _ => return Err(VNextError::Incompatible),
            }
        }
        let mut waits = vec![];
        for w in k.unbound_waits_for_main(main.workspace, main.bot, main.logical)? {
            let at = ms(&w.updated_at).ok_or(VNextError::Incompatible)?;
            let wait = sources::live_wait(&w);
            waits.push(rail(
                format!("wait:{}", wait.wait_id),
                at,
                "event_wait_settled",
                wait.provider.display_name,
                format!("等待结束 · {}", wait.title),
                format!("Wait ended · {}", wait.title),
            ));
        }
        let page = k.quiet_timeline_page(main.workspace, main.logical, limit)?;
        let mut messages = page
            .messages
            .into_iter()
            .map(|mut m| {
                let p = &mut m["payload"];
                if p["message"].is_object() {
                    p["message"].take()
                } else {
                    p.take()
                }
            })
            .collect::<Vec<_>>();
        let mut feeds = vec![feed(main, "event_waits", waits)];
        if available {
            feeds.push(feed(main, "bot_bus", mail));
        }
        let Ok(rows) = k.quiet_background_turns(main.workspace, main.bot, main.logical) else {
            return Ok(feeds);
        };
        messages.extend(rows);
        let mut turns = vec![];
        for e in
            sources::collect_turn_items(&messages, window).map_err(|_| VNextError::Incompatible)?
        {
            if let Payload::SilentTurn { summary, .. } = e.payload {
                let n = summary.tool_count;
                turns.push(rail(
                    e.id,
                    e.sort_key.occurred_at_ms,
                    "silent_turn",
                    main.bot.into(),
                    format!("后台处理完成，调用工具 {n} 次"),
                    format!("Background turn finished · {n} tool calls"),
                ));
            }
        }
        feeds.push(feed(main, "quiet_turn", turns));
        Ok(feeds)
    }
}
