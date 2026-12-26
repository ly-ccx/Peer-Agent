//! Strict wire boundary shared by both local transports.
pub use peer_contract::directory::*;
use peer_contract::registry::{MUTATE_DIRECTORY, READ_DIRECTORY};
use serde_json::Value;

pub fn handles(method: &str) -> bool {
    matches!(method, READ_DIRECTORY | MUTATE_DIRECTORY)
}
pub fn frame(bytes: &[u8], reply: bool) -> bool {
    let cap = if reply { 4 * 1024 * 1024 } else { 16 * 1024 };
    let Ok(decoded) = crate::decode_unique_json(
        bytes,
        crate::JsonLimits {
            bytes: cap,
            nodes: if reply { 65536 } else { 64 },
            depth: 16,
            string_bytes: cap,
        },
    ) else {
        return false;
    };
    let Some(obj) = decoded.value.as_object() else {
        return false;
    };
    decoded.value["jsonrpc"] == "2.0"
        && (decoded.value["id"].is_u64() || decoded.value["id"].as_str().is_some_and(token))
        && if reply {
            obj.len() == 3 && (obj.contains_key("result") != obj.contains_key("error"))
        } else {
            obj.len() == 4 && obj.contains_key("params") && obj.contains_key("method")
        }
}
fn token(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && !s.chars().any(|c| c.is_control() || c.is_whitespace())
}
pub fn request(method: &str, input: &Value) -> bool {
    match method {
        READ_DIRECTORY => serde_json::from_value::<DirectoryRead>(input.clone()).is_ok(),
        MUTATE_DIRECTORY => {
            serde_json::from_value::<DirectoryMutation>(input.clone()).is_ok_and(|req| {
                req.operation > 0
                    && token(&req.scope)
                    && token(&req.target)
                    && match &req.change {
                        Change::CopyRow { destination } => {
                            token(destination) && destination != &req.target
                        }
                        _ => true,
                    }
            })
        }
        _ => false,
    }
}

fn valid_view(view: &DirectoryView) -> bool {
    use std::collections::HashSet;
    let mut refs = HashSet::new();
    let mut groups_seen = HashSet::new();
    let mut rows_seen = HashSet::new();
    let (groups, writable) = match view {
        DirectoryView::ReadOnly { groups, .. } => (groups, false),
        DirectoryView::Conditional {
            scope,
            next_operation,
            actions,
            create,
            groups,
            ..
        } => {
            if !token(scope)
                || *next_operation == 0
                || !token(create)
                || actions.is_empty()
                || actions.len() > 11
                || actions
                    .iter()
                    .enumerate()
                    .any(|(i, a)| actions[..i].contains(a))
            {
                return false;
            }
            refs.insert(create.clone());
            (groups, true)
        }
    };
    let mut conditions = |c: &Conditions| {
        if !writable {
            return *c == Conditions::default();
        }
        [&c.complete, &c.rename, &c.address].into_iter().all(|v| {
            v.as_ref()
                .is_some_and(|key| token(key) && refs.insert(key.clone()))
        })
    };
    let mut default = false;
    groups.iter().all(|group| {
        !group.id.is_empty()
            && groups_seen.insert(&group.id)
            && conditions(&group.conditions)
            && group.rows.iter().all(|row| {
                if row.is_default && std::mem::replace(&mut default, true) {
                    return false;
                }
                !row.id.is_empty()
                    && !row.model.is_empty()
                    && rows_seen.insert(&row.id)
                    && conditions(&row.conditions)
            })
    })
}

