//! Only a verified session may select a public worker window.
use peer_contract::registry::{ClassicChatReattach, ClassicConversationsGet, ProjectBotGetSession};
use peer_contract::responses::{
    ClassicChatReattachParams, ClassicChatReattachResult, ClassicConversationGetParams,
    ClassicConversationWindow, GetSessionParams, VerifySessionParams, WorkerSessionView,
};

#[derive(Clone, PartialEq, Debug)]
pub(crate) struct RunKey {
    pub ws: String,
    pub session: String,
    pub epoch: u64,
    pub expected: Option<String>,
}

pub(crate) fn is_worker_stream_id(id: &str) -> bool {
    id.starts_with("worker-") || id.starts_with("external-worker-")
}

impl RunKey {
    pub fn verified_session(&self, s: &WorkerSessionView) -> Option<String> {
        let cid = s.conversation_id.as_deref().filter(|x| !x.is_empty())?;
        (s.workspace_id == self.ws
            && s.session_id == self.session
            && s.follow_up_epoch.unwrap_or(0) == self.epoch
            && s.code.is_none()
            && self.expected.as_deref().is_none_or(|c| c == cid))
        .then(|| cid.to_owned())
    }

    pub fn review_params(
        &self,
        session: &WorkerSessionView,
        operation: &str,
    ) -> Option<VerifySessionParams> {
        self.verified_session(session)?;
        let result = session.result_id.as_deref().filter(|id| !id.is_empty())?;
        let version = session.review_revision.filter(|v| *v > 0)?;
        Some(VerifySessionParams {
            workspace_id: self.ws.clone(),
            session_id: self.session.clone(),
            operation_id: operation.to_owned(),
            expected_version: version,
            expected_result_id: result.to_owned(),
            focus: None,
        })
    }

    /// Lightweight incremental tail poll used after initial session verification
    /// so stream deltas never re-invoke `project.bot.getSession`.
    pub async fn load_tail_only(
        &self,
        rpc: &super::PeerRpcClient,
        cid: &str,
    ) -> Result<Option<ClassicChatReattachResult>, String> {
        let deadline = std::time::Duration::from_secs(3);
        let res = tokio::time::timeout(
            deadline,
            rpc.call::<ClassicChatReattach>(&ClassicChatReattachParams {
                conversation_id: Some(cid.to_owned()),
                stream_id: None,
            }),
        )
        .await
        .map_err(|_| "同步执行进展稍慢，正在继续重试".to_owned())?
        .map_err(|_| "暂时无法同步执行进展，正在重试".to_owned())?;
        let Some(tail) = res else {
            return Ok(None);
        };
        if tail.conversation_id.as_deref() != Some(cid)
            || !tail.stream_id.as_deref().is_some_and(is_worker_stream_id)
        {
            return Err("实时会话身份校验未通过".to_owned());
        }
        Ok(Some(tail))
    }

