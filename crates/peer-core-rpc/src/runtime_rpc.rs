use crate::protocol::RpcError;
use peer_protocol::runtime_harness::RuntimeKind;
use peer_protocol::runtime_manifest::*;
use peer_runtime::harness::{HarnessRole, RuntimeCatalog, RuntimePool};
use peer_runtime::{
    harness::{discovered_instances, probe_instance},
    manifest::{
        FrozenRuntimeInstance, InstanceStoreError, ManifestCatalog, RuntimeInstanceStore,
        check_revision, find_enabled, preset,
    },
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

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
        RuntimeCatalog::refresh_discovery();
    }
    let (mut probe, admission) =
        RuntimeCatalog::probe_admission(query.kind, HarnessRole::Direct).await;
    if query.kind == RuntimeKind::Peer
        && let Some(capabilities) = &mut probe.capabilities
    {
        match peer_runtime::model_catalog::load(Some(&ctx.config.data_home)) {
            Ok(entries) => {
                let mut efforts = std::collections::BTreeSet::new();
                for entry in entries.into_iter().filter(|e| e.available) {
                    capabilities
                        .models
                        .push(entry.entry_id.unwrap_or(entry.provider_id));
                    efforts.extend(entry.supported_reasoning_efforts);
                }
                capabilities.efforts = efforts.into_iter().collect();
            }
            Err(e) => probe.diagnostic = Some(e.code.into()),
        }
    }
    let mut response = json!(probe);
    response["admitted"] = json!(admission.is_ok() && probe.diagnostic.is_none());
    if let Err(denial) = admission {
        response["admissionCode"] = json!(probe.diagnostic.as_deref().unwrap_or(denial.code));
        response["admissionBlockers"] = json!(denial.blockers);
    }
    Ok(response)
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
    let manifests: Vec<_> = ManifestCatalog::list().collect();
    Ok(json!({ "schemaVersion": 1, "manifests": manifests }))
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
    let observation = probe_instance(&selection).await;
    if !observation.admitted {
        return Err(RpcError {
            code: -32020,
            message: "RUNTIME_INSTANCE_NOT_ADMITTED".into(),
            data: Some(json!({"admissionCode":observation.admission_code})),
        });
    }
    on_store(ctx, move |store| {
        store.set_default(&instance_id, selection.revision)
    })
    .await
}

async fn probe_instances(
    ctx: &crate::server::ServerContext,
    input: RuntimeInstancesProbeInput,
) -> Result<Value, RpcError> {
    if matches!(input, RuntimeInstancesProbeInput::All { all: false }) {
        return Err(RpcError::invalid_params("expected instanceId or all: true"));
    }
    RuntimeCatalog::refresh_discovery();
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
                let found = persisted
                    .or_else(|| {
                        ManifestCatalog::list()
                            .filter(|manifest| !manifest.discovery.binary_names.is_empty())
                            .map(preset)
                            .find(|row| row.settings.instance_id == instance_id)
                    })
                    .ok_or(InstanceStoreError::new("RUNTIME_INSTANCE_NOT_FOUND"))?;
                vec![found]
            }
            RuntimeInstancesProbeInput::All { .. } => {
                let discovered = discovered_instances(&snapshot);
                snapshot.instances.into_iter().chain(discovered).collect()
            }
        };
        Ok((revision, candidates))
    })
    .await?;
    // Probe at most four child groups at once. Dropping the request drops its
    // JoinSet and the managed lifetime channels of any in-flight probes.
    let mut candidates = candidates.into_iter().enumerate();
    let mut workers = tokio::task::JoinSet::new();
    let mut completed = Vec::new();
    loop {
        while workers.len() < 4 {
            let Some((index, instance)) = candidates.next() else {
                break;
            };
            workers.spawn(async move {
                let frozen = FrozenRuntimeInstance { revision, instance };
                (index, probe_instance(&frozen).await)
            });
        }
        let Some(result) = workers.join_next().await else {
            break;
        };
        completed.push(result.map_err(|_| RpcError::internal_error("runtime probe task failed"))?);
    }
    completed.sort_unstable_by_key(|(index, _)| *index);
    let probes = completed
        .into_iter()
        .map(|(_, mut result)| {
            if result.observed.kind == RuntimeKind::Peer {
                result.observed.version = Some(ctx.config.version.clone());
            }
            result
        })
        .collect();
    Ok(json!(RuntimeInstancesProbeResult { revision, probes }))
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
