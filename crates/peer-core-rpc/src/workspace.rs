use crate::{protocol::RpcError, server::ServerContext};
use peer_protocol::workspace::{BotTeams, UpdateBotTeams};
use serde_json::{Value, json};

fn reply(teams: BotTeams) -> Value {
    json!({ "ok": true, "revision": teams.revision, "groups": teams.groups })
}

pub(crate) fn bot_teams(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    if !params.is_null() && !params.as_object().is_some_and(|object| object.is_empty()) {
        return Err(RpcError::invalid_params(
            "Expected empty BotTeams parameters",
        ));
    }
    Ok(match ctx.project_host.host().bot_teams() {
        Ok(teams) => reply(teams),
        Err(error) => json!({ "ok": false, "code": error.code }),
    })
}

pub(crate) fn update_bot_teams(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let update = serde_json::from_value::<UpdateBotTeams>(params)
        .map_err(|_| RpcError::invalid_params("Invalid BotTeams update"))?;
    Ok(match ctx.project_host.host().update_bot_teams(update) {
        Ok((teams, changed)) => {
            if changed {
                ctx.project_host.emit_bot_teams_changed(teams.revision);
            }
            reply(teams)
        }
        Err(error) if error.code == "REVISION_CONFLICT" => {
            json!({ "ok": false, "code": error.code, "revision": error.detail.parse::<u64>().ok() })
        }
        Err(error) => json!({ "ok": false, "code": error.code }),
    })
}
