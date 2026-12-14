//! Client-owned disposable search corpus for the Bot directory RPC.

use crate::{
    BotDirectory, BotListItem, MemoryStore, SessionSupervisor,
    directory::DirectorySearch,
    memory::MemorySearch,
    now_iso, parse_iso_ms,
    search_cache::SearchSourceCache,
    search_index::{
        ConversationSearchHit, PartitionedSearchIndex, SearchPartition,
        collect_conversation_search_documents,
    },
};
use peer_store::SourceRevision;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    fs,
    io::{self, BufRead, BufReader, Read},
    path::{Path, PathBuf},
    sync::Arc,
};

type PlanRows = Vec<(String, Value)>;

fn goal_plan_index(directory: &Path) -> io::Result<PlanRows> {
    let reader = BufReader::new(fs::File::open(directory.join("index.jsonl"))?);
    let mut seen = HashSet::new();
    let mut rows = Vec::new();
    for line in reader.lines() {
        let line = line?;
        let Ok(row) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        let Some(id) = row["planId"].as_str().filter(|id| valid_plan_id(id)) else {
            continue;
        };
        if seen.insert(id.to_owned()) {
            rows.push((id.to_owned(), row));
        }
    }
    Ok(rows)
}

fn valid_plan_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 255
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        && id != "."
        && id != ".."
}