    pub async fn load_typed(
        &self,
        rpc: &super::PeerRpcClient,
        before: Option<String>,
        tail_only: bool,
    ) -> Result<
        (
            WorkerSessionView,
            Option<ClassicConversationWindow>,
            Option<ClassicChatReattachResult>,
            Option<String>,
        ),
        String,
    > {
        let deadline = std::time::Duration::from_secs(3);
        let session_resp = tokio::time::timeout(
            deadline,
            rpc.call::<ProjectBotGetSession>(&GetSessionParams {
                session_id: self.session.clone(),
                detail: Some("report".into()),
            }),
        )
        .await
        .map_err(|_| "同步执行记录稍慢，正在重试".to_owned())?
        .map_err(|_| "暂时无法读取执行信息，请稍后重试".to_owned())?;
        let s = session_resp
            .session
            .ok_or_else(|| "执行记录尚未就绪，请稍后重试".to_owned())?;
        let cid = self
            .verified_session(&s)
            .ok_or_else(|| "该轮历史身份校验未通过（已切换为只读）".to_owned())?;
        let history = async {
            if tail_only {
                return Ok(None);
            }
            let Some(page) = rpc
                .call::<ClassicConversationsGet>(&ClassicConversationGetParams {
                    id: cid.clone(),
                    limit: Some(48),
                    before: before.clone(),
                    full: None,
                })
                .await
                .map_err(|_| "暂时无法读取会话历史，正在重试".to_owned())?
            else {
                return Err("会话历史尚未就绪".to_owned());
            };
            let meta_ok = page.meta.as_ref().is_some_and(|m| m.id == cid);
            let rows_ok = page.window.is_some();
            let cursor_ok = page.has_more != Some(true)
                || page
                    .cursor
                    .as_deref()
                    .is_some_and(|c| Some(c) != before.as_deref());
            if !meta_ok || !rows_ok || !cursor_ok {
                return Err("会话历史结构暂不可用，请稍后重试".to_owned());
            }
            Ok(Some(page))
        };
        let live = async {
            if before.is_some() {
                return Ok(None);
            }
            let Some(tail) = rpc
                .call::<ClassicChatReattach>(&ClassicChatReattachParams {
                    conversation_id: Some(cid.clone()),
                    stream_id: None,
                })
                .await
                .map_err(|_| "暂时无法同步实时输出，正在重试".to_owned())?
            else {
                return Ok(None);
            };
            if tail.conversation_id.as_deref() != Some(cid.as_str())
                || !tail.stream_id.as_deref().is_some_and(is_worker_stream_id)
            {
                return Err("实时会话身份校验未通过".to_owned());
            }
            Ok(Some(tail))
        };
        let (history, live) = tokio::join!(
            tokio::time::timeout(deadline, history),
            tokio::time::timeout(deadline, live)
        );
        let page = history.unwrap_or_else(|_| Err("读取会话历史稍慢，正在重试".into()));
        let live = live.unwrap_or_else(|_| Err("同步实时进展稍慢，正在重试".into()));
        let active = !matches!(
            s.status.as_deref(),
            Some("completed" | "failed" | "cancelled" | "stopped" | "succeeded")
        );
        let (page, mut tail, live_warning) = combine(page, live, active && before.is_none())?;
        if let Some(t) = &tail
            && t.is_streaming != Some(true)
            && let Some(rows) = page.as_ref().and_then(|p| p.window.as_deref())
        {
            let tail_msg_id = t.assistant_message_id.as_deref().filter(|x| !x.is_empty());
            let tail_turn_id = t.turn_id.as_deref().filter(|x| !x.is_empty());
            let already_persisted = rows.iter().any(|row| {
                row.role == "assistant"
                    && (tail_msg_id.is_some_and(|id| row.id == id)
                        || tail_turn_id.is_some_and(|tid| row.turn_id.as_deref() == Some(tid)))
            });
            if already_persisted {
                tail = None;
            }
        }
        Ok((s, page, tail, live_warning))
    }
}

type Window = Option<ClassicConversationWindow>;
type Tail = Option<ClassicChatReattachResult>;
fn combine(
    page: Result<Window, String>,
    live: Result<Tail, String>,
    active: bool,
) -> Result<(Window, Tail, Option<String>), String> {
    match (page, live) {
        (Ok(page), Ok(tail)) => Ok((page, tail, None)),
        (Ok(page), Err(e)) if active || page.is_some() => Ok((page, None, Some(e))),
        (Err(e), Ok(tail)) if active || tail.is_some() => Ok((None, tail, Some(e))),
        (Err(e), Err(l)) if active => Ok((None, None, Some(format!("{e} · {l}")))),
        (Err(e), _) | (_, Err(e)) => Err(e),
    }
}
#[test]
fn running_worker_can_wait_for_both_sources() {
    for page in [Ok(None), Err("not_found".into())] {
        assert!(combine(page, Err("no stream yet".into()), true).is_ok());
    }
    assert!(combine(Err("not_found".into()), Ok(None), false).is_err());
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_epoch_cannot_borrow_new_history() {
        let k = RunKey {
            ws: "w".into(),
            session: "s".into(),
            epoch: 1,
            expected: Some("c".into()),
        };
        let mut s: WorkerSessionView = serde_json::from_value(serde_json::json!(
            {"workspaceId":"w","sessionId":"s","followUpEpoch":1,"conversationId":"c"}
        ))
        .unwrap();
        assert!(k.verified_session(&s).is_some());
        s.follow_up_epoch = Some(2);
        assert!(k.verified_session(&s).is_none());
    }

    #[test]
    fn reverify_is_bound_to_the_projected_result_and_epoch() {
        let key = RunKey {
            ws: "w".into(),
            session: "s".into(),
            epoch: 2,
            expected: Some("c".into()),
        };
        let mut s: WorkerSessionView = serde_json::from_value(serde_json::json!(
            {"workspaceId":"w","sessionId":"s","followUpEpoch":2,"conversationId":"c","resultId":"r","revision":24}
        ))
        .unwrap();
        assert!(key.review_params(&s, "o").is_none());
        s.review_revision = Some(3);
        let args = key.review_params(&s, "o").unwrap();
        assert_eq!(args.expected_version, 3);
        assert_eq!(args.expected_result_id, "r");
        s.follow_up_epoch = Some(3);
        assert!(key.review_params(&s, "o").is_none());
    }

    #[test]
    fn worker_stream_id_accepts_worker_and_legacy_external_prefixes_only() {
        assert!(is_worker_stream_id("worker-123"));
        assert!(is_worker_stream_id("worker-external-worker-abc"));
        assert!(is_worker_stream_id("external-worker-abc"));
        assert!(!is_worker_stream_id("main-123"));
        assert!(!is_worker_stream_id(""));
    }
}
