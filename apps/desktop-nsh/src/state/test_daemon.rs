//! A fresh private daemon is the only writer for these read-back tests.
use crate::rpc::PeerRpcClient;
use peer_core_rpc::{CoreServerConfig, LocalCoreClientConfig, serve_daemon};
use std::{path::Path, time::Duration};

pub(super) async fn start(home: &Path) -> (PeerRpcClient, impl Future<Output = ()>) {
    fn pair<T: Default + Clone>() -> (T, T) {
        let token = T::default();
        (token.clone(), token)
    }
    let (cancel, stop) = pair();
    let (tx, rx) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(serve_daemon(
        CoreServerConfig::new(env!("CARGO_PKG_VERSION"), home.into()),
        Default::default(),
        cancel,
        Some(Box::new(move |desc| tx.send(desc.pid).unwrap())),
    ));
    let pid = tokio::time::timeout(Duration::from_secs(5), rx)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(pid, std::process::id());
    let config = LocalCoreClientConfig::new(home)
        .with_allow_version_handoff(false)
        .with_max_reconnect_attempts(0)
        .with_heartbeat_interval(None);
    let rpc = PeerRpcClient::connect(config).await.unwrap();
    (rpc, async move {
        stop.cancel();
        task.await.unwrap().unwrap();
    })
}
