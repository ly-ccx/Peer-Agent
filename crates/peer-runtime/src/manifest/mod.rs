//! The immutable directory travels with the binary. Instance configuration is
//! read independently on each admission and never changes a frozen selection.
mod acp_registry;
pub(crate) mod install_plan;
mod instances;
pub use install_plan::attach_managed_install;
#[cfg(test)]
pub(crate) use instances::{CREDENTIAL_VALUES, ORDINARY_PATHS};
pub use instances::{
    FrozenRuntimeInstance, InstanceStoreError, RuntimeInstanceStore, WorkerOrigin, WorkerStart,
    check_revision, find_enabled, preset,
};

pub(crate) use instances::{
    contains_high_confidence_secret, contains_secret, safe_absolute_path, validate_settings,
};

use peer_protocol::runtime_manifest::RuntimeManifest;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::LazyLock,
};

struct Directory {
    ordered: Vec<RuntimeManifest>,
    index: BTreeMap<String, usize>,
}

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
    "omp",
    "pi",
    "kiro",
    "cursor_agent",
    "custom_acp",
);

pub struct ManifestCatalog;

fn build_catalog() -> Directory {
    let mut manifests: Vec<RuntimeManifest> = MANIFESTS
        .iter()
        .map(|&(id, raw)| {
            let manifest: RuntimeManifest =
                serde_json::from_str(raw).expect("invalid embedded runtime manifest");
            assert_eq!(manifest.id, id);
            assert_eq!(manifest.manifest_version, 1);
            manifest
        })
        .collect();
    let opencode = manifests
        .iter()
        .find(|manifest| manifest.id == "opencode")
        .expect("opencode manifest");
    let unix: Vec<String> = opencode
        .discovery
        .static_dirs_unix
        .iter()
        .filter(|dir| dir.as_str() != "~/.opencode/bin")
        .cloned()
        .collect();
    let windows = opencode.discovery.static_dirs_win.clone();
    let reserved = manifests
        .iter()
        .flat_map(|manifest| manifest.discovery.binary_names.iter().cloned())
        .collect::<BTreeSet<_>>();
    manifests.extend(acp_registry::official_manifests(&reserved, &unix, &windows));
    manifests.sort_by(|left, right| {
        acp_registry::display_rank(&left.id)
            .cmp(&acp_registry::display_rank(&right.id))
            .then_with(|| left.display_name.cmp(&right.display_name))
            .then_with(|| left.id.cmp(&right.id))
    });
    let index = manifests
        .iter()
        .enumerate()
        .map(|(index, manifest)| (manifest.id.clone(), index))
        .collect::<BTreeMap<_, _>>();
    assert_eq!(
        index.len(),
        manifests.len(),
        "duplicate runtime manifest id"
    );
    Directory {
        ordered: manifests,
        index,
    }
}

impl ManifestCatalog {
    fn catalog() -> &'static Directory {
        static CATALOG: LazyLock<Directory> = LazyLock::new(build_catalog);
        &CATALOG
    }

    pub fn get(id: &str) -> Option<&'static RuntimeManifest> {
        let catalog = Self::catalog();
        catalog.index.get(id).map(|index| &catalog.ordered[*index])
    }

    pub fn list() -> impl ExactSizeIterator<Item = &'static RuntimeManifest> {
        Self::catalog().ordered.iter()
    }
}

#[cfg(test)]
mod tests;
