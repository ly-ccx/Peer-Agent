//! Keep Core-issued editing handles and writer leases private to the worker.
use super::{PeerRpcClient, ResourceEditDraftState, WorkbenchDocumentState};
use peer_contract::params::*;
use peer_contract::wire::FileContent;

pub(crate) enum EditError {
    Core(peer_core_rpc::LocalCoreError),
    Rejected(Option<String>),
    Stale,
}
impl From<peer_core_rpc::LocalCoreError> for EditError {
    fn from(err: peer_core_rpc::LocalCoreError) -> Self {
        Self::Core(err)
    }
}

pub(crate) struct Lease {
    handle: EditHandle,
    writer: EditWriter,
    revision: u64,
}

macro_rules! edit {
    ($envelope:ident, $request:expr) => {
        $envelope {
            sender_id: "nsh-workbench".into(),
            sender_role: "main".into(),
            request: $request,
        }
    };
}
impl PeerRpcClient {
    pub(crate) async fn document(
        &self,
        ws: &str,
        path: &str,
        token: Option<&str>,
    ) -> Result<FileContent, EditError> {
        let content = self
            .call::<peer_contract::registry::FileRead>(&FileReadParams::Document(DocumentLookup {
                sender_id: "nsh-workbench".into(),
                document_reference: FileReference {
                    workspace_link: None,
                    workspace_id: ws.into(),
                    kind: "file".into(),
                    path: path.into(),
                },
                preview_token: token.map(str::to_owned),
            }))
            .await?;
        if content.ok == Some(true) {
            Ok(content)
        } else {
            Err(EditError::Rejected(content.status))
        }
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
        let obs = read.observation.ok_or(EditError::Stale)?;
        if obs.content_version.as_ref() != Some(&doc.base_version)
            || read.content.as_ref() != Some(&doc.content)
        {
            return Err(EditError::Stale);
        }
        let observed = Observation {
            resource_id: obs.resource_id.ok_or(EditError::Stale)?,
            content_version: obs.content_version.ok_or(EditError::Stale)?,
        };
        let source = EditSource {
            kind: "document".into(),
            reference: EditReference {
                workspace_id: ws.into(),
                path: doc.path.clone(),
                expected_observation: observed.clone(),
            },
            observed,
        };
        let req = EditOpenRequest {
            request_id: format!(
                "open-{}",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_err(|_| EditError::Stale)?
                    .as_nanos()
            ),
            source,
        };
        let opened = self
            .call::<peer_contract::registry::ResourceEditOpen>(&edit!(ResourceEditOpenParams, req))
            .await?;
        if !opened.ok {
            return Err(EditError::Rejected(opened.code));
        }
        let handle = opened.handle.ok_or(EditError::Stale)?;
        let draft = opened.draft.ok_or(EditError::Stale)?;
        let mut state =
            ResourceEditDraftState::open(&draft.id, ws, &doc.path, &doc.base_version, &doc.content);
        state.revision = draft.revision;
        if let Some(text) = draft.text {
            state.dirty = text != doc.content;
            state.draft_text = text;
        }
        let acquired = self
            .call::<peer_contract::registry::ResourceEditAcquire>(&edit!(
                ResourceEditAcquireParams,
                EditAcquireRequest {
                    handle: handle.clone()
                }
            ))
            .await;
        let writer = match acquired {
            Ok(v) if v.ok => v.writer,
            Ok(v) => {
                let _ = self
                    .call::<peer_contract::registry::ResourceEditClose>(&edit!(
                        ResourceEditCloseParams,
                        EditCloseRequest { handle }
                    ))
                    .await;
                return Err(EditError::Rejected(v.code));
            }
            Err(e) => {
                let _ = self
                    .call::<peer_contract::registry::ResourceEditClose>(&edit!(
                        ResourceEditCloseParams,
                        EditCloseRequest { handle }
                    ))
                    .await;
                return Err(EditError::Core(e));
            }
        }
        .ok_or(EditError::Stale)?;
        Ok((
            Lease {
                handle,
                writer,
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
        let handle = self.handle.clone();
        let writer = self.writer.clone();
        let revision = self.revision;
        if let Some(text) = text {
            let saved = rpc
                .call::<peer_contract::registry::ResourceEditSave>(&edit!(
                    ResourceEditSaveParams,
                    EditSaveRequest {
                        handle,
                        writer,
                        revision,
                        text: text.into()
                    }
                ))
                .await?;
            if !saved.ok {
                return Err(EditError::Rejected(saved.code));
            }
            self.revision = saved.saved.ok_or(EditError::Stale)?.revision;
        } else if let Some(id) = operation {
            let sub = rpc
                .call::<peer_contract::registry::ResourceEditSubmit>(&edit!(
                    ResourceEditSubmitParams,
                    EditSubmitRequest {
                        handle,
                        writer,
                        revision,
                        request_id: id.into()
                    }
                ))
                .await?;
            if !sub.ok {
                return Err(EditError::Rejected(sub.code));
            }
        } else {
            let disc = rpc
                .call::<peer_contract::registry::ResourceEditDiscard>(&edit!(
                    ResourceEditDiscardParams,
                    EditDiscardRequest {
                        handle,
                        writer,
                        revision
                    }
                ))
                .await?;
            if !disc.ok {
                return Err(EditError::Rejected(disc.code));
            }
        }
        Ok(self.revision)
    }
}
