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
    ) -> Result<(Value, Value, Value), &'static str> {
        let (rpc, worker) = self.read_client.get().ok_or("尚未连接")?;
        let rpc = rpc.clone();
        worker
            .spawn(async move { key.load(&rpc, before, tail_only).await })
            .await
            .map_err(|_| "读取中断")?
    }
    pub(crate) async fn task_patch(&self, request: Value) -> Option<Value> {
        let (rpc, worker) = self.read_client.get()?;
        let rpc = rpc.clone();
        worker
            .spawn(async move {
                let method = if request["fromRef"].is_string() {
                    "git.diff_range"
                } else {
                    "git.diff"
                };
                rpc.inner().request(method, request).await.ok()
            })
            .await
            .ok()?
    }
}
