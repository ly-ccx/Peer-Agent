//! A signed delivery is a hint, never an authority for current PR state. Read
//! the exact object through the host's authorized, replay-capable GitHub port.
use super::*;
use std::sync::Arc;
pub type ReadSnapshot = dyn Fn(&str) -> Option<Snapshot> + Send + Sync;
pub struct Repository {
    pub name: String,
    pub id: u64,
    pub git_binding: Value,
    /// Returns a bounded API observation plus required-check and comment
    /// watermarks from the same head. No raw response is retained.
    pub read: Arc<ReadSnapshot>,
}
pub struct Snapshot {
    pub requested_url: String,
    pub final_url: String,
    pub status: u16,
    pub truncated: bool,
    pub content_type: String,
    pub object: Value,
    pub checks: Vec<Check>,
    pub latest_comment: u64,
    pub latest_review: u64,
}
pub struct Check {
    pub name: String,
    pub head: String,
    pub attempt: u64,
    pub conclusion: Option<String>,
}
fn positive(v: &Value) -> Result<u64, Value> {
    v.as_u64()
        .or_else(|| {
            let raw = v.as_str()?;
            if raw.starts_with('0') || !raw.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            raw.parse::<u64>().ok()
        })
        .filter(|n| (1..=MAX_SAFE).contains(n))
        .ok_or_else(invalid)
}
fn name(s: &str) -> bool {
    let mut parts = s.split('/');
    parts.clone().count() == 2
        && parts.all(|v| {
            !matches!(v, "" | "." | "..")
                && v.len() <= 100
                && v.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        })
}
fn events(v: &Value) -> Result<Value, Value> {
    let list = if let Some(s) = v.as_str() {
        s.split(',').map(Value::from).collect::<Vec<_>>()
    } else {
        v.as_array().cloned().ok_or_else(invalid)?
    };
    if list.is_empty()
        || list.len() > 6
        || list.iter().any(|v| {
            !matches!(
                v.as_str(),
                Some("ci_completed" | "conflict" | "merged" | "closed" | "review" | "comment")
            )
        })
    {
        return Err(invalid());
    }
    Ok(list.into())
}
fn conclusion(s: &str) -> bool {
    matches!(
        s,
        "success"
            | "failure"
            | "cancelled"
            | "skipped"
            | "neutral"
            | "timed_out"
            | "action_required"
            | "stale"
            | "startup_failure"
    )
}
fn ci(snapshot: &Snapshot, head: &str) -> Value {
    let mut set = vec![];
    for c in &snapshot.checks {
        let Some(outcome) = &c.conclusion else {
            return Value::Null;
        };
        if c.head != head || c.attempt == 0 || !conclusion(outcome) || c.name.is_empty() {
            return Value::Null;
        }
        set.push((&c.name, c.attempt, outcome));
    }
    if set.is_empty() {
        return Value::Null;
    }
    set.sort();
    json!({"digest":crate::sha256_json(&json!(set)),"attempt":set.iter().map(|c|c.1).max(),"conclusion":if set.iter().any(|c|!matches!(c.2.as_str(),"success"|"neutral"|"skipped")){"failure"}else{"success"}})
}
impl Repository {
    fn snapshot(&self, path: &str) -> Result<Snapshot, Value> {
        if !name(&self.name)
            || !crate::worktree::matter_github_repository(&self.git_binding, &self.name)
        {
            return Err(unavailable());
        }
        let url = format!("https://api.github.com/repos/{}/{path}", self.name);
        // Keep timed-out adapters from exhausting the host's thread budget.
        static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(8);
        let slot = SLOTS.try_acquire().map_err(|_| unavailable())?;
        let read = self.read.clone();
        let target = url.clone();
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("wait-github".into())
            .spawn(move || {
                let _slot = slot;
                let _ = tx.send(read(&target));
            })
            .map_err(|_| unavailable())?;
        let s = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .ok()
            .flatten()
            .ok_or_else(unavailable)?;
        if s.status != 200
            || s.requested_url != url
            || s.final_url != url
            || s.truncated
            || s.content_type.split(';').next() != Some("application/json")
            || s.object.to_string().len() > 128 * 1024
            || s.checks.len() > 256
        {
            return Err(unavailable());
        }
        Ok(s)
    }
    fn observe(&self, pr: bool, selector: &Value) -> Result<(Value, Value), Value> {
        let number = positive(if pr {
            &selector["number"]
        } else {
            &selector["runId"]
        })?;
        let attempt = if pr {
            0
        } else {
            positive(&selector["runAttempt"])?
        };
        let path = if pr {
            format!("pulls/{number}")
        } else {
            format!("actions/runs/{number}/attempts/{attempt}")
        };
        let s = self.snapshot(&path)?;
        let o = &s.object;
        let head = if pr {
            &o["head"]["sha"]
        } else {
            &o["head_sha"]
        };
        if !head
            .as_str()
            .is_some_and(|h| h.len() == 40 && h.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return Err(unavailable());
        }
        if pr {
            if o["number"] != number
                || o["base"]["repo"]["id"] != self.id
                || o["base"]["repo"]["full_name"] != self.name
                || !o["merged"].is_boolean()
                || !matches!(o["state"].as_str(), Some("open" | "closed"))
            {
                return Err(unavailable());
            }
            let filter = json!({"repositoryId":self.id,"prId":positive(&o["id"])?,"number":number,"headSha":head,"events":events(&selector["events"])?});
            let cursor = json!({"url":format!("https://github.com/{}/pull/{number}",self.name),"ci":ci(&s,head.as_str().unwrap()),"mergeable":o["mergeable"].as_bool(),"merged":o["merged"],"closed":o["state"]=="closed","review":s.latest_review,"comment":s.latest_comment});
            Ok((filter, cursor))
        } else {
            if o["repository"]["id"] != self.id
                || o["head_repository"]["id"] != self.id
                || o["id"] != number
                || o["run_attempt"] != attempt
            {
                return Err(unavailable());
            }
            let status = o["status"].as_str().ok_or_else(unavailable)?;
            if !matches!(
                status,
                "queued" | "requested" | "waiting" | "in_progress" | "pending" | "completed"
            ) || status == "completed" && !o["conclusion"].as_str().is_some_and(conclusion)
            {
                return Err(unavailable());
            }
            Ok((
                json!({"repositoryId":self.id,"runId":number,"runAttempt":attempt,"headSha":head,"workflowId":positive(&o["workflow_id"])?}),
                json!({"url":format!("https://github.com/{}/actions/runs/{number}/attempts/{attempt}",self.name),"status":status,"conclusion":o["conclusion"].as_str().filter(|s|conclusion(s))}),
            ))
        }
    }
}

