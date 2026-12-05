use crate::{protocol::RpcError, server::ServerContext};
use peer_project_agent::{
    ProjectError, routine_migration::cutover_legacy, routines::RoutineService,
    workspace_index::IndexPage,
};
use peer_protocol::routine::RoutineDefinition;
use serde_json::{Value, json};

pub(crate) fn handle(ctx: &ServerContext, method: &str, params: Value) -> Result<Value, RpcError> {
    let mut params = if params.is_null() { json!({}) } else { params };
    if !params.is_object() {
        return Err(RpcError::invalid_params("Expected Routine parameters"));
    }
    if !matches!(method, "list" | "runs" | "get_run") && !ctx.daemon_runtime() {
        return Ok(json!({"ok":false,"code":"DAEMON_REQUIRED"}));
    }
    let home = &ctx.config.data_home;
    let service = RoutineService::new(home);
    let now = ctx.project_host.routine_now();
    let page = |params: &Value| IndexPage {
        cursor: params["cursor"].as_str().map(str::to_owned),
        limit: params["limit"]
            .as_u64()
            .and_then(|limit| usize::try_from(limit).ok()),
    };
    let result = match method {
        "list" => {
            let page = page(&params);
            let object = params.as_object_mut().expect("validated parameters");
            object.remove("cursor");
            object.remove("limit");
            service.list(&params, &page)
        }
        "get_run" => service.get_run(&params),
        "runs" => {
            let id = params["routineId"]
                .as_str()
                .ok_or_else(|| RpcError::invalid_params("Expected routineId"))?;
            service.runs(id, &page(&params))
        }
        "create" => {
            if params["definition"]["trigger"]["kind"] == "event" {
                return Ok(json!({"ok":false,"code":"TRIGGER_UNSUPPORTED"}));
            }
            let definition: RoutineDefinition =
                serde_json::from_value(params["definition"].clone())
                    .map_err(|_| RpcError::invalid_params("Invalid Routine definition"))?;
            let operation = params["operationId"]
                .as_str()
                .ok_or_else(|| RpcError::invalid_params("Expected operationId"))?;
            service.create(operation, definition, now)
        }
        "update" | "toggle" | "delete" => service.mutate(method, &params, now),
        "create_compatibility" => service.create_compatibility(&params, now),
        "update_compatibility" => service.update_compatibility(&params, now),
        "run_now" => service.run_now(&params, now),
        "cancel" => {
            let mut result = service.request_cancel(&params);
            if let Ok(receipt) = &mut result
                && receipt["cancelLive"] == true
                && let Some(id) = receipt["run"]["id"].as_str()
            {
                ctx.project_host.cancel_routine(id);
            }
            if let Ok(receipt) = &mut result
                && let Some(object) = receipt.as_object_mut()
            {
                object.remove("cancelLive");
            }
            result
        }
        "set_runtime_paused" => service.set_runtime_paused(&params),
        "cutover_legacy" => {
            let source = match (params["confirmed"].as_bool(), params["mode"].as_str()) {
                (Some(true), Some("offline" | "desktop_single_instance")) => {
                    params["mode"].as_str().expect("matched mode")
                }
                _ => return Ok(json!({"ok":false,"code":"LEGACY_CUTOVER_CONFIRMATION_REQUIRED"})),
            };
            cutover_legacy(home, source)
        }
        _ => return Err(RpcError::method_not_found(method)),
    };
    Ok(match result {
        Ok(mut value) => {
            value["ok"] = json!(true);
            value
        }
        Err(error) => rejection(&error),
    })
}

fn rejection(error: &ProjectError) -> Value {
    let mut reply = json!({"ok":false, "code":error.code});
    if error.code == "REVISION_CONFLICT" {
        reply["revision"] = json!(error.detail.parse::<u64>().ok());
    }
    if error.code == "LEGACY_CUTOVER_SOURCE_CHANGED" {
        reply["recovery"] = json!(
            "Preserve both stores, restore the legacy source files from the imported snapshot, then retry cutover offline."
        );
    } else if error.code == "LEGACY_CUTOVER_SNAPSHOT_UNAVAILABLE" {
        reply["recovery"] = json!(
            "Preserve both stores and reconcile offline against a consistent pre-import backup before retrying."
        );
    }
    reply
}
