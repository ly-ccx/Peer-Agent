//! Old-client fixture setup for the existing mixed-version regressions.
//! These endpoints must never be available to the production NSH shell.
use super::*;
impl PeerRpcClient {
    /// Lists all configured LLM provider channel groups including empty channels (`classic.llm.providers.groups`).
    pub async fn llm_providers_groups(
        &self,
    ) -> Result<Vec<peer_contract::responses::Provider>, LocalCoreError> {
        self.call::<peer_contract::registry::ClassicLlmProvidersGroups>(
            &peer_contract::wire::Empty {},
        )
        .await
    }

    /// Adds an LLM provider (`classic.llm.providers.add`).
    pub async fn llm_provider_add(
        &self,
        payload: Value,
    ) -> Result<peer_contract::responses::Provider, LocalCoreError> {
        self.checked_request::<peer_contract::registry::ClassicLlmProvidersAdd>(payload)
            .await
    }

    /// Adds a model to an existing provider channel group (`classic.llm.providers.add_model`).
    pub async fn llm_provider_add_model(
        &self,
        group_id: &str,
        patch: Value,
    ) -> Result<Vec<peer_contract::responses::Provider>, LocalCoreError> {
        self.checked_request::<peer_contract::registry::ClassicLlmProvidersAddModel>(
            json!({ "groupId": group_id, "patch": patch }),
        )
        .await
    }

    /// Removes a single LLM model entry (`classic.llm.providers.remove`).
    pub async fn llm_provider_remove(
        &self,
        provider_id: &str,
    ) -> Result<Vec<peer_contract::responses::Provider>, LocalCoreError> {
        self.call::<peer_contract::registry::ClassicLlmProvidersRemove>(
            &peer_contract::params::ClassicLlmProvidersRemoveParams {
                id: Some(provider_id.to_owned()),
            },
        )
        .await
    }
}
