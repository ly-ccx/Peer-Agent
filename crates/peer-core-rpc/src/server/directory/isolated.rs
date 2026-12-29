//! Private test roots only. There is intentionally no way to attach a
//! fixture to an existing engine, data home, directory or vault.
use super::*;
use serde_json::json;
use std::{
    fs,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

#[derive(Default)]
pub(super) struct Control {
    pub(super) revoked: AtomicBool,
    pub(super) occupied: AtomicBool,
    pub(super) epoch: AtomicU64,
}
struct PrivateRoot {
    root: tempfile::TempDir,
    control: Arc<Control>,
}
impl WriteScope for PrivateRoot {
    fn home(&self) -> &Path {
        self.root.path()
    }
    fn authority(&self, _: Uuid) -> Result<u64, Reason> {
        if self.control.revoked.load(Ordering::SeqCst) {
            Err(Reason::Denied)
        } else {
            Ok(self.control.epoch.load(Ordering::SeqCst))
        }
    }
    fn empty_vault(&self) -> bool {
        !self.control.occupied.load(Ordering::SeqCst)
    }
}
pub(super) fn owner(doc: &Value) -> (Owner, Arc<Control>) {
    let root = tempfile::tempdir().unwrap();
    let control = Arc::new(Control::default());
    fs::write(root.path().join("llm-providers.json"), doc.to_string()).unwrap();
    let revision = ModelConfigStore::new(root.path())
        .read_existing()
        .unwrap()
        .source_revision;
    (
        Owner {
            revision,
            access: Box::new(PrivateRoot {
                root,
                control: control.clone(),
            }),
            sessions: HashMap::new(),
            frozen: false,
        },
        control,
    )
}

pub(super) fn models(same_group_id: bool) -> Value {
    if same_group_id {
        json!({"version":2,
        "channels":(["N","X"].map(|k|json!({"id":k,"provider":"openai","channelId":"openai-compatible","name":k,"baseUrl":"https://example.invalid/v1","authMethod":"api_key"}))),
        "models":[{"id":"N","groupId":"N","model":"n","isDefault":true,"enabled":true},
        {"id":"X","groupId":"X","model":"x","isDefault":false,"enabled":true}]})
    } else {
        json!({"version":2,"channels":[{"id":"g","name":"A","channelId":"openai-compatible","provider":"openai","authMethod":"api_key","baseUrl":"https://a.invalid/v1"}],"models":[{"id":"m","groupId":"g","model":"m","isDefault":true,"enabled":true}]})
    }
}

/// The two fixed, credential-free fixture shapes shared with joint_host.
#[cfg(feature = "test-fixtures")]
pub fn isolated_model_edits(
    same_group_id: bool,
) -> (Arc<crate::server::CoreEngine>, std::path::PathBuf) {
    use crate::server::{CoreEngine, CoreServerConfig};
    let (directory, _) = owner(&models(same_group_id));
    let root = directory.access.home().to_owned();
    let engine = CoreEngine::new(
        CoreServerConfig::new("test", root.clone()),
        CancellationToken::new(),
        None,
    )
    .unwrap();
    *engine.directory.0.lock().unwrap() = Some(directory);
    (engine, root)
}
