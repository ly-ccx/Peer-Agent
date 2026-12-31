use super::{ACCOUNT_EPOCH, Ordering};
use peer_protocol::runtime_manifest::RuntimeInstanceConfig;
use peer_store::usage_queries::canonical_runtime;
use std::path::{Path, PathBuf};

// Only engines admitted by the runtime directory may trigger a quota read.
// A leftover data directory (or a login) is not an installed engine.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(super) struct QuotaScope {
    home: PathBuf,
    revision: u64,
    pub(super) epoch: u64,
    pub(super) engines: std::collections::BTreeSet<String>,
}

impl QuotaScope {
    pub(super) async fn read(home: &Path) -> Result<Self, &'static str> {
        let home = home.to_owned();
        tokio::task::spawn_blocking(move || {
            let epoch = ACCOUNT_EPOCH.load(Ordering::Acquire);
            let snapshot = crate::manifest::RuntimeInstanceStore::new(&home)
                .list()
                .map_err(|_| "runtime_directory_unavailable")?;
            let discovered = crate::harness::discovered_instances(&snapshot);
            Ok(Self {
                home,
                revision: snapshot.revision,
                epoch,
                engines: enabled_engines(&snapshot.instances, &discovered),
            })
        })
        .await
        .map_err(|_| "runtime_directory_unavailable")?
    }
}

fn enabled_engines(
    configured: &[RuntimeInstanceConfig],
    discovered: &[RuntimeInstanceConfig],
) -> std::collections::BTreeSet<String> {
    // A disabled explicit instance must not be re-enabled by CLI discovery.
    let additional = discovered.iter().filter(|candidate| {
        !configured.iter().any(|row| {
            canonical_runtime(&row.settings.manifest_id)
                == canonical_runtime(&candidate.settings.manifest_id)
        })
    });
    configured
        .iter()
        .chain(additional)
        .filter(|row| row.settings.enabled)
        .map(|row| canonical_runtime(&row.settings.manifest_id).to_owned())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::{ManifestCatalog, RuntimeInstanceStore, preset};
    use serde_json::json;

    #[test]
    fn only_enabled_or_discovered_engines_are_eligible_for_quota_reads() {
        let claude = preset(ManifestCatalog::get("claude_code").unwrap());
        let mut disabled = claude.clone();
        disabled.settings.enabled = false;
        disabled.settings.instance_id = "custom".into();
        let discovered = std::slice::from_ref(&claude);
        assert!(enabled_engines(&[], &[]).is_empty());
        assert!(enabled_engines(&[], discovered).contains("claude_code"));
        assert!(enabled_engines(std::slice::from_ref(&disabled), discovered).is_empty());
        assert_eq!(
            enabled_engines(&[disabled, claude.clone()], discovered).len(),
            1
        );
    }

    #[tokio::test]
    async fn empty_runtime_inventory_is_explicit_and_home_scoped() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path();
        let other = tempfile::tempdir().unwrap();
        let mut catalog = RuntimeInstanceStore::new(home).list().unwrap();
        catalog.dismissed_manifests = ManifestCatalog::list()
            .filter(|m| !m.discovery.binary_names.is_empty())
            .map(|m| m.id.clone())
            .collect();
        let write =
            |dir: &Path, data: &peer_protocol::runtime_manifest::RuntimeInstanceStoreSnapshot| {
                std::fs::write(
                    dir.join("runtime-instances.json"),
                    serde_json::to_vec(data).unwrap(),
                )
                .unwrap();
            };
        write(home, &catalog);
        write(other.path(), &catalog);
        let empty = QuotaScope::read(home).await.unwrap();
        assert_ne!(empty, QuotaScope::read(other.path()).await.unwrap());
        let read = |refresh_runtime| async move {
            let query = crate::usage_snapshot::Query {
                refresh_runtime,
                include_local_ledger: Some(false),
                ..Default::default()
            };
            json!(
                crate::usage_snapshot::snapshot(home, query, &crate::CancellationToken::new())
                    .await
                    .unwrap()
            )
        };
        assert!(read(false).await.get("quotaChannels").is_none());
        assert_eq!(read(true).await["quotaChannels"], json!([]));
        catalog.revision += 1;
        catalog.dismissed_manifests.retain(|id| id != "claude_code");
        catalog
            .instances
            .push(preset(ManifestCatalog::get("claude_code").unwrap()));
        write(home, &catalog);
        let enabled = QuotaScope::read(home).await.unwrap();
        assert_ne!(empty, enabled);
        assert!(enabled.engines.contains("claude_code"));
        catalog.revision += 1;
        catalog.instances.last_mut().unwrap().settings.enabled = false;
        write(home, &catalog);
        assert!(
            !QuotaScope::read(home)
                .await
                .unwrap()
                .engines
                .contains("claude_code")
        );
        assert_eq!(read(true).await["quotaChannels"], json!([]));
        std::fs::write(home.join("runtime-instances.json"), "invalid").unwrap();
        assert!(QuotaScope::read(home).await.is_err());
    }
}
