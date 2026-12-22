//! Only Core installs binaries. Persist an instance against the revision seen at
//! click time, then re-probe. An install receipt alone never means ready.
use super::*;
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Installation {
    Running(String, Option<String>, Option<u64>),
    Failed(String, String),
    Installed(String, bool),
}
pub(super) async fn run(
    rpc: &PeerRpcClient,
    b: &Arc<RuntimeBridge>,
    id: String,
    target: Option<String>,
    revision: u64,
) {
    let dir = b.snapshot().runtime_directory.clone();
    let fail = |code: &str| {
        b.update_snapshot(|s| s.installation = Some(Installation::Failed(id.clone(), code.into())))
    };
    if dir.revision != revision || !dir.manifests.iter().any(|m| m.0 == id && m.2) {
        return fail("stale");
    }
    let operation = next_operation_id("install");
    let mut events = rpc.subscribe_events();
    let request = rpc.runtime_install(&id, &operation);
    tokio::pin!(request);
    let result = loop {
        tokio::select! {
            result=&mut request=>break result,
            event=events.recv()=>match event{
                Ok(peer_core_rpc::LocalCoreEvent::Notification{method,params}) if method=="runtime.install.progress" && params["operationId"]==operation && params["manifestId"]==id=>{
                    let percent=params["percent"].as_u64().filter(|v|*v<=100);
                    b.update_snapshot(|s|s.installation=Some(Installation::Running(id.clone(),target.clone(),percent)));
                },
                Err(_)=>break request.await,
                _=>{}
            }
        }
    };
    let Ok(receipt) = result else {
        return fail("offline");
    };
    if receipt["ok"] != true || receipt["manifestId"] != id || !receipt["binaryPath"].is_string() {
        return fail(match receipt["code"].as_str() {
            Some("RUNTIME_INSTALL_CHECKSUM_MISMATCH") => "checksum",
            _ if receipt["missingTool"].is_string() => "tool",
            _ => "failed",
        });
    }
    let mut instance = if let Some(target) = target {
        let Some(config) = dir
            .configured
            .iter()
            .find(|v| v["instanceId"] == target && v["manifestId"] == id)
        else {
            return fail("save");
        };
        config.clone()
    } else {
        let name = dir
            .manifests
            .iter()
            .find(|m| m.0 == id)
            .map(|m| m.1.as_str())
            .unwrap_or(&id);
        json!({"instanceId":next_operation_id("engine"),"manifestId":id,"displayName":name,"enabled":true,"authMode":"byos","launchArgs":[]})
    };
    let instance_id = instance["instanceId"].clone();
    if let Some(obj) = instance.as_object_mut() {
        for key in ["createdAt", "updatedAt", "builtin"] {
            obj.remove(key);
        }
    }
    instance["binaryPath"] = receipt["binaryPath"].clone();
    if !rpc
        .runtime_upsert(dir.revision, instance)
        .await
        .is_ok_and(|v| v["revision"].is_u64())
    {
        return fail("save");
    }
    let Some(instance_id) = instance_id.as_str() else {
        return fail("save");
    };
    hydrate_instance(rpc, b, instance_id).await;
    b.update_snapshot(|s| {
        let ready = s
            .runtime_directory
            .entries
            .iter()
            .any(|e| instance_id == e.instance_id && e.admitted);
        s.installation = Some(Installation::Installed(id.clone(), ready));
    });
}
