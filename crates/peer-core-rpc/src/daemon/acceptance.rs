//! Local macOS acceptance build only. A path selects the destination. Only
//! exclusive creation and the live catalog witness establish continuity.
use super::*;
use peer_runtime::manifest::RuntimeInstanceStore;
use std::os::unix::fs::MetadataExt;

fn denied() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "isolated Core root required",
    )
}

pub fn destination(home: &Path) -> io::Result<()> {
    let parent = home.parent().ok_or_else(denied)?;
    let temp = std::env::temp_dir().canonicalize()?;
    let meta = fs::symlink_metadata(parent)?;
    if !home.is_absolute()
        || home.file_name().is_none()
        || !meta.is_dir()
        || meta.mode() & 0o077 != 0
        || parent.canonicalize()? != parent
        || !parent.starts_with(temp)
        || !matches!(fs::symlink_metadata(home), Err(e) if e.kind()==io::ErrorKind::NotFound)
    {
        return Err(denied());
    }
    Ok(())
}

pub(super) fn provision(home: &Path, options: &DaemonOptions) -> io::Result<()> {
    if options.socket_override.is_some() {
        return Err(denied());
    }
    destination(home)?;
    RuntimeInstanceStore::create_isolated_worker_root(home).map_err(|_| denied())?;
    #[cfg(feature = "local-selftest")]
    {
        // The offline catalog has no persisted account. A missing source
        // means "unavailable" to directory reconciliation, never "empty".
        // Materialize only the initial, empty v2 snapshot of this new root.
        verify(home)?;
        let store = peer_store::ModelConfigStore::new(home);
        let tx = store
            .begin(std::time::Duration::from_secs(2), None)
            .map_err(|_| denied())?;
        let empty = serde_json::json!({"version":2,"channels":[],"models":[]});
        if tx.snapshot().value != empty
            || !matches!(fs::symlink_metadata(home.join("llm-providers.json")),
                Err(e) if e.kind() == io::ErrorKind::NotFound)
        {
            return Err(denied());
        }
        let revision = tx.snapshot().source_revision.clone();
        tx.commit(&revision, &empty, None).map_err(|_| denied())?;
    }
    verify(home)
}

