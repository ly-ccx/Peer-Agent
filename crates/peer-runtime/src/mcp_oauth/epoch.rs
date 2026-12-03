//! Execution-local credential lineage. Only the OAuth publication owner advances it.
use peer_protocol::SessionExecutionIdentity;
use peer_store::{McpCredentialBinding, McpCredentialStore, McpRegistryStore};
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

#[derive(Clone)]
pub(crate) struct CredentialEpoch(Arc<Inner>);
struct Inner {
    home: PathBuf,
    execution: String,
    registry: String,
    initial: String,
    current: Mutex<String>,
}
impl CredentialEpoch {
    pub(crate) fn open(
        home: &Path,
        execution: &SessionExecutionIdentity,
        registry: &str,
    ) -> Result<Self, &'static str> {
        Self::open_principal(home, execution, registry)
    }
    pub(crate) fn open_conversation(
        home: &Path,
        execution: &peer_protocol::ConversationExecutionIdentity,
        registry: &str,
    ) -> Result<Self, &'static str> {
        Self::open_principal(home, execution, registry)
    }
    fn open_principal(
        home: &Path,
        execution: &impl crate::live_execution::LiveExecutionIdentity,
        registry: &str,
    ) -> Result<Self, &'static str> {
        let execution = execution
            .registry_key()
            .map_err(|_| "execution_identity_invalid")?;
        let revision = McpCredentialStore::new(home)
            .revision()
            .map_err(|e| e.code())?;
        Ok(Self(Arc::new(Inner {
            home: home.into(),
            execution,
            registry: registry.into(),
            initial: revision.clone(),
            current: Mutex::new(revision),
        })))
    }
    pub(crate) fn check(&self) -> Result<(), &'static str> {
        let current = self
            .0
            .current
            .lock()
            .map_err(|_| "mcp_credential_changed")?;
        if McpCredentialStore::new(&self.0.home)
            .revision()
            .map_err(|e| e.code())?
            != *current
        {
            return Err("mcp_credential_changed");
        }
        self.check_registry()
    }

    fn check_registry(&self) -> Result<(), &'static str> {
        if McpRegistryStore::new(&self.0.home)
            .read()
            .map_err(|e| e.code())?
            .source_revision
            != self.0.registry
        {
            return Err("native_capability_inventory_changed");
        }
        Ok(())
    }
    pub(crate) fn normalized(
        &self,
        execution: &SessionExecutionIdentity,
    ) -> Result<Option<String>, &'static str> {
        if crate::live_execution::LiveExecutionIdentity::registry_key(execution)
            .ok()
            .as_ref()
            != Some(&self.0.execution)
        {
            return Ok(None);
        }
        self.check()?;
        Ok(Some(self.0.initial.clone()))
    }
    pub(crate) fn normalized_conversation(
        &self,
        execution: &peer_protocol::ConversationExecutionIdentity,
    ) -> Result<Option<String>, &'static str> {
        if crate::live_execution::LiveExecutionIdentity::registry_key(execution)
            .ok()
            .as_ref()
            != Some(&self.0.execution)
        {
            return Ok(None);
        }
        self.check()?;
        Ok(Some(self.0.initial.clone()))
    }
    pub(crate) fn binding(
        &self,
        config: &Value,
    ) -> Result<Option<McpCredentialBinding>, &'static str> {
        self.check()?;
        let binding = crate::mcp_auth::binding(&self.0.home, config)?;
        if let Some(binding) = &binding {
            let current = self
                .0
                .current
                .lock()
                .map_err(|_| "mcp_credential_changed")?;
            if binding.revision != *current {
                return Err("mcp_credential_changed");
            }
        }
        self.check()?;
        Ok(binding)
    }
    // Private to the parent OAuth Module: Providers cannot assert a publication.
    pub(super) fn published(
        &self,
        previous: &str,
        binding: &McpCredentialBinding,
    ) -> Result<(), &'static str> {
        let mut current = self
            .0
            .current
            .lock()
            .map_err(|_| "mcp_credential_changed")?;
        if *current != previous {
            return Err("mcp_credential_changed");
        }
        McpCredentialStore::new(&self.0.home)
            .check(binding)
            .map_err(|_| "mcp_credential_changed")?;
        self.check_registry()?;
        *current = binding.revision.clone();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn active_epoch_rejects_independent_registry_and_credential_publications() {
        let root = tempfile::tempdir().unwrap();
        let identity = peer_protocol::ConversationExecutionIdentity {
            conversation_id: "c".into(),
            stream_id: "s".into(),
        };
        use sha2::{Digest, Sha256};
        let vault_key = format!(
            "mcp/{:x}/{}",
            Sha256::digest(b"mcp-cred:new"),
            uuid::Uuid::new_v4()
        );
        for (file, replacement, code) in [
            (
                "mcp-registry.json",
                serde_json::json!({"version":1,"servers":[{"id":"new","transport":"sse","tools":[{"name":"read","inputSchema":{}}]}]}),
                "native_capability_inventory_changed",
            ),
            (
                "mcp-credentials.json",
                serde_json::json!({"version":2,"credentials":[{"id":"new","kind":"oauth2","credentialRef":"mcp-cred:new","vaultKey":vault_key,"oauth":{"tokenStatus":"available"}}]}),
                "mcp_credential_changed",
            ),
        ] {
            let registry = McpRegistryStore::new(root.path())
                .read()
                .unwrap()
                .source_revision;
            let epoch =
                CredentialEpoch::open_conversation(root.path(), &identity, &registry).unwrap();
            epoch.check().unwrap();
            let staged = root.path().join("next");
            std::fs::write(&staged, replacement.to_string()).unwrap();
            let installed = root.path().join(file);
            #[cfg(feature = "test-fixtures")]
            {
                // Epoch checks credentials first. For a registry rotation, arm the
                // second sample at the credential boundary.
                if file == "mcp-registry.json" {
                    McpRegistryStore::fixture_on_next_authority_read(move |domain| {
                        assert_eq!(domain, "mcp_credentials");
                        McpRegistryStore::fixture_on_next_authority_read(move |domain| {
                            assert_eq!(domain, "mcp_inventory");
                            std::fs::rename(staged, installed).unwrap();
                        });
                    });
                } else {
                    McpRegistryStore::fixture_on_next_authority_read(move |domain| {
                        assert_eq!(domain, "mcp_credentials");
                        std::fs::rename(staged, installed).unwrap();
                    });
                }
            }
            #[cfg(not(feature = "test-fixtures"))]
            std::fs::rename(staged, installed).unwrap();
            assert_eq!(epoch.check(), Err(code));
            assert_eq!(epoch.normalized_conversation(&identity), Err(code));
        }
    }

    #[test]
    fn ordinary_epoch_never_normalizes_as_goal_or_another_stream() {
        let root = tempfile::tempdir().unwrap();
        let ordinary = peer_protocol::ConversationExecutionIdentity {
            conversation_id: "c".into(),
            stream_id: "stream".into(),
        };
        let registry = McpRegistryStore::new(root.path())
            .read()
            .unwrap()
            .source_revision;
        let epoch = CredentialEpoch::open_conversation(root.path(), &ordinary, &registry).unwrap();
        assert!(epoch.normalized_conversation(&ordinary).unwrap().is_some());
        let other = peer_protocol::ConversationExecutionIdentity {
            stream_id: "other".into(),
            ..ordinary.clone()
        };
        assert!(epoch.normalized_conversation(&other).unwrap().is_none());
        let goal = peer_protocol::normalize_session_execution_identity(&serde_json::json!({"planId":"p","sessionId":"s","executionEpoch":"epoch","generation":"generation","goalRevision":2})).unwrap();
        assert!(epoch.normalized(&goal).unwrap().is_none());
        let goal_epoch = CredentialEpoch::open(root.path(), &goal, &registry).unwrap();
        assert!(goal_epoch.normalized(&goal).unwrap().is_some());
        assert!(
            goal_epoch
                .normalized_conversation(&ordinary)
                .unwrap()
                .is_none()
        );
    }
}
