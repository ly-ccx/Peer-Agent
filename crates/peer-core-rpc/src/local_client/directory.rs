//! One request per call, pinned to the caller's original transport generation.
use super::{LocalCoreClient, LocalCoreError, active_connection, send_request_on_connection};
use peer_contract::{
    RpcEndpoint,
    directory::*,
    registry::{MutateDirectory, ReadDirectory},
};
use peer_runtime::CancellationToken;

impl LocalCoreClient {
    pub async fn read_directory(&self, generation: u64) -> Result<DirectoryView, LocalCoreError> {
        self.directory_request::<ReadDirectory>(
            generation,
            &DirectoryRead {
                version: Version::V1,
            },
            CancellationToken::new(),
        )
        .await
    }
    pub async fn mutate_directory(
        &self,
        generation: u64,
        input: &DirectoryMutation,
        cancel: CancellationToken,
    ) -> Result<DirectoryResult, LocalCoreError> {
        self.directory_request::<MutateDirectory>(generation, input, cancel)
            .await
    }
    async fn directory_request<E: RpcEndpoint>(
        &self,
        generation: u64,
        input: &E::Request,
        cancel: CancellationToken,
    ) -> Result<E::Response, LocalCoreError> {
        let conn = active_connection(&self.inner)?;
        if generation != conn.generation || cancel.is_cancelled() {
            return Err(LocalCoreError::Cancelled);
        }
        let invalid = |_| LocalCoreError::Protocol {
            message: "Invalid directory message".into(),
        };
        let value = send_request_on_connection(
            &self.inner,
            &conn,
            E::METHOD,
            serde_json::to_value(input).map_err(invalid)?,
            self.inner.config.request_timeout,
            cancel,
            false,
        )
        .await?;
        if conn.conn_cancel.is_cancelled()
            || active_connection(&self.inner)?.generation != generation
        {
            return Err(LocalCoreError::Disconnected {
                reason: "Directory connection changed".into(),
            });
        }
        serde_json::from_value(value).map_err(invalid)
    }
}