/// Confirm everything derivable from this request. The caller must also
/// compare the original displayed membership and object identity, which
/// cannot be recovered by decoding opaque references.
fn confirmed(req: &DirectoryMutation, e: &Effects) -> bool {
    use std::collections::HashSet;
    let change = &req.change;
    let mut affected = HashSet::new();
    if !e
        .added
        .iter()
        .chain(&e.removed)
        .chain(&e.changed)
        .all(|id| !id.is_empty() && affected.insert(id))
    {
        return false;
    }
    if matches!(change, Change::RemoveGroup {} | Change::RemoveRow {}) {
        if !e.changed.is_empty() && (e.removed.is_empty() || e.changed != e.defaults) {
            return false;
        }
    } else if !e.added.is_empty() && !e.changed.is_empty() {
        return false;
    }

    if e.group_id.is_empty()
        || e.defaults.len() > 1
        || e.compensation.is_some()
        || e.removed.iter().any(|id| e.defaults.contains(id))
    {
        return false;
    }
    let Some(group) = &e.group else {
        return matches!(change, Change::RemoveGroup {}) && e.added.is_empty();
    };
    if group.id != e.group_id
        || group
            .rows
            .iter()
            .any(|row| row.is_default != e.defaults.contains(&row.id))
    {
        return false;
    }
    let mut refs = HashSet::from([req.target.clone()]);
    if let Change::CopyRow { destination } = change {
        refs.insert(destination.clone());
    }
    let mut valid = |c: &Conditions| {
        let shape = match change {
            Change::Rename { .. } => c.rename.is_some() && c.address.is_none(),
            Change::Address { .. } => c.address.is_some() && c.rename.is_none(),
            _ => c.complete.is_some() && c.rename.is_some() && c.address.is_some(),
        };
        shape
            && [&c.complete, &c.rename, &c.address]
                .into_iter()
                .flatten()
                .all(|key| token(key) && refs.insert(key.clone()))
    };
    let mut ids = HashSet::new();
    if !valid(&group.conditions)
        || group.rows.iter().any(|row| {
            row.id.is_empty()
                || row.model.is_empty()
                || !ids.insert(&row.id)
                || !valid(&row.conditions)
        })
    {
        return false;
    }
    let added = || {
        if let [id] = e.added.as_slice() {
            group.rows.iter().find(|row| row.id == *id)
        } else {
            None
        }
    };
    let edit = e.added.is_empty() && e.removed.is_empty();
    let channel = edit && e.changed.iter().eq(group.rows.iter().map(|r| &r.id));
    match change {
        Change::Rename { name } => channel && group.name == *name,
        Change::Address { base_url } => channel && group.base_url == *base_url,
        Change::EditChannel { name, base_url } => {
            channel && group.base_url == *base_url && group.name == *name
        }
        Change::ChangeModel { model } => {
            edit && matches!(e.changed.as_slice(),[id] if group.rows.iter().any(|row|row.id==*id&&row.model==*model))
        }
        Change::RemoveRow {} => {
            e.added.is_empty()
                && matches!(e.removed.as_slice(),[id] if group.rows.iter().all(|row|row.id!=*id))
        }
        Change::RemoveGroup {} | Change::Compensate {} => false,
        Change::Create {
            name,
            channel_id,
            base_url,
            model,
        } => {
            e.removed.is_empty()
                && group.name == *name
                && group.base_url == *base_url
                && group.channel_id == *channel_id
                && group.rows.len() == 1
                && added().is_some_and(|row| row.model == *model)
        }
        Change::AddModel { model } => {
            e.removed.is_empty() && added().is_some_and(|row| row.model == *model)
        }
        Change::CopyRow { .. } => e.removed.is_empty() && added().is_some(),
        Change::CopyNew { name } => {
            e.removed.is_empty()
                && group.name == *name
                && group.rows.len() == 1
                && added().is_some()
        }
    }
}

