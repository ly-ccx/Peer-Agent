//! Exercise the existing owner and handler, without attaching a desktop or
//! treating a draft snapshot as a send receipt.
use super::*;
use crate::daemon::acceptance::tests::Serving;
use std::fs;

const RED: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jRZkAAAAASUVORK5CYII=";
const BLUE: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

fn image(id: &str, data: &str) -> Value {
    json!({"id":id,"name":"same.png","kind":"image","mimeType":"image/png",
        "size":68,"sourceKind":"user_upload","dataUrl":format!("data:image/png;base64,{data}")})
}

#[tokio::test]
async fn pending_original_and_later_edit_require_intact_blobs() {
    let (home, engine) = Serving::start("0.1.0-test").await;
    let workspace = tempfile::tempdir().unwrap();
    let ctx = engine.context_for_client(0);
    assert!(!ctx.input_negotiated() && !ctx.receipt_negotiated());
    let created = crate::project_bot_live::handle_create(
        &ctx,
        json!({"path":workspace.path(),"displayName":"Draft"}),
    )
    .await
    .unwrap();
    let ws = created["workspaceId"].as_str().unwrap();
    let read = || {
        handle_bot_read_input_draft(&ctx, json!({"workspaceId":ws,"surface":"desktop"})).unwrap()
    };
    let mut request = json!({
        "workspaceId":ws,"surface":"desktop","revision":0,
        "uploads":[image("a",RED),image("b",BLUE)],
        "draft":{"text":"","attachmentIds":[]},
        "pending":[{"inputId":"inp-B","text":"  B\n  ","createdAt":"2026-12-28T01:00:00.000Z",
            "quoteRefs":["q"],"attachmentIds":["a","b"]}]
    });
    let write = |r: &Value| handle_bot_write_input_draft(&ctx, r.clone()).unwrap();
    assert_eq!(write(&request)["revision"], 1);
    request["revision"] = json!(1);
    request["draft"] = json!({"text":" C ","attachmentIds":["a","c"]});
    request["uploads"] = json!([image("c", RED)]);
    assert_eq!(write(&request)["revision"], 2);
    assert_eq!(write(&request)["code"], "DRAFT_CONFLICT");
    let response = read();
    let snapshot = &response["snapshot"];
    assert_eq!(snapshot["revision"], 2);
    assert_eq!(snapshot["draft"]["text"], " C ");
    assert_eq!(
        snapshot["draft"]["attachments"],
        json!([image("a", RED), image("c", RED)])
    );
    assert_eq!(snapshot["pending"].as_array().unwrap().len(), 1);
    let b = &snapshot["pending"][0];
    assert_eq!(b["inputId"], "inp-B");
    assert_eq!(b["text"], "  B\n  ");
    assert_eq!(b["quoteRefs"], json!(["q"]));
    assert_eq!(b["attachments"], json!([image("a", RED), image("b", BLUE)]));
    let root = home.path().join("project-runtime").join(ws);
    let index = root.join("input-drafts/desktop.json");
    let original = fs::read(&index).unwrap();
    let stored: Value = serde_json::from_slice(&original).unwrap();
    let digest = stored["uploads"]["b"].as_str().unwrap();
    let blob = root
        .join("input-draft-blobs")
        .join(format!("{digest}.json"));
    let bytes = fs::read(&blob).unwrap();
    fs::write(&blob, serde_json::to_vec(&image("b", RED)).unwrap()).unwrap();
    let swapped = read();
    assert_eq!(swapped["code"], "DRAFT_UNAVAILABLE");
    assert!(swapped.get("snapshot").is_none());
    fs::remove_file(&blob).unwrap();
    assert_eq!(read()["code"], "DRAFT_UNAVAILABLE");
    assert_eq!(fs::read(&index).unwrap(), original);
    fs::write(blob, bytes).unwrap();
    assert_eq!(read(), response);
    let mut duplicate = stored.clone();
    duplicate["pending"]
        .as_array_mut()
        .unwrap()
        .push(stored["pending"][0].clone());
    fs::write(&index, serde_json::to_vec(&duplicate).unwrap()).unwrap();
    assert_eq!(read()["code"], "INVALID_DRAFT");
    let mut repeated = stored;
    repeated["pending"][0]["attachmentIds"] = json!(["a", "a"]);
    fs::write(&index, serde_json::to_vec(&repeated).unwrap()).unwrap();
    assert_eq!(read()["code"], "DRAFT_UNAVAILABLE");
    fs::write(&index, original).unwrap();
    assert_eq!(read(), response);
    home.finish().await;
}
