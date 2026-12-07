//! The immutable directory travels with the binary. Instance configuration is
//! read independently on each admission and never changes a frozen selection.
mod instances;
pub use instances::{
    FrozenRuntimeInstance, InstanceStoreError, RuntimeInstanceStore, check_revision, find_enabled,
    preset,
};

pub(crate) use instances::{contains_secret, safe_absolute_path, validate_settings};

use peer_protocol::runtime_manifest::RuntimeManifest;
use std::{collections::BTreeMap, sync::LazyLock};

macro_rules! manifests {
    ($($id:literal),+ $(,)?) => {
        &[$(($id, include_str!(concat!("../../../../packages/runtime-manifest/manifests/", $id, ".json")))),+]
    };
}

const MANIFESTS: &[(&str, &str)] = manifests!(
    "peer",
    "codex",
    "claude_code",
    "opencode",
    "gemini_cli",
    "qwen_code",
    "kimi_cli",
    "pi",
    "kiro",
    "cursor_agent",
    "custom_acp",
);

pub struct ManifestCatalog;

impl ManifestCatalog {
    fn catalog() -> &'static BTreeMap<&'static str, RuntimeManifest> {
        static CATALOG: LazyLock<BTreeMap<&str, RuntimeManifest>> = LazyLock::new(|| {
            MANIFESTS
                .iter()
                .map(|&(id, raw)| {
                    let manifest: RuntimeManifest =
                        serde_json::from_str(raw).expect("invalid embedded runtime manifest");
                    assert_eq!(manifest.id, id);
                    assert_eq!(manifest.manifest_version, 1);
                    (id, manifest)
                })
                .collect()
        });
        &CATALOG
    }

    pub fn get(id: &str) -> Option<&'static RuntimeManifest> {
        Self::catalog().get(id)
    }

    pub fn list() -> impl ExactSizeIterator<Item = &'static RuntimeManifest> {
        Self::catalog().values()
    }
}

#[cfg(test)]
mod tests;