pub(super) fn prepare(home: &Path, ws: &str, p: &Value, f: Value) -> Result<Source, Value> {
    let pr = p["kind"] == "pr";
    let q = if p.get("repo").is_some() { p } else { &f };
    let alias = q.get("repo").is_some();
    let fields = match (pr, alias) {
        (true, true) => &["repo", "pr", "events"][..],
        (false, true) => &["repo", "runId", "attempt"][..],
        (true, false) => &["repositoryId", "number", "prId", "headSha", "events"][..],
        (false, false) => &[
            "repositoryId",
            "runId",
            "runAttempt",
            "headSha",
            "workflowId",
        ][..],
    };
    if !fields.iter().all(|key| q.get(key).is_some())
        || f.as_object()
            .unwrap()
            .keys()
            .any(|key| !fields.contains(&key.as_str()))
        || (if pr {
            p.get("attempt").is_some() || p.get("runId").is_some()
        } else {
            p.get("pr").is_some() || p.get("events").is_some()
        })
    {
        return Err(invalid());
    }
    let selector = if pr {
        json!({"number":positive(q.get("pr").unwrap_or(&q["number"]))?,"events":events(&q["events"])?})
    } else {
        json!({"runId":positive(&q["runId"])?,"runAttempt":positive(q.get("attempt").unwrap_or(&q["runAttempt"]))?})
    };
    if alias && !q["repo"].as_str().is_some_and(name) {
        return Err(invalid());
    }
    let (key, repo) = webhook::repository(home, ws, q).ok_or_else(unavailable)?;
    let (filter, cursor) = repo.observe(pr, &selector)?;
    if !alias && filter != f {
        return Err(invalid());
    }
    if !pr && cursor["status"] == "completed" {
        let mut err = failure("ALREADY_TERMINAL");
        err["details"]["status"] = cursor["conclusion"].clone();
        err["details"]["handle"] = cursor["url"].clone();
        return Err(err);
    }
    Ok(Source {
        key,
        filter,
        cursor,
    })
}
pub(super) fn refresh(repo: &Repository, w: &mut EventWait) -> Result<Option<Value>, Value> {
    let (filter, cursor) = repo.observe(w.kind == "pr", &w.filter_json)?;
    Ok(advance(w, filter, cursor))
}
pub(super) fn advance(w: &mut EventWait, filter: Value, mut new: Value) -> Option<Value> {
    let f = &w.filter_json;
    if w.kind == "workflow_run" {
        return (filter == *f && new["status"] == "completed")
            .then(|| json!({"reason":"workflow_completed","conclusion":new["conclusion"]}));
    }
    if ["repositoryId", "prId", "number"]
        .iter()
        .any(|k| filter[k] != f[k])
    {
        return None;
    }
    if filter["headSha"] != f["headSha"] {
        w.cursor = new;
        w.filter_json = filter;
        return None;
    }
    let old = &w.cursor;
    let watches = |name: &str| {
        f["events"]
            .as_array()
            .is_some_and(|a| a.iter().any(|v| v == name))
    };
    let mut outcome = None;
    if new["merged"] == true && old["merged"] != true {
        if watches("merged") {
            outcome = Some(json!({"reason":"merged"}))
        }
    } else if new["closed"] == true && old["closed"] != true && watches("closed") {
        outcome = Some(json!({"reason":"closed"}))
    }
    if new["mergeable"].is_null() {
        new["mergeable"] = old["mergeable"].clone();
    }
    if outcome.is_none()
        && watches("conflict")
        && old["mergeable"] == true
        && new["mergeable"] == false
    {
        outcome = Some(json!({"reason":"conflict"}));
    }
    for k in ["review", "comment"] {
        if new[k].as_u64() > old[k].as_u64() {
            if outcome.is_none() && watches(k) {
                outcome = Some(json!({"reason":k,"id":new[k]}));
            }
        } else {
            new[k] = old[k].clone();
        }
    }
    if new["ci"].is_null() || new["ci"]["attempt"].as_u64() < old["ci"]["attempt"].as_u64() {
        new["ci"] = old["ci"].clone();
    }
    if outcome.is_none()
        && watches("ci_completed")
        && !new["ci"].is_null()
        && old["ci"] != new["ci"]
    {
        outcome = Some(json!({"reason":"ci_completed","headSha":f["headSha"],"checks":new["ci"]}));
    }
    w.cursor = new;
    outcome
}
