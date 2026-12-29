//! Test-only access to the original daemon handler. No socket client or
//! bundle identity is constructed here.
use super::*;
use std::os::unix::fs::PermissionsExt;

fn assert_root(home: &Path) {
    #[cfg(feature = "local-acceptance")]
    super::acceptance::verify(home).unwrap();
    #[cfg(not(feature = "local-acceptance"))]
    assert!(!peer_runtime::manifest::RuntimeInstanceStore::new(home)
        .requires_worker_origin().unwrap());
}

pub(super) fn private_parent() -> tempfile::TempDir {
    let parent = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    fs::set_permissions(parent.path(), fs::Permissions::from_mode(0o700)).unwrap();
    parent
}

/// In-process handler tests only. This never initializes a client.
pub(crate) struct Serving {
    _parent: tempfile::TempDir,
    root: PathBuf,
    stop: CancellationToken,
    serving: tokio::task::JoinHandle<io::Result<()>>,
}

impl Serving {
    pub(crate) async fn start(version: &str) -> (Self, Arc<CoreEngine>) {
        let parent = private_parent();
        let root = parent.path().join("h");
        assert!(!root.exists());
        #[cfg(not(feature = "local-acceptance"))]
        {
            fs::create_dir(&root).unwrap();
            fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        }
        assert!(
            root.join("run/core.sock")
                .as_os_str()
                .as_encoded_bytes()
                .len()
                <= MAX_UNIX_SOCKET_BYTES
        );
        let stop = CancellationToken::new();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let serving = tokio::spawn(serve_daemon(
            CoreServerConfig::new(version, root.clone()),
            DaemonOptions {
                handler_ready: Some(tx),
                ..Default::default()
            },
            stop.clone(),
            None,
        ));
        let live = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .expect("daemon startup")
            .upgrade()
            .unwrap();
        assert_eq!(live.config.data_home, root);
        let d = read_daemon_descriptor(&root).unwrap().unwrap();
        assert_eq!(d.pid, std::process::id());
        assert_eq!(live.daemon_meta.as_ref().unwrap().endpoint, d.endpoint);
        assert_root(&root);
        live.recovery
            .admit(
                peer_contract::registry::PROJECT_BOT_CREATE,
                &serde_json::Value::Null,
            )
            .await
            .unwrap();
        eprintln!(
            "fresh private root held by serving PID {} with project recovery ready",
            d.pid
        );
        (
            Self {
                _parent: parent,
                root,
                stop,
                serving,
            },
            live,
        )
    }
    pub(crate) fn path(&self) -> &Path {
        &self.root
    }
    pub(crate) async fn finish(self) {
        drop(self.drain().await);
    }

    pub(crate) async fn drain(self) -> tempfile::TempDir {
        assert_root(&self.root);
        self.stop.cancel();
        self.serving.await.unwrap().unwrap();
        assert!(read_daemon_descriptor(&self.root).unwrap().is_none());
        eprintln!("daemon drained and descriptor removed");
        self._parent
    }
}
