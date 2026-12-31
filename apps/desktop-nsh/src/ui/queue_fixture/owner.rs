//! Internal Actor and holder tests. The real daemon owns the new root for
//! the entire test. UI projection uses a separate in-memory test transport.
use super::*;
use peer_contract::worker_delivery::{QueueListRequest, QueueListResponse};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

pub(crate) struct QueueOwner {
    _parent: tempfile::TempDir,
    pub root: std::path::PathBuf,
    pub logical: String,
    pub registration: String,
    pub workspace: String,
    access: crate::rpc::WorkspaceAccessLevel,
    revision: u64,
    pub(super) worker: tokio::runtime::Handle,
    shutdown: Option<Box<dyn FnOnce()>>,
}

impl QueueOwner {
    #[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
    pub fn new(workspace: &str, conversation: &str) -> Self {
        Self::start(Some((workspace, conversation)))
    }
    pub fn global() -> Self {
        Self::start(None)
    }

    fn start(bot: Option<(&str, &str)>) -> Self {
        let parent = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(parent.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let root = parent.path().join("q");
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let (tx, rx) = tokio::sync::oneshot::channel();
        // Infer the daemon's existing token type without a new dependency.
        fn pair<T: Default + Clone>() -> (T, T) {
            let value = T::default();
            (value.clone(), value)
        }
        let (cancel, stop) = pair();
        let serving = rt.spawn(peer_core_rpc::serve_daemon(
            CoreServerConfig::new(env!("CARGO_PKG_VERSION"), root.clone()),
            Default::default(),
            cancel,
            Some(Box::new(move |d| tx.send(d.pid).unwrap())),
        ));
        let pid = rt.block_on(async {
            tokio::time::timeout(Duration::from_secs(5), rx)
                .await
                .unwrap()
                .unwrap()
        });
        assert_eq!(pid, std::process::id());
        let worker = rt.handle().clone();
        let shutdown = Box::new(move || {
            stop.cancel();
            rt.block_on(serving).unwrap().unwrap();
        });
        let profile = if let Some((workspace, conversation)) = bot {
            BotProfileStore::new(&root)
                .create(&CreateBotProfile {
                    workspace_id: workspace,
                    display_name: "大皮",
                    managed: false,
                    agent_conversation_id: conversation,
                    avatar_salt: "",
                })
                .unwrap()
                .0
        } else {
            peer_project_agent::NativeProjectHost::new(&root, "headless", None)
                .unwrap()
                .ensure_global_bot()
                .unwrap()
                .profile
        };
        let workspace = profile.workspace_id.as_str();
        let registration = profile.registration_id.unwrap();
        let logical = peer_store::matter::v10::actor_for(&root)
            .unwrap()
            .with_kernel(true, |k| k.register_bot(workspace, &registration))
            .unwrap();
        let policies = peer_store::PolicyStore::new(&root);
        let at = "2026-12-28T00:00:00Z";
        policies
            .initialize(
                serde_json::from_value(serde_json::json!("ask_before_local")).unwrap(),
                at,
                None,
            )
            .unwrap();
        let policy = policies.read_or_register(workspace, at).unwrap();
        Self {
            _parent: parent,
            root,
            logical,
            registration,
            workspace: workspace.into(),
            access: crate::rpc::WorkspaceAccessLevel::from_api_str(policy.access_level.as_str()),
            revision: policy.revision,
            worker,
            shutdown: Some(shutdown),
        }
    }

    pub fn mount(&self, s: &mut crate::state::RuntimeSnapshot) {
        let ws = &self.workspace;
        let bot = s.bots.iter_mut().find(|b| b.workspace_id == *ws).unwrap();
        bot.profile.registration_id = Some(self.registration.clone());
        bot.logical_conversation_id = self.logical.clone();
        s.conversations.get_mut(ws).unwrap().logical_conversation_id = self.logical.clone();
        s.access_policies.insert(ws.clone(), self.access);
        s.access_revisions.insert(ws.clone(), self.revision);
        assert!(s.capture_input_source(ws).is_some());
    }

    pub fn list(&self, request: &QueueListRequest) -> QueueListResponse {
        assert_eq!(request.workspace_id, self.workspace);
        assert_eq!(request.target_id, self.logical);
        peer_project_agent::SessionSupervisor::new(&self.root, None)
            .list_worker_queue(request, Some(&self.registration))
            .unwrap()
    }
}

impl Drop for QueueOwner {
    fn drop(&mut self) {
        if let Some(stop) = self.shutdown.take() {
            stop();
        }
        peer_store::matter::v10::actor::evict_actor(&self.root);
    }
}
