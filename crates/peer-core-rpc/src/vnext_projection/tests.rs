use super::*;
#[test]
fn vnext_projection_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let mut k = MatterKernelV10::open_isolated(dir.path()).unwrap();
    let f = peer_store::matter::v10::Fence {
        workspace: "w",
        owner: "host",
        generation: 1,
        now: 1,
    };
    let l = k.initialize_workspace(f, 100, "b").unwrap();
    k.enqueue_input(
        peer_store::matter::v10::Operation {
            fence: f,
            key: "input",
        },
        &l,
        "i",
        "hello",
    )
    .unwrap();
    let svc = VNextProjectionService {
        kernel: &k,
        principal: Main {
            workspace: "w",
            bot: "b",
            logical: &l,
        },
    };
    let mut req = json!({"jsonrpc":"2.0","id":1,"method":"project.bot.readProjectionV1","params":{"workspaceId":"w","botId":"b","logicalConversationId":l,"limit":5,"locale":"zh"}});
    let mut res = svc.call(req.clone(), vec![]);
    let snapshot: ReadProjectionV1Response = serde_json::from_value(res["result"].clone()).unwrap();
    assert_eq!(snapshot.attempts.len(), 1);
    assert_eq!(res["result"]["schemaVersion"], 1);
    res["result"]["attempts"][0]["state"] = json!("future");
    assert!(serde_json::from_value::<ReadProjectionV1Response>(res["result"].clone()).is_err());
    req["params"]["botId"] = json!("other");
    assert_eq!(svc.call(req.clone(), vec![])["error"]["code"], -32003);
    req["params"]["extra"] = json!(1);
    assert_eq!(svc.call(req.clone(), vec![])["error"]["code"], -32602);
    req["jsonrpc"] = json!("1.0");
    assert_eq!(svc.call(req, vec![])["error"]["code"], -32600);
}
