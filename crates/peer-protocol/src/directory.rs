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
        && obj.contains_key("id")
        && if reply {
            obj.len() == 3 && (obj.contains_key("result") != obj.contains_key("error"))
        } else {
            obj.len() == 4 && obj.contains_key("params") && obj.contains_key("method")
        }
}
pub fn request(method: &str, input: &Value) -> bool {
    match method {
        READ_DIRECTORY => serde_json::from_value::<DirectoryRead>(input.clone()).is_ok(),
        MUTATE_DIRECTORY => {
            serde_json::from_value::<DirectoryMutation>(input.clone()).is_ok_and(|req| {
                req.operation > 0
                    && !req.scope.is_empty()
                    && !req.target.is_empty()
                    && req.target.len() <= 64
                    && req.scope.len() <= 64
            })
        }
        _ => false,
    }
}
pub fn matches_reply(method: &str, input: &Value, output: &Value) -> bool {
    match method {
        READ_DIRECTORY => {
            serde_json::from_value::<DirectoryView>(output.clone()).is_ok_and(|reply| match reply {
                DirectoryView::ReadOnly { groups, .. } => groups.iter().all(|g| {
                    g.conditions == Conditions::default()
                        && g.rows.iter().all(|r| r.conditions == Conditions::default())
                }),
                DirectoryView::Conditional {
                    scope,
                    next_operation,
                    actions,
                    create,
                    ..
                } => {
                    !scope.is_empty()
                        && next_operation > 0
                        && !create.is_empty()
                        && !actions.is_empty()
                }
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
