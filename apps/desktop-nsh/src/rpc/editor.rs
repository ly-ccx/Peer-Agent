//! Keep Core-issued editing handles and writer leases private to the worker.
use super::{PeerRpcClient, ResourceEditDraftState, WorkbenchDocumentState};
use peer_core_rpc::LocalCoreError;
use serde_json::{Value, json};

pub(crate) struct Lease {
    handle: Value,
    writer: Value,
    revision: u64,
}
pub(crate) enum EditError {
    Core(LocalCoreError),
    Rejected(Value),
    Stale,
}

fn receipt(response: Result<Value, LocalCoreError>) -> Result<Value, EditError> {
    match response {
        Ok(value) if value["ok"] == true => Ok(value),
        Ok(value) => Err(EditError::Rejected(value)),
        Err(error) => Err(EditError::Core(error)),
    }
}

impl PeerRpcClient {
    async fn edit_request(&self, method: &str, request: Value) -> Result<Value, EditError> {
        receipt(
            self.inner
                .request(
                    method,
                    json!({"senderId":"nsh-workbench","senderRole":"main","request":request}),
                )
                .await,
        )
    }
    pub(crate) async fn document(
        &self,
        ws: &str,
        path: &str,
        token: Option<&str>,
    ) -> Result<Value, EditError> {
        receipt(self.inner.request("file.read",json!({"senderId":"nsh-workbench","documentReference":{"workspaceId":ws,"kind":"file","path":path},"previewToken":token})).await)
    }
    pub(crate) async fn open_editor(
        &self,
        ws: &str,
        doc: &WorkbenchDocumentState,
    ) -> Result<(Lease, ResourceEditDraftState), EditError> {
        if doc.is_external_readonly {
            return Err(EditError::Stale);
        }
        let read = self.document(ws, &doc.path, None).await?;
        let obs = &read["observation"];
        if obs["contentVersion"] != doc.base_version
            || read["content"] != doc.content
            || !obs["resourceId"].is_string()
        {
            return Err(EditError::Stale);
        }
        let observed =
            json!({"resourceId":obs["resourceId"],"contentVersion":obs["contentVersion"]});
        let source = json!({"kind":"document","reference":{"workspaceId":ws,"path":doc.path,"expectedObservation":observed},"observed":observed});
        let opened=self.edit_request("resource_edit.open",json!({"requestId":format!("open-{}",std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_err(|_| EditError::Stale)?.as_nanos()),"source":source})).await?;
        let handle = opened["handle"].clone();
        let draft = &opened["draft"];
        let mut state = ResourceEditDraftState::open(
            draft["id"].as_str().ok_or(EditError::Stale)?,
            ws,
            &doc.path,
            &doc.base_version,
            &doc.content,
        );
        state.revision = draft["revision"].as_u64().ok_or(EditError::Stale)?;
        if let Some(text) = draft["text"].as_str() {
            state.draft_text = text.into();
            state.dirty = text != doc.content;
        }
        let acquired = match self
            .edit_request("resource_edit.acquire", json!({"handle":handle}))
            .await
        {
            Ok(v) => v,
            Err(reason) => {
                let _ = self
                    .edit_request("resource_edit.close", json!({"handle":handle}))
                    .await;
                return Err(reason);
            }
        };
        Ok((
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
    ) -> Result<u64, EditError> {
        let mut request =
            json!({"handle":self.handle,"writer":self.writer,"revision":self.revision});
        if let Some(text) = text {
            request["text"] = json!(text);
            let saved = rpc.edit_request("resource_edit.save", request).await?;
            self.revision = saved["saved"]["revision"]
                .as_u64()
                .ok_or(EditError::Stale)?;
        } else if let Some(id) = operation {
            request["requestId"] = json!(id);
            rpc.edit_request("resource_edit.submit", request).await?;
        } else {
            rpc.edit_request("resource_edit.discard", request).await?;
        }
        Ok(self.revision)
    }
}