// Legacy files can contain tens of megabytes of traces. Stream the top-level
// projection and let serde skip fields outside the requested view.
#[cfg(test)]
thread_local! {
    static PLAN_SCAN_BYTES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

const MAX_PLAN_SCAN_BYTES: u64 = 256 * 1024 * 1024;
pub(crate) fn read_plan_projection<T: DeserializeOwned>(path: &Path) -> io::Result<T> {
    let initial = fs::symlink_metadata(path)?;
    if !initial.is_file() || initial.len() > MAX_PLAN_SCAN_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "goal plan exceeds the read budget or is not a regular file",
        ));
    }
    let stamp = peer_store::file_stat_token(&initial);
    let file = fs::File::open(path)?;
    if peer_store::file_stat_token(&file.metadata()?) != stamp {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "goal plan replaced during read",
        ));
    }
    let mut reader = BufReader::new(file.take(MAX_PLAN_SCAN_BYTES + 1));
    let plan = serde_json::from_reader(&mut reader)?;
    #[cfg(test)]
    PLAN_SCAN_BYTES
        .with(|bytes| bytes.set(bytes.get() + MAX_PLAN_SCAN_BYTES + 1 - reader.get_ref().limit()));
    if reader.get_ref().limit() != MAX_PLAN_SCAN_BYTES + 1 - initial.len()
        || peer_store::file_stat_token(&fs::symlink_metadata(path)?) != stamp
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "goal plan changed during read",
        ));
    }
    Ok(plan)
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct PlanOrigin {
    workspace_id: Option<String>,
    session_id: Option<String>,
    parent_conversation_id: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct PlanSummary {
    plan_id: Option<String>,
    conversation_id: Option<String>,
    status: Option<String>,
    updated_at: Option<String>,
    title: Option<String>,
    origin_workspace_path: Option<String>,
    target_workspace_path: Option<String>,
    workspace_path: Option<String>,
    delegation_origin: Option<PlanOrigin>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct PlanHistory {
    plan_id: Option<String>,
    conversation_id: Option<String>,
    status: Option<String>,
    updated_at: Option<String>,
    title: Option<String>,
    origin_workspace_path: Option<String>,
    target_workspace_path: Option<String>,
    workspace_path: Option<String>,
    delegation_origin: Option<PlanOrigin>,
    goal: Option<String>,
    runner: Option<PlanRunner>,
    #[serde(default)]
    tasks: Vec<PlanTask>,
}

#[derive(Deserialize, Serialize)]
struct PlanRunner {
    status: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct PlanTask {
    status: Option<String>,
    #[serde(default)]
    subtasks: Vec<PlanTask>,
}

/// Index metadata narrows body reads. Old index rows without the selection
/// field still get a streamed body lookup. The body confirms current scope.
pub struct GoalPlanIndex {
    directory: PathBuf,
    rows: PlanRows,
}

impl GoalPlanIndex {
    pub fn read(data_home: &Path) -> io::Result<Self> {
        let directory = data_home.join("goal-plans");
        let rows = match goal_plan_index(&directory) {
            Ok(rows) => rows,
            Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(error) => return Err(error),
        };
        Ok(Self { directory, rows })
    }

    pub fn latest_active(&self, conversation: &str, active: &[&str]) -> io::Result<Option<Value>> {
        let mut newest: Option<Value> = None;
        for (id, row) in &self.rows {
            if row.get("conversationId").is_some()
                && row["conversationId"].as_str() != Some(conversation)
            {
                continue;
            }
            let plan = match read_plan_projection::<PlanSummary>(
                &self.directory.join(format!("{id}.json")),
            ) {
                Ok(plan) => serde_json::to_value(plan)?,
                Err(error) if error.kind() == io::ErrorKind::NotFound => row.clone(),
                Err(error) if row["conversationId"].as_str() == Some(conversation) => {
                    return Err(error);
                }
                Err(_) => continue,
            };
            if plan["conversationId"].as_str() != Some(conversation)
                || !plan["status"]
                    .as_str()
                    .is_some_and(|status| active.contains(&status))
            {
                continue;
            }
            if newest.as_ref().is_none_or(|previous| {
                plan["updatedAt"].as_str().unwrap_or("")
                    >= previous["updatedAt"].as_str().unwrap_or("")
            }) {
                newest = Some(plan);
            }
        }
        Ok(newest)
    }

    pub fn workspace_plans<'a>(
        &'a self,
        folder: &'a str,
        history_ids: &'a HashSet<String>,
    ) -> impl Iterator<Item = Value> + 'a {
        self.rows.iter().filter_map(move |(id, row)| {
            let has_paths = row.get("targetWorkspacePath").is_some()
                && row.get("originWorkspacePath").is_some();
            let row_path = row["targetWorkspacePath"]
                .as_str()
                .filter(|path| !path.is_empty())
                .or_else(|| {
                    row["originWorkspacePath"]
                        .as_str()
                        .filter(|path| !path.is_empty())
                })
                .or_else(|| row["workspacePath"].as_str());
            if has_paths
                && row.get("conversationId").is_some()
                && row_path.unwrap_or("") != folder
                && !row["conversationId"]
                    .as_str()
                    .is_some_and(|id| history_ids.contains(id))
            {
                return None;
            }
            match read_plan_projection::<PlanHistory>(&self.directory.join(format!("{id}.json"))) {
                Ok(plan) => serde_json::to_value(plan).ok(),
                Err(_) => Some(row.clone()),
            }
        })
    }
}

struct GoalSearch {
    index: SearchSourceCache<(), SourceRevision, PlanRows>,
    plans: SearchSourceCache<String, (SourceRevision, Value), SearchPartition>,
}

impl Default for GoalSearch {
    fn default() -> Self {
        Self {
            index: SearchSourceCache::new(4 * 1024 * 1024),
            plans: SearchSourceCache::new(4 * 1024 * 1024),
        }
    }
}

impl GoalSearch {
    fn collect(
        &mut self,
        home: &Path,
        active_bots: &HashSet<&str>,
        parts: &mut Vec<(String, Arc<SearchPartition>)>,
    ) {
        let directory = home.join("goal-plans");
        let path = directory.join("index.jsonl");
        let revision = SourceRevision::read(&path).ok();
        let rows = revision
            .as_ref()
            .and_then(|stamp| self.index.get(&(), stamp, |_| true))
            .unwrap_or_else(|| {
                let loaded = goal_plan_index(&directory);
                let complete =
                    loaded.is_ok() || revision.as_ref().is_some_and(SourceRevision::is_missing);
                let rows = Arc::new(loaded.unwrap_or_default());
                if let Some(stamp) = revision
                    && complete
                    && SourceRevision::read(&path).as_ref() == Ok(&stamp)
                {
                    let bytes = (stamp.size() as usize).saturating_mul(12);
                    self.index.insert((), stamp, Arc::clone(&rows), bytes);
                }
                rows
            });

        for (id, row) in rows.iter() {
            let path = directory.join(format!("{id}.json"));
            let observed = SourceRevision::read(&path)
                .ok()
                .map(|revision| (revision, row.clone()));
            let partition = observed
                .as_ref()
                .and_then(|stamp| self.plans.get(id, stamp, |_| true))
                .unwrap_or_else(|| {
                    let plan = read_plan_projection::<PlanSummary>(&path);
                    let complete = plan.is_ok()
                        || observed
                            .as_ref()
                            .is_some_and(|(stamp, _)| stamp.is_missing());
                    let plan = plan.ok().and_then(|plan| serde_json::to_value(plan).ok());
                    let partition = task_partition(plan.as_ref().unwrap_or(row));
                    if let Some(stamp) = observed
                        && complete
                        && SourceRevision::read(&path).as_ref() == Ok(&stamp.0)
                    {
                        let bytes = partition
                            .bytes()
                            .saturating_add(row.to_string().len().saturating_mul(12));
                        self.plans
                            .insert(id.clone(), stamp, Arc::clone(&partition), bytes);
                    }
                    partition
                });
            if partition
                .workspace_id()
                .is_some_and(|ws| active_bots.contains(ws))
            {
                parts.push((format!("task-plan:{id}"), partition));
            }
        }
        self.index.finish_pass();
        self.plans.finish_pass();
    }
}

fn task_partition(plan: &Value) -> Arc<SearchPartition> {
    let origin = &plan["delegationOrigin"];
    let task = json!({
        "workspaceId": origin["workspaceId"],
        "sessionId": origin["sessionId"],
        "title": plan["title"],
        "updatedAt": plan["updatedAt"],
    });
    SearchPartition::new(collect_conversation_search_documents(
        &[],
        &[],
        &[task],
        &[],
    ))
}

pub struct BotSearch {
    data_home: PathBuf,
    directory: DirectorySearch,
    goals: GoalSearch,
    memories: MemorySearch,
    index: PartitionedSearchIndex,
}

impl BotSearch {
    pub fn new(data_home: &Path) -> Self {
        Self {
            data_home: data_home.to_owned(),
            directory: DirectorySearch::default(),
            goals: GoalSearch::default(),
            memories: MemorySearch::default(),
            index: PartitionedSearchIndex::default(),
        }
    }

    pub fn search(
        &mut self,
        query: &str,
        workspace_id: Option<&str>,
        limit: usize,
    ) -> (Vec<BotListItem>, Vec<ConversationSearchHit>) {
        self.search_domain(query, workspace_id, limit, false)
    }

    pub(crate) fn search_domain(
        &mut self,
        query: &str,
        workspace_id: Option<&str>,
        limit: usize,
        messages_only: bool,
    ) -> (Vec<BotListItem>, Vec<ConversationSearchHit>) {
        let data_home = &self.data_home;
        if messages_only && let Some(workspace) = workspace_id {
            let parts = self
                .directory
                .messages(&BotDirectory::new(data_home), workspace);
            return (
                vec![],
                self.index
                    .search_kinds(parts, query, workspace_id, Some(&["message"]), limit)
                    .unwrap_or_default(),
            );
        }
        let sessions = SessionSupervisor::new(data_home, None).list_all_bot_sessions();
        let mut parts = Vec::new();
        let rows = self.directory.collect(
            &BotDirectory::new(data_home),
            &sessions,
            parse_iso_ms(&now_iso()).unwrap_or(0),
            &mut parts,
        );
        let active_bots = rows
            .iter()
            .map(|row| row.item.workspace_id.as_str())
            .collect();
        if messages_only {
            return (
                vec![],
                self.index
                    .search_kinds(parts, query, workspace_id, Some(&["message"]), limit)
                    .unwrap_or_default(),
            );
        }
        self.goals.collect(data_home, &active_bots, &mut parts);
        let hits = self.memories.with_partitions(
            &MemoryStore::new(data_home),
            workspace_id,
            &active_bots,
            parse_iso_ms(&now_iso()).unwrap_or(0),
            |memory| {
                parts.extend(memory);
                self.index
                    .search(parts, query, workspace_id, limit)
                    .unwrap_or_default()
            },
        );
        let (items, _) = BotDirectory::filter_projected_rows(rows, Some(query), false);
        (items, hits)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        BotProfileStore, CreateBotProfile, atomic_write, memory::migration::open_memory_governance,
    };
    use peer_protocol::memory::{MemoryErrorCode, MemoryRef, MemoryRevision, MemoryScopeKey};
    use std::io::Write;

    const WS: &str = "ws-search";
    const AT: &str = "2026-12-01T01:00:00.000Z";

    fn write_rows(path: &Path, rows: &[Value]) {
        let content = rows
            .iter()
            .map(|row| format!("{row}\n"))
            .collect::<String>();
        atomic_write(path, content.as_bytes()).unwrap();
    }

    fn create_bot(home: &Path, workspace: &str, conversation: &str, name: &str) {
        let profiles = BotProfileStore::new(home);
        profiles
            .create(&CreateBotProfile {
                workspace_id: workspace,
                display_name: name,
                managed: false,
                agent_conversation_id: conversation,
                avatar_salt: "",
            })
            .unwrap();
    }

    fn message(id: &str, content: &str) -> Value {
        json!({
            "id": id, "role": "assistant", "kind": "agent_reply",
            "content": content, "createdAt": AT,
        })
    }

    #[test]
    fn conversation_plan_lookup_skips_unrelated_large_bodies_and_reads_legacy_matches() {
        let home = tempfile::tempdir().unwrap();
        let directory = home.path().join("goal-plans");
        fs::create_dir(&directory).unwrap();
        let mut index = fs::File::create(directory.join("index.jsonl")).unwrap();
        let block = vec![b'x'; 1024 * 1024];
        for index_no in 0..1808 {
            let id = format!("plan-{index_no}");
            let mut body = fs::File::create(directory.join(format!("{id}.json"))).unwrap();
            if index_no < 2 {
                write!(
                    body,
                    r#"{{"planId":"{id}","conversationId":"unrelated","trace":""#
                )
                .unwrap();
                for _ in 0..21 {
                    body.write_all(&block).unwrap();
                }
                body.write_all(&[b'"', b'}', 10]).unwrap();
                writeln!(
                    index,
                    "{}",
                    json!({"planId":id,"conversationId":"unrelated"})
                )
                .unwrap();
            } else if index_no == 2 {
                let matched = json!({"planId":id,"conversationId":"target","status":"executing","updatedAt":AT,
                    "delegationOrigin":{"workspaceId":WS,"sessionId":"session","parentConversationId":"parent"}});
                write!(body, "{matched}").unwrap();
                // Legacy index rows have no conversation identity.
                writeln!(index, "{}", json!({"planId":id})).unwrap();
            } else {
                write!(body, "{{}}").unwrap();
                writeln!(
                    index,
                    "{}",
                    json!({"planId":id,"conversationId":"unrelated"})
                )
                .unwrap();
            }
        }
        let started = std::time::Instant::now();
        PLAN_SCAN_BYTES.with(|bytes| bytes.set(0));
        let plans = GoalPlanIndex::read(home.path()).unwrap();
        let first = plans
            .latest_active("target", &["executing"])
            .unwrap()
            .unwrap();
        assert_eq!(first["delegationOrigin"]["parentConversationId"], "parent");
        assert_eq!(first["delegationOrigin"]["workspaceId"], WS);
        assert!(
            plans
                .latest_active("absent", &["executing"])
                .unwrap()
                .is_none()
        );
        let read = PLAN_SCAN_BYTES.with(|bytes| bytes.get());
        assert_eq!(
            read,
            2 * fs::metadata(directory.join("plan-2.json")).unwrap().len()
        );
        eprintln!(
            "goal index: 1808 plans, 42 MiB of unrelated bodies, scanned {read} body bytes in {:?}",
            started.elapsed()
        );
        fs::write(directory.join("plan-2.json"), b"partial").unwrap();
        writeln!(
            index,
            "{}",
            json!({"planId":"corrupt", "conversationId":"target"})
        )
        .unwrap();
        fs::write(directory.join("corrupt.json"), b"partial").unwrap();
        assert!(
            GoalPlanIndex::read(home.path())
                .unwrap()
                .latest_active("target", &["executing"])
                .is_err()
        );
    }

    #[test]
    fn search_reuses_verified_sources_and_diffs_message_task_and_workspace_changes() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        create_bot(home, WS, "chat", "Search assistant");
        create_bot(home, "quiet", "other-chat", "Quiet assistant");
        let index = home.join("conversations/index.jsonl");
        write_rows(
            &index,
            &[
                json!({"id":"chat","title":"Chat","createdAt":AT}),
                json!({"id":"other-chat","title":"Other","createdAt":AT}),
            ],
        );
        let chat = home.join("conversations/chat.jsonl");
        let sidecar = home.join("conversations/chat.stream.json");
        let mut rows = vec![
            message("a", "Multi word needle"),
            message("b", "Multi word needle"),
            message("dup", "retired text"),
            message("dup", "Multi word needle"),
        ];
        rows.extend((0..20).map(|i| message(&format!("m-{i}"), "ordinary words")));
        write_rows(&chat, &rows);
        let mut scoped = BotSearch::new(home);
        let expected = BotSearch::new(home)
            .search_domain("needle", None, 50, true)
            .1;
        for _ in 0..8 {
            let hits = scoped.search_domain("needle", Some(WS), 50, true).1;
            assert_eq!(json!(hits), json!(expected));
        }
        assert_eq!(scoped.index.rebuilds, 1);
        assert_eq!(scoped.directory.history_reads, [WS]);
        assert!(
            scoped
                .search_domain("needle", Some("quiet"), 50, true)
                .1
                .is_empty()
        );
        let goal = home.join("goal-plans/plan-a.json");
        let goal_index = home.join("goal-plans/index.jsonl");
        write_rows(
            &goal_index,
            &[json!({"planId":"plan-a","title":"fallback",
            "delegationOrigin": {"workspaceId": WS, "sessionId": "task-a"}})],
        );
        let write_goal = |title: &str| {
            atomic_write(
                &goal,
                json!({
                    "planId":"plan-a", "title": title,
                    "delegationOrigin":{"workspaceId": WS, "sessionId": "task-a"},
                })
                .to_string()
                .as_bytes(),
            )
            .unwrap()
        };
        write_goal("delivery notes");
        let mut search = BotSearch::new(home);
        let (_, initial) = search.search("MULTI word", None, 50);
        assert_eq!(
            initial
                .iter()
                .map(|hit| hit.message_id.as_deref().unwrap())
                .collect::<Vec<_>>(),
            ["a", "b", "dup"]
        );
        for needle in [
            "Mu",
            "MULTI word",
            "m",
            "delivery notes",
            "",
            "retired text",
        ] {
            assert_eq!(
                search.search(needle, None, 50),
                BotSearch::new(home).search(needle, None, 50)
            );
        }
        assert_eq!(search.index.rebuilds, 1);
        assert_eq!(search.index.last_delta, (0, 0));
        assert!(search.search("retired text", None, 50).1.is_empty());

        let changed = |search: &mut BotSearch, query: &str| {
            let current = search.search(query, None, 50);
            assert_eq!(current, BotSearch::new(home).search(query, None, 50));
            assert_eq!(search.index.rebuilds, 1);
            current.1
        };
        rows[0]["content"] = json!("Patch word needle");
        write_rows(&chat, &rows); // Same byte count and an atomic inode replacement.
        assert_eq!(
            changed(&mut search, "Patch word")[0].message_id.as_deref(),
            Some("a")
        );
        assert_eq!(search.index.last_delta, (0, 1));
        assert_eq!(
            scoped
                .search_domain("Patch word", Some(WS), 50, true)
                .1
                .len(),
            1
        );

        let mut body = fs::OpenOptions::new().append(true).open(&chat).unwrap();
        writeln!(body, "{}", message("added", "brand new row")).unwrap();
        drop(body);
        assert_eq!(
            changed(&mut search, "brand new")[0].message_id.as_deref(),
            Some("added")
        );
        assert!(search.index.last_delta.1 >= 1);

        write_rows(&chat, &rows);
        assert!(changed(&mut search, "brand new").is_empty());
        assert_eq!(search.index.last_delta.0, 1);

        atomic_write(
            &sidecar,
            json!({"version": 1, "messageId":"b",
            "patch":{"content":"Live stream patch"}})
            .to_string()
            .as_bytes(),
        )
        .unwrap();
        assert_eq!(
            changed(&mut search, "stream patch")[0]
                .message_id
                .as_deref(),
            Some("b")
        );
        fs::remove_file(&sidecar).unwrap();
        assert!(changed(&mut search, "stream patch").is_empty());

        write_goal("weekly report");
        assert!(changed(&mut search, "delivery notes").is_empty());
        assert_eq!(search.index.last_delta, (0, 1));
        assert_eq!(search.search("weekly report", None, 50).1.len(), 1);
        fs::remove_dir_all(home.join("projects").join(WS)).unwrap();
        assert!(
            scoped
                .search_domain("Patch word", Some(WS), 50, true)
                .1
                .is_empty()
        );
        assert!(search.search("weekly report", None, 50).1.is_empty());
        assert!(search.search("MULTI word", None, 50).1.is_empty());
        assert_eq!(search.search("", None, 50).0.len(), 1);
    }

    fn write_policy(home: &Path, global: Value, project: Value) {
        atomic_write(
            &home.join("settings.json"),
            json!({
                "memory": {"enabled": global}
            })
            .to_string()
            .as_bytes(),
        )
        .unwrap();
        let path = home.join("projects").join(WS).join("profile.json");
        let mut profile: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        profile["memoryEnabled"] = project;
        atomic_write(&path, profile.to_string().as_bytes()).unwrap();
    }

    fn memory(id: &str, text: &str) -> Value {
        json!({
            "id": id, "workspaceId": WS, "scope": "project", "kind": "fact",
            "text": text, "trust": "verified", "sourceRefs": ["search-test-evidence"], "status":"active", "createdAt": AT, "updatedAt": AT,
        })
    }

    #[test]
    fn memory_cache_rechecks_status_policy_expiry_revocation_and_erase_before_query() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        create_bot(home, WS, "chat", "Assistant");
        let store = MemoryStore::new(home);
        let file = store.project_file(WS).unwrap();
        let mut expiring = memory("expiring", "hidden expiry");
        expiring["expiresAt"] = json!("2026-12-01T01:01:00.000Z");
        expiring["pinned"] = json!(true);
        let revoked = memory("revoked", "hidden revoked");
        let erased = memory("erased", "hidden erased");
        let inactive = memory("inactive", "hidden inactive");
        let mut edit = memory("edit", "hidden before");
        let rows = [
            expiring.clone(),
            revoked.clone(),
            erased.clone(),
            inactive.clone(),
            edit.clone(),
        ];
        write_rows(&file, &rows);

        let mut cache = MemorySearch::default();
        let mut index = PartitionedSearchIndex::default();
        let active_bots = HashSet::from([WS]);
        let at = parse_iso_ms(AT).unwrap();
        let mut search = |workspace, now, query| {
            cache.with_partitions(&store, workspace, &active_bots, now, |parts| {
                index
                    .search(parts, query, workspace, 50)
                    .unwrap()
                    .into_iter()
                    .map(|hit| hit.memory_id.unwrap())
                    .collect::<Vec<_>>()
            })
        };
        for workspace in [None, Some(WS)] {
            write_policy(home, json!(true), json!(true));
            assert_eq!(search(workspace, at, "hidden").len(), 5);
            assert_eq!(search(workspace, at + 1, "hidden").len(), 5);
            write_policy(home, json!(false), json!(true));
            assert!(search(workspace, at + 1, "hidden").is_empty());
            write_policy(home, json!(true), json!(false));
            assert!(search(workspace, at + 1, "hidden").is_empty());
            write_policy(home, json!(true), Value::Null);
            assert!(search(workspace, at + 1, "hidden").is_empty());
            write_policy(home, json!(true), json!(true));
            assert_eq!(search(workspace, at + 1, "hidden").len(), 5);
        }
        assert_eq!(search(None, at + 59_999, "expiry"), ["expiring"]);
        assert!(search(None, at + 60_000, "expiry").is_empty());
        assert_eq!(search(None, at + 59_999, "expiry"), ["expiring"]);

        edit["text"] = json!("hidden update");
        let mut inactive = inactive;
        inactive["status"] = json!("inactive");
        let mut deleted = expiring;
        deleted["status"] = json!("deleted");
        let mut appending = fs::OpenOptions::new().append(true).open(&file).unwrap();
        for row in [&edit, &inactive, &deleted, &memory("new", "hidden append")] {
            writeln!(appending, "{row}").unwrap();
        }
        drop(appending);
        assert!(search(None, at, "hidden before").is_empty());
        assert!(search(None, at, "hidden inactive").is_empty());
        assert!(search(None, at, "hidden expiry").is_empty());
        assert_eq!(search(None, at, "hidden update"), ["edit"]);
        assert_eq!(search(None, at, "hidden append"), ["new"]);

        let scope = MemoryScopeKey::project(WS).unwrap();
        let governance = open_memory_governance(home).unwrap();
        governance
            .revoke(
                &MemoryRef {
                    scope_key: scope.clone(),
                    id: "revoked".into(),
                    revision: MemoryRevision::from_bytes(b"old revision"),
                },
                MemoryErrorCode::Revoked,
                "search-test",
                &|| false,
            )
            .unwrap();
        assert!(search(None, at, "hidden revoked").is_empty());
        assert_eq!(search(None, at, "hidden erased"), ["erased"]);
        governance.mark_purged(&scope, "erased", &|| false).unwrap();
        assert!(search(None, at, "hidden erased").is_empty());
        assert!(search(Some(WS), at, "hidden erased").is_empty());
        assert_eq!(search(None, at, "hidden update"), ["edit"]);

        let format = home.join("project-runtime/memory-format.json");
        atomic_write(&format, b"invalid-format").unwrap();
        assert!(search(None, at, "hidden").is_empty());
        fs::remove_file(format).unwrap();
        assert_eq!(search(None, at, "hidden update"), ["edit"]);

        let mut bot_search = BotSearch::new(home);
        for workspace in [None, Some(WS)] {
            assert_eq!(bot_search.search("hidden update", workspace, 50).1.len(), 1);
        }
        BotProfileStore::new(home).archive(WS).unwrap();
        assert!(file.is_file());
        for workspace in [None, Some(WS)] {
            assert!(
                bot_search
                    .search("hidden update", workspace, 50)
                    .1
                    .is_empty()
            );
        }
        fs::remove_dir_all(home.join("projects").join(WS)).unwrap();
        assert!(search(None, at, "hidden").is_empty());
    }
}