pub fn matches_reply(method: &str, input: &Value, output: &Value) -> bool {
    if !request(method, input) {
        return false;
    }
    match method {
        READ_DIRECTORY => {
            serde_json::from_value::<DirectoryView>(output.clone()).is_ok_and(|view| {
                valid_view(&view) && serde_json::to_value(&view).is_ok_and(|v| v == *output)
            })
        }
        MUTATE_DIRECTORY => match (
            serde_json::from_value::<DirectoryMutation>(input.clone()),
            serde_json::from_value::<DirectoryResult>(output.clone()),
        ) {
            (Ok(req), Ok(res)) => {
                req.operation == res.operation
                    && req.scope == res.scope
                    && req.target == res.target
                    && req.change.action() == res.action
                    && serde_json::to_value(&res).is_ok_and(|v| v == *output)
                    && match &res.outcome {
                        Outcome::Committed { effects } => confirmed(&req, effects),
                        Outcome::Unchanged {} => matches!(
                            req.change,
                            Change::Rename { .. }
                                | Change::Address { .. }
                                | Change::EditChannel { .. }
                                | Change::ChangeModel { .. }
                        ),
                        _ => true,
                    }
            }
            _ => false,
        },
        _ => false,
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn directory_wrong_projection_and_missing_fields_fail_closed() {
        let golden: Value = serde_json::from_str(include_str!(
            "../../peer-contract/src/directory.golden.json"
        ))
        .unwrap();
        let mut view = golden["view"].clone();
        assert!(matches_reply(READ_DIRECTORY, &golden["read"], &view));
        view["groups"][0]["rows"][0]["conditions"]["rename"] = json!("gn");
        assert!(!matches_reply(READ_DIRECTORY, &golden["read"], &view));
        let mut reply = golden["result"].clone();
        let req = &golden["write"];
        assert!(matches_reply(MUTATE_DIRECTORY, req, &reply));
        let mut forged = reply.clone();
        forged["outcome"]["effects"]["group"]["conditions"]["complete"] = req["target"].clone();
        assert!(!matches_reply(MUTATE_DIRECTORY, req, &forged));
        forged = reply.clone();
        forged["outcome"]["effects"]["changed"] = json!(["x"]);
        forged["outcome"]["effects"]["defaults"] = json!(["other"]);
        assert!(!matches_reply(MUTATE_DIRECTORY, req, &forged));
        forged = reply.clone();
        forged["outcome"]["effects"]["group"] = Value::Null;
        assert!(!matches_reply(MUTATE_DIRECTORY, req, &forged));
        reply["outcome"]["effects"]["group"]["id"] = json!("h");
        assert!(!matches_reply(MUTATE_DIRECTORY, req, &reply));
        reply["outcome"]["effects"]["group"]["id"] = json!("g");
        reply["outcome"]["effects"]
            .as_object_mut()
            .unwrap()
            .remove("compensation");
        assert!(!matches_reply(MUTATE_DIRECTORY, req, &reply));
        let mut request = req.clone();
        request["change"] = json!({"action":"rename","name":"P"});
        reply = golden["result"].clone();
        reply["action"] = json!("rename");
        reply["outcome"]["effects"]["removed"] = json!([]);
        reply["outcome"]["effects"]["group"]["conditions"]["address"] = Value::Null;
        assert!(!matches_reply(MUTATE_DIRECTORY, &request, &reply));
        reply["outcome"]["effects"]["group"]["name"] = json!("P");
        assert!(matches_reply(MUTATE_DIRECTORY, &request, &reply));
    }
    #[test]
    fn directory_strict_frames() {
        let req = json!({"version":"v1","scope":"s","target":"t","operation":1,"change":{"action":"removeGroup"}});
        assert!(request(MUTATE_DIRECTORY, &req));
        for patch in [
            json!({"version":"v2"}),
            json!({"change":{"action":"removeGroup","model":"m"}}),
            json!({"change":{}}),
            json!({"operation":0}),
            json!({"change":{"action":"rename","name":null}}),
            json!({"change":{"action":"copyRow"}}),
        ] {
            let mut bad = req.clone();
            bad.as_object_mut()
                .unwrap()
                .extend(patch.as_object().unwrap().clone());
            assert!(!request(MUTATE_DIRECTORY, &bad));
        }
        assert!(!frame(
            br#"{"jsonrpc":"2.0","id":1,"method":"m","params":{"name":"a","na\u006de":"b"}}"#,
            false
        ));
        assert!(!frame(
            br#"{"jsonrpc":"2.0","id":1,"result":{"scope":"a","sc\u006fpe":"b"}}"#,
            true
        ));
        assert!(!frame(&vec![b' '; 16385], false));
        let res = json!({"version":"v1","scope":"s","target":"t","operation":1,"action":"removeGroup","outcome":{"status":"rejected","reason":"stale"}});
        assert!(matches_reply(MUTATE_DIRECTORY, &req, &res));
        for key in ["target", "scope", "operation", "action"] {
            let mut bad = res.clone();
            bad[key] = json!("wrong");
            assert!(!matches_reply(MUTATE_DIRECTORY, &req, &bad));
        }
    }
}
