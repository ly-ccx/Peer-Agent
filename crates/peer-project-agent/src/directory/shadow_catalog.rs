use super::*;
use crate::CreateBotProfile;
use std::{fmt::Write, time::Instant};

#[test]
fn shadow_directory_catalog_and_registry() {
    let home = tempfile::tempdir().unwrap();
    crate::test_model::seed_injected_model(home.path());
    let root = home.path();
    let directory = BotDirectory::new(root);
    let seed = uuid::Uuid::new_v4().to_string();
    let (template, _) = directory
        .profiles
        .create(&CreateBotProfile {
            workspace_id: &seed,
            display_name: "seed",
            managed: false,
            agent_conversation_id: "seed",
            avatar_salt: "",
        })
        .unwrap();
    let mut entries = Vec::new();
    let mut index = String::new();
    let conversations = root.join("conversations");
    fs::create_dir_all(&conversations).unwrap();
    for i in 0..200 {
        let mut profile = template.clone();
        profile.workspace_id = if i == 0 {
            seed.clone()
        } else {
            uuid::Uuid::new_v4().to_string()
        };
        let id = format!("c{i}");
        profile.registration_id = Some(uuid::Uuid::new_v4().to_string());
        profile.agent_conversation_id = Some(id.clone());
        profile.display_name = format!("Bot {i}");
        if i == 0 {
            profile.kind = Some(crate::profile::BotKind::Global);
        }
        let path = directory.profiles.profile_file(&profile.workspace_id);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, serde_json::to_vec(&profile).unwrap()).unwrap();
        entries.push(json!({"workspaceId":profile.workspace_id,"path":format!("/p/{i}"),"realPath":format!("/p/{i}"),"createdAt":"2026-01-01","previousPaths":[]}));
        writeln!(
            &mut index,
            "{}",
            json!({"id":id,"workspaceId":profile.workspace_id,"role":"project_agent","mode":"project_agent","messageCount":120,"contentRevision":120})
        )
        .unwrap();
        let mut body = String::new();
        for j in 0..120 {
            let mut message = json!({"id":format!("m{j}"),"role":"assistant","kind":"agent_reply","content":format!("bot {i} reply {j}"),"createdAt":format!("2026-12-01T00:00:{:02}Z", i % 60)});
            if j == 119 && i < 2 {
                message["questionContext"] = json!("legacy question title");
                message["question"] = json!({"expiresAt": if i == 0 { "2099-01-01T00:00:00Z" } else { "2020-01-01T00:00:00Z" }});
            }
            writeln!(&mut body, "{message}").unwrap();
        }
        fs::write(conversations.join(format!("{id}.jsonl")), body).unwrap();
    }
    fs::write(conversations.join("index.jsonl"), index).unwrap();
    let registry = directory.registry.file_path();
    fs::write(
        registry,
        json!({"schemaVersion":1,"projects":entries}).to_string(),
    )
    .unwrap();
    let (_, _, question) = super::tests::import_history(root, &seed);
    let sessions = HashMap::new();
    let full = || directory.project_rows_with_history(&sessions, |_, _| {});
    let fast = || directory.project_rows(&sessions);
    let t = Instant::now();
    let oracle = full();
    let baseline = t.elapsed();
    assert_eq!(oracle.len(), 200);
    let t = Instant::now();
    DIRECTORY_BODY_ROWS.set(0);
    let first = fast();
    let cold = t.elapsed();
    assert_eq!(first, oracle);
    assert_eq!(DIRECTORY_BODY_ROWS.get(), 0);
    assert!(
        first
            .iter()
            .any(|row| row.item.preview.contains("bot 3 reply 119"))
    );
    // Independent catalog passes must not age or evict these verified histories.
    let other_home = tempfile::tempdir().unwrap();
    let other = BotDirectory::new(other_home.path());
    assert!(other.project_rows(&sessions).is_empty());
    assert!(other.project_rows(&sessions).is_empty());
    DIRECTORY_BODY_ROWS.set(0);
    let t = Instant::now();
    let second = fast();
    let warm = t.elapsed();
    assert_eq!(second, oracle);
    assert_eq!(DIRECTORY_BODY_ROWS.get(), 0);
    eprintln!("directory N=200x120 full={baseline:?} cold={cold:?} warm={warm:?}");
    let t = Instant::now();
    let expected: Vec<_> = entries
        .iter()
        .map(|e| {
            directory
                .registry
                .diagnostic_snapshot()
                .unwrap()
                .into_iter()
                .find(|r| r.workspace_id == e["workspaceId"])
                .unwrap()
                .path
        })
        .collect();
    let full_paths = t.elapsed();
    let t = Instant::now();
    let paths: Vec<_> = entries
        .iter()
        .map(|e| directory.workspace_path(e["workspaceId"].as_str().unwrap()))
        .collect();
    let cached_paths = t.elapsed();
    assert_eq!(expected, paths);
    eprintln!("registry N=200 full={full_paths:?} verified={cached_paths:?}");
    let changed = conversations.join("c3.jsonl");
    let prior = fs::read_to_string(&changed).unwrap();
    fs::write(
        &changed,
        prior.replace("bot 3 reply 119", "bot 3 reply NEW"),
    )
    .unwrap();
    DIRECTORY_BODY_ROWS.set(0);
    let revised = fast();
    assert_eq!(DIRECTORY_BODY_ROWS.get(), 0);
    assert_eq!(
        revised, oracle,
        "physical logs no longer supply the live preview"
    );
    let w = entries[3]["workspaceId"].as_str().unwrap();
    let bot = directory.profiles.read(w).unwrap().registration_id.unwrap();
    let k = peer_store::matter::v10::MatterKernelV10::open_live(root).unwrap();
    let l = k.logical_for_bot(w, &bot).unwrap().unwrap();
    super::tests::append_digest(root, w, &bot, &l);
    let updated = fast();
    assert_eq!(updated, full());
    assert!(
        updated
            .iter()
            .any(|row| row.item.preview.contains("Second reply"))
    );
    let request = crate::SubmitInputRequest {
        workspace_id: &seed,
        input_id: "queued-answer",
        surface: "desktop",
        text: "yes",
        anchor_refs: vec![],
        quote_refs: vec![],
        task_refs: vec![],
        attachment_refs: vec![],
        attachments: vec![],
        answer_to: Some(format!("card:question:reply:{question}")),
        history_ref: None,
        history_snapshot_id: None,
        history_confirmed: None,
    };
    crate::NativeProjectHost::new(root, "test", None)
        .unwrap()
        .submit_user_input_full(&request)
        .unwrap();
    let with_answer = fast();
    assert_eq!(with_answer, full());
    assert_eq!(
        with_answer
            .iter()
            .find(|row| row.item.profile.workspace_id == seed)
            .unwrap()
            .item
            .state
            .needs_you,
        0
    );
    let bootstrap = root.join("projects/global-bot-bootstrap.json");
    for complete in [false, true] {
        fs::write(
            &bootstrap,
            json!({"workspaceId":seed,"conversationId":"c0","created":true,"complete":complete})
                .to_string(),
        )
        .unwrap();
        let rows = fast();
        assert_eq!(rows, full());
        assert_eq!(
            rows.iter().any(|r| r.item.profile.workspace_id == seed),
            complete
        );
    }
    directory
        .mark_read(&seed, Some("2099-01-01T00:00:00Z"))
        .unwrap();
    assert_eq!(fast(), full());
    fs::write(conversations.join("c0.stream.json"),json!({"version":1,"messageId":"m119","patch":{"content":"changed","question":{"answered":true}}}).to_string()).unwrap();
    assert_eq!(fast(), full());
    directory
        .profiles
        .archive(entries[1]["workspaceId"].as_str().unwrap())
        .unwrap();
    assert_eq!(fast(), full());
    let sorted = directory.list(&sessions);
    let sorted_oracle = BotDirectory::filter_projected_rows(full(), None, false).0;
    assert_eq!(sorted, sorted_oracle);
    fs::write(registry, b"{corrupt").unwrap();
    assert_eq!(directory.workspace_path(&seed), "");
}
