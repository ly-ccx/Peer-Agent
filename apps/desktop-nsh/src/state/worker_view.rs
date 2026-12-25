//! Reads are scoped by identities frozen in the Matter projection. There is
//! deliberately no fallback to the current editor or most recent chat.
use super::RuntimeBridge;
use serde_json::Value;

impl RuntimeBridge {
    pub(crate) async fn worker_window(
        &self,
        key: crate::rpc::worker_conversation::RunKey,
        before: Option<String>,
        tail_only: bool,
    ) -> Result<(Value, Value, Value, Option<String>), String> {
        let (rpc, worker) = self
            .read_client
            .get()
            .ok_or_else(|| "尚未连接".to_owned())?;
        let rpc = rpc.clone();
        let (s, page, tail, live_warning) = worker
            .spawn(async move { key.load_typed(&rpc, before, tail_only).await })
            .await
            .map_err(|_| "读取中断".to_owned())??;
        Ok((
            serde_json::to_value(s).unwrap_or(Value::Null),
            page.and_then(|p| serde_json::to_value(p).ok())
                .unwrap_or(Value::Null),
            tail.and_then(|t| serde_json::to_value(t).ok())
                .unwrap_or(Value::Null),
            live_warning,
        ))
    }

    pub(crate) async fn worker_tail_only(
        &self,
        key: crate::rpc::worker_conversation::RunKey,
        cid: String,
    ) -> Result<Value, String> {
        let (rpc, worker) = self
            .read_client
            .get()
            .ok_or_else(|| "尚未连接".to_owned())?;
        let rpc = rpc.clone();
        let tail = worker
            .spawn(async move { key.load_tail_only(&rpc, &cid).await })
            .await
            .map_err(|_| "读取中断".to_owned())??;
        Ok(tail
            .and_then(|t| serde_json::to_value(t).ok())
            .unwrap_or(Value::Null))
    }
    pub(crate) async fn task_patch(&self, request: Value) -> Option<Value> {
        let (rpc, worker) = self.read_client.get()?;
        let rpc = rpc.clone();
        worker
            .spawn(async move {
                if request["fromRef"].is_string() {
                    let req = serde_json::from_value::<peer_contract::params::GitDiffRangeParams>(
                        request,
                    )
                    .ok()?;
                    rpc.call::<peer_contract::registry::GitDiffRange>(&req)
                        .await
                        .ok()
                        .and_then(|v| serde_json::to_value(v).ok())
                } else {
                    let req =
                        serde_json::from_value::<peer_contract::params::GitDiffParams>(request)
                            .ok()?;
                    rpc.call::<peer_contract::registry::GitDiff>(&req)
                        .await
                        .ok()
                        .and_then(|v| serde_json::to_value(v).ok())
                }
            })
            .await
            .ok()?
    }
}
