//! Only Core installs binaries. Persist an instance against the revision seen at
//! click time, then re-probe. An install receipt alone never means ready.
use super::*;
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Installation {
    Running(String, Option<String>, Option<u64>),
    Failed(String, String),
    Installed(String, bool),
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InstallLog {
    pub phase: String,
    pub probe_target: Option<String>,
    pub login_target: Option<String>,
    pub lines: std::collections::VecDeque<String>,
    pub truncated: bool,
}
impl InstallLog {
    fn record(&mut self, phase: &str, detail: Option<&str>) {
        self.phase = phase.into();
        if let Some(line) = detail.filter(|s| !s.trim().is_empty()) {
            if self.lines.len() >= 32 {
                self.truncated = true;
                self.lines.pop_front();
            }
            let clean: String = line.chars().filter(|c| !c.is_control()).take(240).collect();
            self.truncated |= line.chars().count() > 240;
            self.lines.push_back(clean);
        }
    }
}

#[test]
fn bounded_install_log_keeps_tail() {
    let mut log = InstallLog::default();
    for i in 0..35 {
        log.record("downloading", Some(&i.to_string()));
    }
    assert!(log.truncated);
    assert_eq!(log.lines.len(), 32);
    assert_eq!(log.lines[0], "3");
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
    let request = rpc.runtime_install(&id, &operation, target.is_some());
    tokio::pin!(request);
    let result = loop {
        tokio::select! {
            result=&mut request=>break result,
            event=events.recv()=>match event{
                Ok(peer_core_rpc::LocalCoreEvent::Notification{method,params}) if method=="runtime.install.progress" && params["operationId"]==operation && params["manifestId"]==id=>{
                    let percent=params["percent"].as_u64().filter(|v|*v<=100);
                    b.update_snapshot(|s|{
                        s.install_log.record(params["phase"].as_str().unwrap_or_default(),params["detail"].as_str());
                        s.installation=Some(Installation::Running(id.clone(),target.clone(),percent));
                    });
                },
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_))=>b.update_snapshot(|s|s.install_log.truncated=true),
                Err(_)=>break request.await,
                _=>{}
            }
        }
    };
    let Ok(receipt) = result else {
        return fail("offline");
    };
    let Some(binary_path) = receipt
        .binary_path
        .clone()
        .filter(|_| receipt.ok && receipt.manifest_id.as_deref() == Some(id.as_str()))
    else {
        return fail(match receipt.code.as_deref() {
            Some("RUNTIME_INSTALL_CHECKSUM_MISMATCH") => "checksum",
            _ if receipt.missing_tool.is_some() => "tool",
            _ => "failed",
        });
    };
    b.update_snapshot(|s| {
        s.install_log.record("saving", None);
        s.installation = Some(Installation::Running(id.clone(), target.clone(), None))
    });
    let instance = if let Some(target) = target {
        let Some(config) = dir.configured.iter().find(|v| {
            v.instance_id.as_deref() == Some(target.as_str())
                && v.manifest_id.as_deref() == Some(id.as_str())
        }) else {
            return fail("save");
        };
        peer_contract::runtime_manifest::RuntimeInstanceSettings {
            instance_id: config.instance_id.clone().unwrap_or(target),
            manifest_id: config.manifest_id.clone().unwrap_or_else(|| id.clone()),
            display_name: config.display_name.clone().unwrap_or_else(|| id.clone()),
            enabled: config.enabled.unwrap_or(true),
            auth_mode: config
                .auth_mode
                .as_deref()
                .and_then(|s| serde_json::from_value(json!(s)).ok())
                .unwrap_or(peer_contract::runtime_manifest::RuntimeAuthMode::Byos),
            binary_path: Some(binary_path),
            config_dir: config.config_dir.clone(),
            launch_args: config.launch_args.clone().unwrap_or_default(),
            idle_release_minutes: config.idle_release_minutes.unwrap_or(5),
        }
    } else {
        let name = dir
            .manifests
            .iter()
            .find(|m| m.0 == id)
            .map(|m| m.1.clone())
            .unwrap_or_else(|| id.clone());
        peer_contract::runtime_manifest::RuntimeInstanceSettings {
            instance_id: next_operation_id("engine"),
            manifest_id: id.clone(),
            display_name: name,
            enabled: true,
            auth_mode: peer_contract::runtime_manifest::RuntimeAuthMode::Byos,
            binary_path: Some(binary_path),
            config_dir: None,
            launch_args: vec![],
            idle_release_minutes: 5,
        }
    };
    let instance_id = instance.instance_id.clone();
    if !rpc.runtime_upsert(dir.revision, instance).await.is_ok() {
        return fail("save");
    }
    let instance_id = instance_id.as_str();
    b.update_snapshot(|s| {
        s.install_log.record("probing", None);
        s.runtime_directory
            .entries
            .retain(|e| e.instance_id != instance_id);
    });
    hydrate_instance(rpc, b, instance_id).await;
    b.update_snapshot(|s| {
        let entry = s
            .runtime_directory
            .entries
            .iter()
            .find(|e| e.instance_id == instance_id);
        let ready = entry.is_some_and(|e| e.admitted);
        let login = entry.is_some_and(|e| e.probe_state == "auth_required");
        s.install_log.probe_target = Some(instance_id.into());
        if !ready {
            s.install_log.login_target = Some(instance_id.into());
        }
        s.installation = Some(if ready || login {
            Installation::Installed(id.clone(), ready)
        } else {
            Installation::Failed(id.clone(), "probe".into())
        });
    });
}
