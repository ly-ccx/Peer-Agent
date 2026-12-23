//! Only a verified session may select a public worker window.
use serde_json::{Value, json};
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct RunKey {
    pub ws: String,
    pub session: String,
    pub epoch: u64,
    pub expected: Option<String>,
}
impl RunKey {
    pub fn verified(&self, s: &Value) -> Option<String> {
        let cid = s["conversationId"].as_str().filter(|x| !x.is_empty())?;
        (s["workspaceId"] == self.ws
            && s["sessionId"] == self.session
            && s["followUpEpoch"].as_u64().unwrap_or(0) == self.epoch
            && s["code"].is_null()
            && self.expected.as_deref().is_none_or(|c| c == cid))
        .then(|| cid.to_owned())
    }
    pub fn review(&self, session: &Value, operation: &str) -> Option<Value> {
        self.verified(session)?;
        let result = session["resultId"].as_str().filter(|id| !id.is_empty())?;
        let version = session["reviewRevision"].as_i64().filter(|v| *v > 0)?;
        Some(
            json!({"workspaceId":self.ws,"sessionId":self.session,"operationId":operation,"expectedVersion":version,"expectedResultId":result}),
        )
    }
    pub async fn load(
        &self,
        rpc: &super::PeerRpcClient,
        before: Option<String>,
        tail_only: bool,
    ) -> Result<(Value, Value, Value), &'static str> {
        let session = rpc
            .inner()
            .request(
                "project.bot.getSession",
                json!({"sessionId":self.session,"detail":"report"}),
            )
            .await
            .map_err(|_| "无法读取执行信息")?;
        let s = &session["session"];
        let cid = self.verified(s).ok_or("该轮历史不可用，已切换为只读")?;
        let history = async {
            if tail_only {
                return Ok(Value::Null);
            }
            let mut args = json!({"id":cid,"limit":48});
            if let Some(c) = &before {
                args["before"] = json!(c);
            }
            let v = rpc
                .inner()
                .request("classic.conversations.get", args)
                .await
                .map_err(|_| "未能读取会话历史")?;
            if v["meta"]["id"] != cid
                || !v["window"].is_array()
                || (v["hasMore"] == true
                    && (!v["cursor"].is_string() || v["cursor"].as_str() == before.as_deref()))
            {
                return Err("会话历史不可用");
            }
            Ok(v)
        };
        let live = async {
            if before.is_some() {
                return Ok(Value::Null);
            }
            let v = rpc
                .inner()
                .request("classic.chat.reattach", json!({"conversationId":cid}))
                .await
                .map_err(|_| "实时会话连接中断")?;
            if !v.is_null()
                && (v["conversationId"] != cid
                    || !v["streamId"]
                        .as_str()
                        .is_some_and(|id| id.starts_with("worker-")))
            {
                return Err("实时会话身份不匹配");
            }
            Ok(v)
        };
        let (page, tail) = tokio::join!(history, live);
        let page = page?;
        let mut tail = tail?;
        if !tail.is_null()
            && tail["isStreaming"] != true
            && let Some(rows) = page["window"].as_array()
        {
            let tail_msg_id = tail["assistantMessageId"]
                .as_str()
                .filter(|s| !s.is_empty());
            let tail_turn_id = tail["turnId"].as_str().filter(|s| !s.is_empty());
            let already_persisted = rows.iter().any(|row| {
                row["role"] == "assistant"
                    && (tail_msg_id.is_some_and(|id| row["id"].as_str() == Some(id))
                        || tail_turn_id.is_some_and(|tid| row["turnId"].as_str() == Some(tid)))
            });
            if already_persisted {
                tail = Value::Null;
            }
        }
        Ok((s.clone(), page, tail))
    }
}
#[test]
fn old_epoch_cannot_borrow_new_history() {
    let k = RunKey {
        ws: "w".into(),
        session: "s".into(),
        epoch: 1,
        expected: Some("c".into()),
    };
    let mut s = json!({"workspaceId":"w","sessionId":"s","followUpEpoch":1,"conversationId":"c"});
    assert!(k.verified(&s).is_some());
    s["followUpEpoch"] = json!(2);
    assert!(k.verified(&s).is_none());
}

#[test]
fn reverify_is_bound_to_the_projected_result_and_epoch() {
    let key = RunKey {
        ws: "w".into(),
        session: "s".into(),
        epoch: 2,
        expected: Some("c".into()),
    };
    let mut s = json!({"workspaceId":"w","sessionId":"s","followUpEpoch":2,"conversationId":"c","resultId":"r","revision":24});
    assert!(key.review(&s, "o").is_none());
    s["reviewRevision"] = json!(3);
    let args = key.review(&s, "o").unwrap();
    assert_eq!(args["expectedVersion"], 3);
    assert_eq!(args["expectedResultId"], "r");
    s["followUpEpoch"] = json!(3);
    assert!(key.review(&s, "o").is_none());
}
