use crate::protocol::RpcError;
use peer_protocol::model_routing::{RoutingRuntimeModel, sort_reasoning_efforts};
use peer_protocol::runtime_harness::RuntimeKind;
use peer_protocol::runtime_manifest::*;
use peer_runtime::harness::{HarnessRole, RuntimeCatalog, RuntimePool};
use peer_runtime::{
    harness::discovered_instances,
    manifest::{
        FrozenRuntimeInstance, InstanceStoreError, ManifestCatalog, RuntimeInstanceStore,
        check_revision, find_enabled, preset,
    },
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::sync::LazyLock;

mod probe_flights;
use probe_flights::ProbeFlights;

static PROBES: LazyLock<ProbeFlights> = LazyLock::new(ProbeFlights::default);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Probe {
    kind: RuntimeKind,
}

pub(super) async fn probe(
    ctx: &crate::server::ServerContext,
    params: Value,
) -> Result<Value, RpcError> {
    let query: Probe = serde_json::from_value(params)
        .map_err(|_| RpcError::invalid_params("invalid runtime probe"))?;
    if matches!(query.kind, RuntimeKind::Codex | RuntimeKind::ClaudeCode) {
        let manifest = if query.kind == RuntimeKind::Codex {
            "codex"
        } else {
            "claude_code"
        };
        let id = preset(ManifestCatalog::get(manifest).expect("native manifest"))
            .settings
            .instance_id;
        let mut result = probe_instances(
            ctx,
            RuntimeInstancesProbeInput::Instance { instance_id: id },
        )
        .await?;
        let mut observation = result["probes"][0].take();
        observation["instanceId"] = json!(if query.kind == RuntimeKind::Codex {
            "local:codex"
        } else {
            "local:claude"
        });
        return Ok(observation);
    }
    Ok(probe_kind(query.kind, Some(&ctx.config.data_home)).await)
}

async fn probe_kind(kind: RuntimeKind, data_home: Option<&std::path::Path>) -> Value {
    if matches!(kind, RuntimeKind::Codex | RuntimeKind::ClaudeCode) {
        RuntimeCatalog::refresh_discovery();
    }
    let (mut probe, admission) = RuntimeCatalog::probe_admission(kind, HarnessRole::Direct).await;
    if kind == RuntimeKind::Peer
        && let Some(capabilities) = &mut probe.capabilities
    {
        match peer_runtime::model_catalog::load(data_home) {
            Ok(entries) => {
                let mut efforts = Vec::new();
                for entry in entries.into_iter().filter(|e| e.available) {
                    capabilities
                        .models
                        .push(entry.entry_id.unwrap_or(entry.provider_id));
                    efforts.extend(entry.supported_reasoning_efforts);
                }
                capabilities.efforts = sort_reasoning_efforts(efforts);
            }
            Err(e) => probe.diagnostic = Some(e.code.into()),
        }
    }
    let mut response = json!(probe);
    response["admitted"] = json!(admission.is_ok() && probe.diagnostic.is_none());
    if let Err(denial) = admission {
        response["admissionCode"] = json!(probe.diagnostic.as_deref().unwrap_or(denial.code));
        response["admissionBlockers"] = json!(denial.blockers);
        if let Some(diagnostic) = denial.diagnostic() {
            project_diagnostic(&mut response, diagnostic.stage, diagnostic.diagnostic_code);
        }
    }
    response
}

fn project_diagnostic(response: &mut Value, stage: &str, code: &str) {
    response["stage"] = json!(stage);
    response["diagnosticCode"] = json!(code);
}
pub(super) fn list(params: Value) -> Result<Value, RpcError> {
    if !params.is_null() && params != json!({}) {
        return Err(RpcError::invalid_params("invalid runtime catalog query"));
    }
    Ok(
        json!({"schemaVersion":1,"kinds":RuntimeCatalog::list(),"instances":[
        {"kind":"peer","instanceId":"local:peer","protocol":"peer","default":true},
        {"kind":"codex","instanceId":"local:codex","protocol":"codex_app_server"},
        {"kind":"claude_code","instanceId":"local:claude","protocol":"claude_stream_json"}]}),
    )
}

pub(super) async fn usage(
    ctx: &crate::server::ServerContext,
    params: Value,
) -> Result<Value, RpcError> {
    let query = if params.is_null() {
        Default::default()
    } else {
        serde_json::from_value(params)
            .map_err(|_| RpcError::invalid_params("invalid usage snapshot query"))?
    };
    let snapshot = peer_runtime::usage_snapshot::snapshot(
        &ctx.config.data_home,
        query,
        &ctx.peer.shutdown_child_token(),
    )
    .await
    .map_err(RpcError::invalid_params)?;
    serde_json::to_value(snapshot)
        .map_err(|_| RpcError::internal_error("usage snapshot serialization failed"))
}

pub(super) fn manifests(params: Value) -> Result<Value, RpcError> {
    no_params(params)?;
    let manifests: Vec<_> = ManifestCatalog::list()
        .map(|manifest| {
            let mut manifest = manifest.clone();
            peer_runtime::manifest::attach_managed_install(&mut manifest);
            manifest
        })
        .collect();
    Ok(json!({ "schemaVersion": 1, "manifests": manifests }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct InstallInput {
    manifest_id: String,
    #[serde(default)]
    operation_id: Option<String>,
    #[serde(default)]
    force_reinstall: bool,
}

pub(super) async fn install(
    ctx: &crate::server::ServerContext,
    params: Value,
) -> Result<Value, RpcError> {
    let input: InstallInput = serde_json::from_value(params)
        .map_err(|_| RpcError::invalid_params("invalid runtime install"))?;
    if input.manifest_id.trim().is_empty() {
        return Err(RpcError::invalid_params("manifestId is required"));
    }
    let operation_id = input
        .operation_id
        .filter(|id| !id.trim().is_empty())
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    if operation_id.len() > 160
        || !operation_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_:.-".contains(&b))
    {
        return Err(RpcError::invalid_params("invalid operationId"));
    }
    let (tx, mut rx) = tokio::sync::mpsc::channel(32);
    let peer = ctx.peer.clone();
    let forward = tokio::spawn(async move {
        while let Some(event) = rx.recv().await {
            let _ = peer
                .emit_caller::<peer_contract::registry::RuntimeInstallProgress>(event)
                .await;
        }
    });
    let receipt = peer_runtime::harness::install_managed_runtime(
        peer_runtime::harness::ManagedInstallRequest {
            data_home: ctx.config.data_home.clone(),
            manifest_id: input.manifest_id,
            operation_id,
            force_reinstall: input.force_reinstall,
            allow_loopback: std::env::var("PEER_RUNTIME_INSTALL_ALLOW_LOOPBACK")
                .ok()
                .as_deref()
                == Some("1"),
            archive_override: archive_override_from_env(),
            tools: None,
        },
        move |event| {
            let _ = tx.try_send(event);
        },
    )
    .await;
    let _ = forward.await;
    serde_json::to_value(receipt)
        .map_err(|_| RpcError::internal_error("runtime install serialization failed"))
}

fn archive_override_from_env() -> Option<peer_runtime::harness::ArchiveOverride> {
    if std::env::var("PEER_RUNTIME_INSTALL_ALLOW_LOOPBACK")
        .ok()
        .as_deref()
        != Some("1")
    {
        return None;
    }
    let url = std::env::var("PEER_RUNTIME_INSTALL_OVERRIDE_URL").ok()?;
    let sha256 = std::env::var("PEER_RUNTIME_INSTALL_OVERRIDE_SHA256").ok()?;
    if url.is_empty() || sha256.is_empty() {
        return None;
    }
    Some(peer_runtime::harness::ArchiveOverride { url, sha256 })
}

pub(super) async fn instances(
    ctx: &crate::server::ServerContext,
    method: &str,
    params: Value,
) -> Result<Value, RpcError> {
    match method {
        "list" => {
            no_params(params)?;
            on_store(ctx, |store| {
                let snapshot = store.list()?;
                let discovered = discovered_instances(&snapshot);
                let mut response = json!(snapshot);
                response["discoveredInstances"] = json!(discovered);
                Ok(response)
            })
            .await
        }
        "upsert" => {
            let input: RuntimeInstanceUpsertInput = decode(params)?;
            let id = input.instance.instance_id.clone();
            let result = read_store(ctx, move |store| store.upsert(input)).await?;
            RuntimePool::global()
                .retire(&ctx.config.data_home, id, result.revision)
                .await;
            Ok(json!(result))
        }
        "delete" => {
            let input: RuntimeInstanceMutationInput = decode(params)?;
            let id = input.instance_id.clone();
            let result = read_store(ctx, move |store| store.delete(input)).await?;
            RuntimePool::global()
                .retire(&ctx.config.data_home, id, result.revision)
                .await;
            Ok(json!(result))
        }
        "setDefault" => set_default(ctx, decode(params)?).await,
        "probe" => probe_instances(ctx, decode(params)?).await,
        _ => Err(RpcError::method_not_found("runtime.instances")),
    }
}

pub(super) async fn pool(
    ctx: &crate::server::ServerContext,
    method: &str,
    params: Value,
) -> Result<Value, RpcError> {
    let pool = RuntimePool::global();
    let home = &ctx.config.data_home;
    match method {
        "status" => {
            no_params(params)?;
            Ok(json!(pool.status(home)))
        }
        "release" => {
            let instance_id = match decode(params)? {
                RuntimePoolReleaseInput::All { all: true } => None,
                RuntimePoolReleaseInput::Instance { instance_id } if !instance_id.is_empty() => {
                    Some(instance_id)
                }
                _ => return Err(RpcError::invalid_params("expected instanceId or all: true")),
            };
            pool.release(home, instance_id.as_deref())
                .await
                .map(|receipt| json!(receipt))
                .map_err(RpcError::internal_error)
        }
        _ => Err(RpcError::method_not_found("runtime.pool")),
    }
}

pub(super) async fn open_login_terminal(
    preview: bool,
    ctx: &crate::server::ServerContext,
    params: Value,
) -> Result<Value, RpcError> {
    let input: RuntimeInstanceMutationInput = decode(params)?;
    let revision = input
        .expected_revision
        .ok_or_else(|| RpcError::invalid_params("expectedRevision required"))?;
    let id = input.instance_id;
    let key = id.clone();
    let selection = read_store(ctx, move |store| {
        let snapshot = store.list()?;
        check_revision(&snapshot, Some(revision))?;
        Ok(FrozenRuntimeInstance {
            revision,
            instance: find_enabled(&snapshot, &key)?.clone(),
        })
    })
    .await?;
    let mut plan = peer_runtime::harness::login_plan(&selection)
        .await
        .map_err(RpcError::invalid_params)?;
    if preview {
        plan["revision"] = json!(revision);
        plan["instanceId"] = json!(id);
        plan["manifestId"] = json!(selection.instance.settings.manifest_id);
        return Ok(plan);
    }
    let key = id.clone();
    let next = read_store(ctx, move |store| store.begin_login(&key, revision)).await?;
    peer_runtime::usage_snapshot::invalidate_runtime_quotas();
    ctx.routing_probes().record(next, &[]);
    RuntimePool::global()
        .retire(&ctx.config.data_home, id, next)
        .await;
    plan["revision"] = json!(next);
    plan["instanceId"] = json!(selection.instance.settings.instance_id);
    plan["manifestId"] = json!(selection.instance.settings.manifest_id);
    let receipt = ctx
        .peer
        .call_host(
            "host.runtime.openLoginTerminal",
            plan,
            &ctx.peer.shutdown_child_token(),
        )
        .await?;
    Ok(json!({"revision":next,"opened":receipt["opened"]==true,"requiresReprobe":true}))
}

fn default_eligible(v: &Value) -> bool {
    v["admitted"] == true
        && (v["state"] == "ready"
            || (v["state"] == "connected"
                && v["configured"] == true
                && v["kind"] == "acp"
                && v["authState"] == "unknown"
                && v["protocolState"] == "passed"
                && v["installState"] == "installed"))
}
#[test]
fn default_requires_positive_core_state() {
    let mut v = json!({"admitted":true,"configured":true,"kind":"acp","authState":"unknown","protocolState":"passed","installState":"installed","state":"connected"});
    assert!(default_eligible(&v));
    for k in [
        "kind",
        "configured",
        "protocolState",
        "installState",
        "admitted",
        "authState",
    ] {
        let mut bad = v.clone();
        bad[k] = Value::Null;
        assert!(!default_eligible(&bad));
    }
    for state in ["error", "auth_required", "unconfigured", "uninstalled"] {
        v["state"] = state.into();
        assert!(!default_eligible(&v));
    }
}
async fn set_default(
    ctx: &crate::server::ServerContext,
    input: RuntimeInstanceMutationInput,
) -> Result<Value, RpcError> {
    let instance_id = input.instance_id;
    let id = instance_id.clone();
    let selection = read_store(ctx, move |store| {
        let snapshot = store.list()?;
        check_revision(&snapshot, input.expected_revision)?;
        let instance = find_enabled(&snapshot, &id)?.clone();
        Ok(FrozenRuntimeInstance {
            revision: snapshot.revision,
            instance,
        })
    })
    .await?;
    let revision = selection.revision;
    let observation = probe_configured(&ctx.config.data_home, selection, true).await?;
    if !default_eligible(&observation) {
        let mut data = json!({
            "admissionCode": observation["admissionCode"],
            "admissionBlockers": observation["admissionBlockers"],
        });
        if let (Some(stage), Some(code)) = (
            observation["stage"].as_str(),
            observation["diagnosticCode"].as_str(),
        ) {
            project_diagnostic(&mut data, stage, code);
        }
        return Err(RpcError {
            code: -32020,
            message: "RUNTIME_INSTANCE_NOT_ADMITTED".into(),
            data: Some(data),
        });
    }
    on_store(ctx, move |store| store.set_default(&instance_id, revision)).await
}

async fn probe_instances(
    ctx: &crate::server::ServerContext,
    input: RuntimeInstancesProbeInput,
) -> Result<Value, RpcError> {
    if matches!(input, RuntimeInstancesProbeInput::All { all: false }) {
        return Err(RpcError::invalid_params("expected instanceId or all: true"));
    }
    RuntimeCatalog::refresh_discovery();
    let targeted = matches!(&input, RuntimeInstancesProbeInput::Instance { .. });
    let (revision, candidates) = read_store(ctx, move |store| {
        let snapshot = store.list()?;
        let revision = snapshot.revision;
        let candidates = match input {
            RuntimeInstancesProbeInput::Instance { instance_id } => {
                let persisted = snapshot
                    .instances
                    .iter()
                    .find(|row| row.settings.instance_id == instance_id)
                    .cloned();
                let configured = persisted.is_some();
                let found = persisted
                    .or_else(|| {
                        ManifestCatalog::list()
                            .filter(|manifest| !manifest.discovery.binary_names.is_empty())
                            .map(preset)
                            .find(|row| row.settings.instance_id == instance_id)
                    })
                    .ok_or(InstanceStoreError::new("RUNTIME_INSTANCE_NOT_FOUND"))?;
                vec![(found, configured)]
            }
            RuntimeInstancesProbeInput::All { .. } => {
                let discovered = discovered_instances(&snapshot);
                snapshot
                    .instances
                    .into_iter()
                    .map(|i| (i, true))
                    .chain(discovered.into_iter().map(|i| (i, false)))
                    .collect()
            }
        };
        Ok((revision, candidates))
    })
    .await?;
    // Each directory request feeds at most four flights at a time.
    let mut candidates = candidates.into_iter().enumerate();
    let mut workers = tokio::task::JoinSet::new();
    let mut completed = Vec::new();
    loop {
        while workers.len() < 4 {
            let Some((index, (instance, configured))) = candidates.next() else {
                break;
            };
            let home = ctx.config.data_home.clone();
            workers.spawn(async move {
                let frozen = FrozenRuntimeInstance { revision, instance };
                if targeted && configured {
                    RuntimeCatalog::recheck_account(&frozen);
                }
                probe_configured(&home, frozen, configured)
                    .await
                    .map(|result| (index, result))
            });
        }
        let Some(result) = workers.join_next().await else {
            break;
        };
        match result {
            Ok(Ok((index, mut result))) => {
                if result["kind"] == "peer" {
                    result["version"] = json!(ctx.config.version);
                }
                if !targeted
                    && let Ok(probe) = serde_json::from_value::<
                        peer_contract::runtime_manifest::RuntimeInstanceProbeResult,
                    >(result.clone())
                {
                    let _ = ctx
                        .peer
                        .emit_caller::<peer_contract::registry::RuntimeInstancesProbed>(
                            peer_contract::runtime_manifest::RuntimeInstancesProbeResult {
                                revision,
                                probes: vec![probe],
                            },
                        )
                        .await;
                }
                completed.push((index, result));
            }
            Ok(Err(err)) => {
                ctx.routing_probes().mark_failure(None, true);
                return Err(err);
            }
            Err(_) => {
                ctx.routing_probes().mark_failure(None, true);
                return Err(RpcError::internal_error("runtime probe task failed"));
            }
        }
    }
    completed.sort_unstable_by_key(|(index, _)| *index);
    let probes: Vec<_> = completed
        .into_iter()
        .map(|(_, mut result)| {
            if result["kind"] == "peer" {
                result["version"] = json!(ctx.config.version);
            }
            result
        })
        .collect();
    ctx.routing_probes().record(revision, &probes);
    Ok(json!({ "revision": revision, "probes": probes }))
}

async fn probe_configured(
    home: &std::path::Path,
    frozen: FrozenRuntimeInstance,
    configured: bool,
) -> Result<Value, RpcError> {
    let settings = &frozen.instance.settings;
    let fingerprint =
        peer_protocol::javascript_json_digest(&json!([settings, configured, frozen.revision]))
            .map_err(|_| RpcError::internal_error("runtime probe identity failed"))?;
    let key = (home.to_owned(), settings.instance_id.clone(), fingerprint);
    PROBES
        .run(key, async move {
            let (mut observation, failure) = if configured {
                RuntimeCatalog::probe_configured(&frozen).await
            } else {
                RuntimeCatalog::probe_discovered(&frozen).await
            };
            // A successful version check does not make a failed catalog probe
            // safe to expose. Keep version and diagnostics, redact all path aliases.
            if failure.is_some() {
                observation.installation_path = None;
                observation.display_path = None;
                observation.resolved_path = None;
            }
            let mut response = json!(observation);
            if let Some(failure) = failure {
                if let Some(stage) = failure.missing_capability.strip_prefix("probe_") {
                    project_diagnostic(&mut response, stage, &failure.code);
                }
                observation.observed.admission_blockers.push(failure);
                response["admissionBlockers"] = json!(observation.observed.admission_blockers);
            }
            response
        })
        .await
        .map(|mut response| {
            if response["kind"] == "peer" && response["admitted"] == true {
                match peer_runtime::model_catalog::load(Some(home)) {
                    Ok(entries) => {
                        let models: Vec<_> = entries
                            .into_iter()
                            .filter(|entry| entry.available)
                            .map(|entry| RoutingRuntimeModel {
                                supports_fast_mode: entry.supports_fast_mode,
                                id: entry.model_id,
                                label: entry.display_name,
                                family: entry.provider_id,
                                supports_vision: false,
                                reasoning_effort_levels: sort_reasoning_efforts(
                                    entry.supported_reasoning_efforts,
                                ),
                                default_reasoning_effort: Some(entry.default_reasoning_effort),
                            })
                            .collect();
                        response["routingModels"] = json!(models);
                    }
                    Err(error) => response["diagnostic"] = json!(error.code),
                }
            }
            response
        })
}

async fn read_store<T: Send + 'static>(
    ctx: &crate::server::ServerContext,
    operation: impl FnOnce(RuntimeInstanceStore) -> Result<T, InstanceStoreError> + Send + 'static,
) -> Result<T, RpcError> {
    let home = ctx.config.data_home.clone();
    tokio::task::spawn_blocking(move || operation(RuntimeInstanceStore::new(&home)))
        .await
        .map_err(|_| RpcError::internal_error("runtime instance store task failed"))?
        .map_err(store_error)
}

async fn on_store<T: Serialize + Send + 'static>(
    ctx: &crate::server::ServerContext,
    operation: impl FnOnce(RuntimeInstanceStore) -> Result<T, InstanceStoreError> + Send + 'static,
) -> Result<Value, RpcError> {
    serde_json::to_value(read_store(ctx, operation).await?)
        .map_err(|_| RpcError::internal_error("runtime instance response serialization failed"))
}

fn store_error(error: InstanceStoreError) -> RpcError {
    RpcError {
        code: if error.code == "RUNTIME_INSTANCE_REVISION_CONFLICT" {
            -32021
        } else {
            -32020
        },
        message: error.code.into(),
        data: error
            .current_revision
            .map(|revision| json!({ "currentRevision": revision })),
    }
}

fn decode<T: DeserializeOwned>(params: Value) -> Result<T, RpcError> {
    serde_json::from_value(params)
        .map_err(|_| RpcError::invalid_params("invalid runtime instance parameters"))
}

fn no_params(params: Value) -> Result<(), RpcError> {
    if params.is_null() || params == json!({}) {
        Ok(())
    } else {
        Err(RpcError::invalid_params("unexpected runtime parameters"))
    }
}