pub(crate) fn verify(home: &Path) -> io::Result<()> {
    if RuntimeInstanceStore::new(home)
        .requires_worker_origin()
        .map_err(|_| denied())?
    {
        Ok(())
    } else {
        Err(denied())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    use crate::daemon::test_host::private_parent;
    pub(crate) use crate::daemon::test_host::Serving;

    #[test]
    fn exclusive_root_never_falls_back_after_loss() {
        let parent = private_parent();
        let root = parent.path().join("home");
        let options = DaemonOptions::default();
        assert!(verify(&root).is_err());
        provision(&root, &options).unwrap();
        assert_eq!(fs::metadata(&root).unwrap().mode() & 0o777, 0o700);
        verify(&root).unwrap();
        let catalog = root.join("runtime-instances.json");
        let original = fs::read(&catalog).unwrap();
        assert!(provision(&root, &options).is_err());
        assert_eq!(fs::read(&catalog).unwrap(), original);
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(verify(&root).is_err());
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        fs::rename(&catalog, root.join("original")).unwrap();
        assert!(verify(&root).is_err());
        fs::write(&catalog, &original).unwrap();
        assert!(verify(&root).is_err());
        assert!(
            RuntimeInstanceStore::new(&root)
                .requires_worker_origin()
                .is_err()
        );
        let copy = parent.path().join("copy");
        fs::create_dir(&copy).unwrap();
        fs::set_permissions(&copy, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(copy.join("runtime-instances.json"), original).unwrap();
        assert!(verify(&copy).is_err());
        assert!(provision(&copy, &options).is_err());
        for method in ["worker.delivery.send", "worker.queue.action"] {
            assert!(peer_protocol::delivery_receipt::legacy_write(method));
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn serving_daemon_owns_fresh_root() {
        let parent = private_parent();
        let root = parent.path().join("home");
        let stop = CancellationToken::new();
        let (tx, rx) = tokio::sync::oneshot::channel();
        let path = root.clone();
        let ready = Box::new(move |d: &DaemonDescriptor| {
            assert_eq!(d.pid, std::process::id());
            verify(&path).unwrap();
            assert_eq!(read_daemon_descriptor(&path).unwrap().unwrap().pid, d.pid);
            eprintln!("serving PID {} holds the fresh catalog", d.pid);
            tx.send(d.clone()).unwrap();
        });
        let config = CoreServerConfig::new(env!("CARGO_PKG_VERSION"), root.clone());
        let serving = tokio::spawn(serve_daemon(
            config.clone(),
            DaemonOptions::default(),
            stop.clone(),
            Some(ready),
        ));
        let d = tokio::time::timeout(Duration::from_secs(5), rx)
            .await
            .unwrap()
            .unwrap();
        let mut conn = crate::client::RawDaemonConnection::connect(&d.endpoint, &d.transport)
            .await
            .unwrap();
        let params = json!({
            "protocolVersion":crate::protocol::PROTOCOL_VERSION,
            "client":{"name":"peer-desktop","version":env!("CARGO_PKG_VERSION")},
            "externalCapabilities":[],"authToken":d.auth_token,
            "deliveryReceipt":peer_contract::delivery_receipt::ADMISSION_QUERY,
            "desktopInput":peer_contract::delivery_receipt::SCOPED_INPUT
        });
        let error = conn
            .send_raw_request("core.initialize", params.clone(), Duration::from_secs(5))
            .await
            .unwrap()
            .unwrap_err();
        assert!(error.message.contains("BINDING_INVALID"), "{error:?}");
        conn.finish().await;
        // A serving Core may already have initialized matters.sqlite. Observe
        // actual business rows independently of startup or WAL file creation.
        let counts = || {
            let db = rusqlite::Connection::open_with_flags(
                root.join(peer_store::matter::MATTER_DATABASE),
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )
            .unwrap();
            db.query_row(
                "SELECT (SELECT count(*) FROM control_operations),
                 (SELECT count(*) FROM worker_deliveries),
                 (SELECT count(*) FROM worker_delivery_heads),
                 (SELECT count(*) FROM worker_scheduler_slots)",
                [],
                |r| Ok([r.get::<_, u64>(0)?, r.get(1)?, r.get(2)?, r.get(3)?]),
            )
            .unwrap()
        };
        let before = counts();
        assert_eq!(before, [0; 4]);
        let mut offered = params.clone();
        offered["queueMatterFollowup"] = json!(peer_contract::delivery_receipt::MATTER_FOLLOWUP);
        offered["matterFollowupRead"] =
            json!(peer_contract::delivery_receipt::MATTER_FOLLOWUP_READ);
        offered["standaloneFollowupRead"] = json!(peer_contract::delivery_receipt::STANDALONE_FOLLOWUP_READ);
        offered["queueStandaloneFollowup"] = json!(peer_contract::delivery_receipt::STANDALONE_FOLLOWUP);
        offered["followupPlan"] = json!(peer_contract::delivery_receipt::FOLLOWUP_PLAN);
        offered["queueChangeRead"] = json!(peer_contract::delivery_receipt::QUEUE_CHANGE_READ);
        offered["queueChanges"] = json!(peer_contract::delivery_receipt::QUEUE_CHANGES);
        let mut unsigned = crate::client::RawDaemonConnection::connect(&d.endpoint, &d.transport)
            .await
            .unwrap();
        let error = unsigned
            .send_raw_request("core.initialize", offered, Duration::from_secs(5))
            .await
            .unwrap()
            .unwrap_err();
        assert!(error.message.contains("BINDING_INVALID"), "{error:?}");
        for method in [
            peer_contract::delivery_receipt::MATTER_FOLLOWUP,
            peer_contract::delivery_receipt::MATTER_FOLLOWUP_READ,
            peer_contract::delivery_receipt::STANDALONE_FOLLOWUP_READ,
            peer_contract::delivery_receipt::STANDALONE_FOLLOWUP,
            peer_contract::delivery_receipt::FOLLOWUP_PLAN,
            peer_contract::delivery_receipt::QUEUE_CHANGE_READ,
        ].into_iter().chain(peer_contract::delivery_receipt::QUEUE_CHANGES) {
            let result = unsigned
                .send_raw_request(method, json!({}), Duration::from_secs(5))
                .await
                .unwrap();
            assert!(result.is_err());
        }
        let after = counts();
        assert_eq!(before, after);
        eprintln!(
            "unsigned offers rejected, operations, rows, heads and slots {before:?} -> {after:?}"
        );
        unsigned.finish().await;
        assert!(!stop.is_cancelled());
        fs::rename(root.join("runtime-instances.json"), root.join("original")).unwrap();
        let mut after_loss = crate::client::RawDaemonConnection::connect(&d.endpoint, &d.transport)
            .await
            .unwrap();
        // Shutdown can close the socket before the error frame arrives.
        let result = after_loss
            .send_raw_request("core.initialize", params, Duration::from_secs(5))
            .await;
        assert!(!matches!(result, Ok(Ok(_))));
        tokio::time::timeout(Duration::from_secs(5), stop.cancelled())
            .await
            .unwrap();
        after_loss.finish().await;
        serving.await.unwrap().unwrap();
        assert!(!root.join("runtime-instances.json").exists());
        assert!(
            serve_daemon(config, DaemonOptions::default(), stop, None)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn unsigned_client_stops_before_creating_the_root() {
        let parent = private_parent();
        let root = parent.path().join("home");
        let cfg = crate::LocalCoreClientConfig::new(&root)
            .with_client_info("peer-desktop", env!("CARGO_PKG_VERSION"))
            .with_expected_version(env!("CARGO_PKG_VERSION"));
        assert!(matches!(
            crate::LocalCoreClient::connect(cfg).await,
            Err(crate::LocalCoreError::BundleBindingInvalid { .. })
        ));
        assert!(!root.exists());
    }
}
