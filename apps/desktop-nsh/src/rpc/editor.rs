//! Keep Core-issued editing handles and writer leases private to the worker.
use super::{PeerRpcClient, ResourceEditDraftState, WorkbenchDocumentState};
use serde_json::{Value, json};

pub(crate) struct Lease {
    handle: Value,
    writer: Value,
    revision: u64,
}
impl PeerRpcClient {
    async fn edit_request(&self, method: &str, request: Value) -> Option<Value> {
        self.inner
            .request(
                method,
                json!({"senderId":"nsh-workbench","senderRole":"main","request":request}),
            )
            .await
            .ok()
            .filter(|v: &Value| v["ok"] == true)
    }
    pub(crate) async fn document(
        &self,
        ws: &str,
        path: &str,
        token: Option<&str>,
    ) -> Option<Value> {
        self.inner.request("file.read",json!({"senderId":"nsh-workbench","documentReference":{"workspaceId":ws,"kind":"file","path":path},"previewToken":token})).await.ok().filter(|v:&Value|v["ok"]==true)
    }
    pub(crate) async fn open_editor(
        &self,
        ws: &str,
        doc: &WorkbenchDocumentState,
    ) -> Option<(Lease, ResourceEditDraftState)> {
        if doc.is_external_readonly {
            return None;
        }
        let read = self.document(ws, &doc.path, None).await?;
        let obs = &read["observation"];
        if obs["contentVersion"] != doc.base_version
            || read["content"] != doc.content
            || !obs["resourceId"].is_string()
        {
            return None;
        }
        let observed =
            json!({"resourceId":obs["resourceId"],"contentVersion":obs["contentVersion"]});
        let source = json!({"kind":"document","reference":{"workspaceId":ws,"path":doc.path,"expectedObservation":observed},"observed":observed});
        let opened=self.edit_request("resource_edit.open",json!({"requestId":format!("open-{}",std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos()),"source":source})).await?;
        let handle = opened["handle"].clone();
        let draft = &opened["draft"];
        let mut state = ResourceEditDraftState::open(
            draft["id"].as_str()?,
            ws,
            &doc.path,
            &doc.base_version,
            &doc.content,
        );
        state.revision = draft["revision"].as_u64()?;
        if let Some(text) = draft["text"].as_str() {
            state.draft_text = text.into();
            state.dirty = text != doc.content;
        }
        let Some(acquired) = self
            .edit_request("resource_edit.acquire", json!({"handle":handle}))
            .await
        else {
            self.edit_request("resource_edit.close", json!({"handle":handle}))
                .await;
            return None;
        };
        Some((
            Lease {
                handle,
                writer: acquired["writer"].clone(),
                revision: state.revision,
            },
            state,
        ))
    }
}
impl Lease {
    pub(crate) async fn apply(
        &mut self,
        rpc: &PeerRpcClient,
        text: Option<&str>,
        operation: Option<&str>,
    ) -> Option<u64> {
        let mut request =
            json!({"handle":self.handle,"writer":self.writer,"revision":self.revision});
        if let Some(text) = text {
            request["text"] = json!(text);
            let saved = rpc.edit_request("resource_edit.save", request).await?;
            self.revision = saved["saved"]["revision"].as_u64()?;
        } else if let Some(id) = operation {
            request["requestId"] = json!(id);
            rpc.edit_request("resource_edit.submit", request).await?;
        } else {
            rpc.edit_request("resource_edit.discard", request).await?;
        }
        Some(self.revision)
    }
}
