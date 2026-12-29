//! Native host adapter for the Frost Matter panel. The terminal consumes the
//! same Core method names and authority as the desktop RPC client.
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use peer_core_rpc::request_local_project_matter;
use peer_project_agent::{
    NativeProjectHost, WorkSessionSummary, matter::MatterService, now_iso, parse_iso_ms,
};
use peer_protocol::projection::{MatterPresentationPhase, MatterPresentationV1};
use peer_tui::{
    Action, BotCardRow, BotRowView, Composer, action_for_event,
    frost::{
        DetailTarget, FrostOverlay, FrostPage, FrostView, MatterActivity, MatterDecision,
        MatterDelivery, MatterDetail, MatterGroup, MatterRun, WorkGroup, WorkRow, WorkTarget,
        WorkView, frost_commands, human_output,
    },
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

#[derive(Default)]
enum Page {
    #[default]
    Chat,
    Detail,
    Run(String, u64),
}

#[derive(Default, Clone, Hash, PartialEq, Eq)]
enum InputMode {
    #[default]
    Thread,
    Comment,
    Answer {
        request: String,
        revision: u64,
    },
}

enum Picker {
    Commands {
        selected: usize,
        actions: Vec<(String, String)>,
        global_chat: bool,
    },
    GlobalSettings(usize),
}

#[derive(Default)]
pub(super) struct MatterPanel {
    pub(super) work: WorkView,
    visibility: Option<bool>,
    work_decisions: HashMap<String, String>,
    page: Page,
    matter_id: String,
    doc: Value,
    history_depth: usize,
    activity_anchor: Option<String>,
    detail: MatterDetail,
    target: DetailTarget,
    input: bool,
    scroll: u16,
    detail_scroll: u16,
    mode: InputMode,
    drafts: HashMap<(String, InputMode), Composer>,
    draft_retry: Option<(String, String)>,
    decision_retry: Option<(String, String)>,
    pub(super) deliveries: Vec<(String, MatterDelivery)>,
    branch: String,
    sidebar: bool,
    sidebar_selected: Option<usize>,
    picker: Option<Picker>,
    delivery_anchors: Vec<(String, String, String)>,
}

pub(super) enum Event {
    Open(WorkTarget),
    Run(String, u64),
    LeaveRun,
    OlderActivity,
    Origin(String),
    LeaveDetail,
    Answer(usize),
    SubmitDraft,
    StopRun(String),
    SwitchBot(usize),
    ToggleGlobalPreference(usize),
    OpenProjectBot(String),
    Command(&'static str),
    Handled,
    Ignored,
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn entries(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn request(host: &NativeProjectHost, workspace: &str, method: &str, mut params: Value) -> Value {
    params["workspaceId"] = json!(workspace);
    params["version"] = json!(1);
    request_local_project_matter(host, method, params)
}

fn detail(host: &NativeProjectHost, workspace: &str, id: &str, after: u64, limit: u32) -> Value {
    request(
        host,
        workspace,
        "project.matter.get",
        json!({
            "matterId": id, "page": { "afterSeq": after, "activityLimit": limit }
        }),
    )
}

async fn write_matter(
    host: &NativeProjectHost,
    workspace: &str,
    method: &str,
    mut params: Value,
) -> Value {
    if matches!(
        host.ensure_lease(workspace),
        Ok(peer_project_agent::LeaseStatus::Acquired { .. })
    ) {
        return request(host, workspace, method, params);
    }
    params["workspaceId"] = workspace.into();
    match crate::workspace_rpc::connect(host.data_home()).await {
        Ok(mut client) => crate::workspace_rpc::request(&mut client, method, params)
            .await
            .unwrap_or_else(|e| e),
        Err(e) => e,
    }
}

fn activity_detail(
    host: &NativeProjectHost,
    workspace: &str,
    id: &str,
    cursor: Option<&str>,
) -> Value {
    request(
        host,
        workspace,
        "project.matter.get",
        json!({
            "matterId": id, "page": {"activityCursor": cursor, "activityLimit":40}
        }),
    )
}

fn format_duration_ms(ms: u64) -> String {
    if ms < 1_000 {
        return "<1s".to_owned();
    }
    let total_secs = ms / 1_000;
    if total_secs < 60 {
        return format!("{total_secs}s");
    }
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    if mins < 60 {
        return format!("{mins}m {secs:02}s");
    }
    let hours = mins / 60;
    let rem_mins = mins % 60;
    format!("{hours}h {rem_mins:02}m")
}

fn parse_presentation(value: &Value) -> Option<MatterPresentationV1> {
    serde_json::from_value(value.clone()).ok()
}

fn matter_group(
    row: &Value,
    presentation: Option<&MatterPresentationV1>,
    decision: bool,
) -> MatterGroup {
    let status = text(&row["status"]);
    if status == "cancelled"
        || presentation.is_some_and(|p| p.phase == MatterPresentationPhase::Cancelled)
    {
        return MatterGroup::Closed;
    }
    if decision {
        return MatterGroup::NeedsYou;
    }
    if let Some(p) = presentation {
        return p.phase.work_group();
    }
    // Older list responses can lack presentation. Only use structured lifecycle fields.
    match row["lifecycleState"].as_str().unwrap_or(status) {
        "failed"
        | "interrupted"
        | "verification_failed"
        | "blocked"
        | "effect_unknown"
        | "waiting" => MatterGroup::NeedsYou,
        "pending" | "queued" | "reserved" => MatterGroup::Queued,
        "completed" | "closed" | "archived" | "superseded" => MatterGroup::Closed,
        _ => work_kind(status, false),
    }
}

fn presentation_status_label(presentation: &MatterPresentationV1, zh: bool) -> String {
    if zh {
        presentation.badge_label.zh.clone()
    } else {
        presentation.badge_label.en.clone()
    }
}

fn relative(at: &str, now: i64, zh: bool) -> String {
    let Some(then) = parse_iso_ms(at) else {
        return String::new();
    };
    let minutes = now.saturating_sub(then).max(0) / 60_000;
    match minutes {
        0 if zh => "刚刚".to_owned(),
        0 => "now".to_owned(),
        1..=59 => format!("{minutes}m"),
        60..=1439 => format!("{}h", minutes / 60),
        _ => format!("{}d", minutes / 1440),
    }
}

fn project_work(
    list: &Value,
    sessions: &[WorkSessionSummary],
    owners: &[Option<String>],
    cards: &[BotCardRow],
    zh: bool,
) -> (Vec<WorkGroup>, HashMap<String, String>) {
    let now = parse_iso_ms(&now_iso()).unwrap_or_default();
    let card_ids: HashSet<_> = cards.iter().map(|card| card.card_id.as_str()).collect();
    let mut consumed_cards = HashSet::new();
    let mut decisions = HashMap::new();
    let mut rows = Vec::new();
    let mut ids = HashSet::new();
    for (session, owner) in sessions.iter().zip(owners) {
        if !ids.insert(&session.session_id) {
            continue;
        }
        // These IDs are assigned by the shell when it admits the corresponding host actions.
        let decision = session
            .approval_id
            .as_ref()
            .filter(|id| card_ids.contains(id.as_str()))
            .cloned()
            .or_else(|| {
                ["confirm", "handoff"]
                    .into_iter()
                    .map(|kind| format!("card:{kind}:{}", session.session_id))
                    .find(|id| card_ids.contains(id.as_str()))
            });
        if let Some(card) = &decision {
            consumed_cards.insert(card.clone());
            decisions
                .entry(owner.as_ref().unwrap_or(&session.session_id).clone())
                .or_insert_with(|| card.clone());
        }
        if owner.is_some() {
            continue;
        }
        let kind = work_kind(&session.status, decision.is_some());
        rows.push((
            kind,
            session.updated_at.as_str(),
            WorkRow {
                target: WorkTarget::Session(session.session_id.clone()),
                number: None,
                title: session.title.clone(),
                status: session.status.clone(),
                when: relative(&session.updated_at, now, zh),
            },
        ));
    }

    let mut matters: HashMap<&str, &Value> = HashMap::new();
    for key in ["needsYou", "active", "delivered", "cancelled"] {
        for row in entries(&list[key]) {
            if let Some(id) = row["matterId"].as_str()
                && matters
                    .get(id)
                    .is_none_or(|previous| row["revision"].as_u64() > previous["revision"].as_u64())
            {
                matters.insert(id, row);
            }
        }
    }
    for (id, row) in matters {
        let own_decision = row["needsYou"] == true;
        if own_decision {
            decisions.remove(id);
        }
        let status = text(&row["status"]);
        let when = text(&row["lastEffectiveChangeAt"]);
        let presentation = parse_presentation(&row["presentation"]);
        let needs_user_flag = own_decision || decisions.contains_key(id);
        let group = matter_group(row, presentation.as_ref(), needs_user_flag);
        let badge = presentation
            .as_ref()
            .map(|p| presentation_status_label(p, zh))
            .unwrap_or_else(|| {
                let raw = row["lifecycleState"].as_str().unwrap_or(status);
                if raw == "verification_failed" {
                    if zh {
                        "历史核验未通过".to_owned()
                    } else {
                        "Legacy verification failed".to_owned()
                    }
                } else {
                    raw.to_owned()
                }
            });
        let rel = relative(when, now, zh);
        let when_label = match presentation
            .as_ref()
            .and_then(|p| p.duration_ms)
            .filter(|ms| *ms > 0)
            .map(format_duration_ms)
        {
            Some(dur) if !rel.is_empty() => format!("{dur} · {rel}"),
            Some(dur) => dur,
            None => rel,
        };
        rows.push((
            group,
            when,
            WorkRow {
                target: WorkTarget::Matter(id.to_owned()),
                number: row["number"].as_u64(),
                title: text(&row["title"]).to_owned(),
                status: badge,
                when: when_label,
            },
        ));
    }
    for card in cards {
        if !consumed_cards.contains(&card.card_id)
            && card.card_id.starts_with("card:question:reply:")
        {
            rows.push((
                MatterGroup::NeedsYou,
                "",
                WorkRow {
                    target: WorkTarget::Card(card.card_id.clone()),
                    number: None,
                    title: card.title.clone(),
                    status: "waiting_user".into(),
                    when: String::new(),
                },
            ));
        }
    }
    rows.sort_by_key(|(_, at, row)| {
        (
            std::cmp::Reverse(parse_iso_ms(at)),
            std::cmp::Reverse(row.number),
        )
    });
    let groups = MatterGroup::ALL
        .into_iter()
        .filter_map(|kind| {
            let rows: Vec<_> = rows
                .iter()
                .filter(|(group, _, _)| *group == kind)
                .map(|(_, _, row)| row.clone())
                .collect();
            (!rows.is_empty()).then_some(WorkGroup {
                kind,
                count: rows.len(),
                rows,
            })
        })
        .collect();
    (groups, decisions)
}

fn work_kind(status: &str, needs_you: bool) -> MatterGroup {
    if needs_you {
        MatterGroup::NeedsYou
    } else if matches!(
        status,
        "delivered"
            | "accepted"
            | "succeeded"
            | "failed"
            | "cancelled"
            | "verification_failed"
            | "superseded"
    ) {
        MatterGroup::Closed
    } else {
        MatterGroup::Active
    }
}

fn lineage(git: &Value) -> String {
    let isolation = text(&git["isolation"]);
    if matches!(isolation, "none" | "in_place") {
        return String::new();
    }
    let repo = text(&git["repo"]);
    let base = text(&git["baseBranch"]);
    let sha: String = text(&git["baseSha"]).chars().take(8).collect();
    let branch = text(&git["taskBranch"]);
    if repo.is_empty() && base.is_empty() && branch.is_empty() {
        return String::new();
    }
    format!("{repo} · {base}@{sha} → {branch} ({isolation})")
}

fn readable_outputs(payload: &Value) -> Vec<String> {
    let mut seen = HashSet::new();
    entries(&payload["artifacts"])
        .filter_map(|item| {
            item["name"]
                .as_str()
                .or(item["path"].as_str())
                .or(item["title"].as_str())
        })
        .chain(entries(&payload["changedFiles"]).filter_map(Value::as_str))
        .chain(
            entries(&payload["evidenceRefs"])
                .filter_map(Value::as_str)
                .filter(|output| !output.contains("://")),
        )
        .filter(|output| human_output(output) && seen.insert(*output))
        .map(str::to_owned)
        .collect()
}

fn run_projection(
    host: &NativeProjectHost,
    workspace: &str,
    raw: &Value,
    open_run: Option<(&str, u64)>,
) -> Option<MatterRun> {
    let sid = raw["sessionId"].as_str()?;
    let mut result = MatterRun {
        session_id: sid.to_owned(),
        epoch: raw["followUpEpoch"].as_u64()?,
        role: raw["role"]
            .as_str()
            .or(raw["title"].as_str())
            .unwrap_or("Worker")
            .to_owned(),
        status: text(&raw["state"]).to_owned(),
        model: text(&raw["model"]).to_owned(),
        effort: text(&raw["effort"]).to_owned(),
        git: if raw["liveIsolationLost"] == true
            || matches!(raw["isolation"].as_str(), Some("none" | "in_place"))
            || raw["workspaceBinding"] == "in_place"
        {
            String::new()
        } else {
            lineage(&raw["git"])
        },
        isolation_zh: crate::bots::matter::delivery_binding_lines(&raw["deliveryBinding"], true),
        isolation_en: crate::bots::matter::delivery_binding_lines(&raw["deliveryBinding"], false),
        ..MatterRun::default()
    };
    if result.model.is_empty() {
        result.model = "—".to_owned();
    }
    if let Ok(report) = host.supervisor().read_report(workspace, sid) {
        if result.epoch != report.summary.follow_up_epoch.unwrap_or_default() {
            if open_run == Some((sid, result.epoch))
                && let Ok(plan) = host.supervisor().read_plan(&report.summary.plan_id)
                && let Some(archived) = entries(&plan["delegationOrigin"]["followUpHistory"])
                    .find(|entry| entry["epoch"].as_u64() == Some(result.epoch))
            {
                result.output = text(&archived["workerOutputPreview"]).to_owned();
            }
            return Some(result);
        }
        result.status = report.summary.status;
        if let Ok(plan) = host.supervisor().read_plan(&report.summary.plan_id) {
            let worker = &plan["delegationOrigin"]["modelSelection"]["worker"];
            if let Some(model) = worker["displayName"]
                .as_str()
                .or(worker["modelId"].as_str())
            {
                result.model = model.to_owned();
            }
            if let Some(effort) = worker["reasoningEffort"].as_str() {
                result.effort = effort.to_owned();
            }
        }
        if result.role.eq_ignore_ascii_case("worker") && !report.summary.title.is_empty() {
            result.role = report.summary.title;
        }
        if open_run == Some((sid, result.epoch)) {
            let outputs = report
                .changed_files
                .iter()
                .filter(|path| human_output(path));
            result.output = report.worker_output;
            for output in outputs {
                result.output.push_str(&format!("\n↳ {output}"));
            }
            result.plan = report.working_plan.map(|plan| {
                let (completed, total, _) = plan.counts();
                format!("{completed}/{total}  {}", plan.summary.unwrap_or_default())
            });
        }
    }
    Some(result)
}

impl MatterPanel {
    pub(super) fn resize(&mut self, cols: u16) {
        self.work.visible = self.visibility.unwrap_or(false);
        if cols < 144 {
            self.sidebar_selected = None;
        }
    }

    pub(super) fn expand_work(&mut self, cols: u16) {
        self.focus_work(cols);
        self.work.full_width = !self.work.full_width;
    }

    pub(super) fn toggle_work(&mut self, cols: u16) {
        self.work.full_width = false;
        self.visibility = Some(!self.work.visible);
        self.resize(cols);
        self.work.focused = self.work.visible && matches!(self.page, Page::Chat);
    }

    pub(super) fn focus_work(&mut self, cols: u16) {
        self.visibility = Some(true);
        self.resize(cols);
        self.work.focused = true;
        self.sidebar_selected = None;
    }

    pub(super) fn work_focus(&self) -> bool {
        self.work.focused
    }

    pub(super) fn is_chat(&self) -> bool {
        matches!(self.page, Page::Chat)
    }

    pub(super) fn thread(&self) -> Option<&[peer_tui::BotMessageView]> {
        matches!(self.page, Page::Detail).then_some(&self.detail.thread)
    }

    pub(super) fn is_run(&self) -> bool {
        matches!(self.page, Page::Run(..))
    }

    pub(super) fn run_id(&self) -> Option<(&str, u64)> {
        match &self.page {
            Page::Run(id, epoch) => Some((id, *epoch)),
            _ => None,
        }
    }

    pub(super) fn uses_composer(&self) -> bool {
        !self.is_chat() && self.input && self.picker.is_none() && !self.work.focused
    }

    pub(super) fn composer(&self) -> Option<&Composer> {
        self.drafts
            .get(&(self.matter_id.clone(), self.mode.clone()))
            .filter(|_| !self.is_chat())
    }

    pub(super) fn composer_mut(&mut self) -> &mut Composer {
        self.drafts
            .entry((self.matter_id.clone(), self.mode.clone()))
            .or_default()
    }

    pub(super) fn set_branch(&mut self, path: &std::path::Path) {
        self.branch = std::process::Command::new("git")
            .args(["branch", "--show-current"])
            .current_dir(path)
            .output()
            .ok()
            .filter(|out| out.status.success())
            .and_then(|out| String::from_utf8(out.stdout).ok())
            .map(|out| out.trim().to_owned())
            .unwrap_or_default();
    }

    pub(super) fn reset_scope(&mut self) {
        self.page = Page::Chat;
        self.branch.clear();
        self.work.focused = false;
        self.work.groups.clear();
        self.work.selected = None;
        self.work.expanded.clear();
        self.matter_id.clear();
        self.doc = Value::Null;
        self.delivery_anchors.clear();
        self.deliveries.clear();
    }

    pub(super) fn view<'a>(
        &'a self,
        live_run: Option<&'a str>,
        can_stop_run: bool,
        preferences: Option<&'a peer_project_agent::GlobalBotPreferences>,
        notice: Option<&'a str>,
    ) -> FrostView<'a> {
        let page = match &self.page {
            Page::Chat => FrostPage::Chat,
            Page::Detail => FrostPage::Matter(&self.detail),
            Page::Run(id, epoch) => self
                .detail
                .runs
                .iter()
                .find(|run| &run.session_id == id && run.epoch == *epoch)
                .map_or(FrostPage::Matter(&self.detail), |run| {
                    FrostPage::Run(&self.detail, run)
                }),
        };
        let overlay = self.picker.as_ref().map(|picker| match picker {
            Picker::Commands {
                selected,
                actions,
                global_chat,
            } => FrostOverlay::Commands {
                selected: *selected,
                project_open_actions: actions,
                commands: frost_commands(*global_chat),
            },
            Picker::GlobalSettings(selected) => FrostOverlay::GlobalSettings {
                selected: *selected,
                preferences: preferences.map(|pref| (pref.visible, pref.pinned)),
                notice,
            },
        });
        FrostView {
            host_lease: None,
            bus_muted: false,
            page,
            host_notice: None,
            work: &self.work,
            deliveries: &self.deliveries,
            branch: &self.branch,
            live_run,
            can_stop_run,
            sidebar: self.sidebar,
            sidebar_selected: self.sidebar_selected,
            overlay,
            detail_target: self.target,
            scroll: self.scroll,
            compose_label: match self.mode {
                InputMode::Thread => None,
                InputMode::Answer { .. } => Some(("自由回答", "Free answer")),
                InputMode::Comment => Some(("静默备注", "Silent note")),
            },
            input_focused: match self.page {
                Page::Chat => !self.work.focused && self.sidebar_selected.is_none(),
                Page::Detail => self.input && !self.work.focused,
                Page::Run(..) => self.input && !self.work.focused,
            },
        }
    }

    pub(super) fn refresh_list(
        &mut self,
        host: &NativeProjectHost,
        workspace: &str,
        sessions: &[WorkSessionSummary],
        cards: &[BotCardRow],
        zh: bool,
    ) {
        let list = request(
            host,
            workspace,
            "project.matter.list",
            json!({"page":{"limit":100,"deliveredLimit":100}}),
        );
        if list["ok"] != true {
            let code = text(&list["code"]);
            if matches!(
                code,
                "NOT_FOUND"
                    | "MEMORY_ERASURE_PENDING"
                    | "MEMORY_REFERENCE_UNAVAILABLE"
                    | "UNSUPPORTED_SCHEMA"
            ) {
                self.work.groups.clear();
                self.work_decisions.clear();
            }
            self.work.error = Some(format!("Matter · {code}"));
            return;
        }
        let session_keys: Vec<_> = sessions
            .iter()
            .map(|task| json!({"sessionId":task.session_id}))
            .collect();
        let owners =
            match MatterService::new(host.data_home()).session_owners(workspace, &session_keys) {
                Ok(owners) => owners,
                Err(_) => {
                    self.work.error = Some(
                        if zh {
                            "执行归属暂不可用"
                        } else {
                            "Execution ownership is unavailable"
                        }
                        .into(),
                    );
                    return;
                }
            };
        self.work.error = None;
        (self.work.groups, self.work_decisions) = project_work(&list, sessions, &owners, cards, zh);
        let selected = self.work.selected.as_ref();
        if !self.work.targets().any(|item| Some(&item) == selected) {
            let first = self.work.targets().next();
            self.work.selected = first;
        }
    }

    pub(super) fn work_decision(&self, id: &str) -> Option<&str> {
        self.work_decisions.get(id).map(String::as_str)
    }

    pub(super) fn refresh_deliveries(
        &mut self,
        host: &NativeProjectHost,
        workspace: &str,
        messages: &[Value],
    ) {
        let anchors: Vec<_> = messages
            .iter()
            .filter_map(|message| {
                let card = message["cards"].as_array()?.first()?;
                (card["kind"] == "matter_delivery").then_some(())?;
                Some((
                    message["id"].as_str()?.to_owned(),
                    card["matterId"].as_str()?.to_owned(),
                    card["activityId"].as_str()?.to_owned(),
                ))
            })
            .collect();
        if anchors == self.delivery_anchors {
            return;
        }
        self.delivery_anchors = anchors;
        self.deliveries.clear();
        for (message, id, activity_id) in self.delivery_anchors.iter().rev().take(8).rev() {
            let mut after = 0;
            loop {
                let doc = detail(host, workspace, id, after, 100);
                if doc["ok"] != true {
                    break;
                }
                if let Some(activity) = entries(&doc["activities"])
                    .find(|item| item["activityId"] == *activity_id && item["kind"] == "delivered")
                {
                    self.deliveries.push((
                        message.clone(),
                        MatterDelivery {
                            matter_id: id.clone(),
                            number: doc["matter"]["number"].as_u64().unwrap_or_default(),
                            title: text(&doc["matter"]["title"]).to_owned(),
                            summary: text(&activity["body"]).to_owned(),
                            outputs: readable_outputs(&activity["payload"]),
                        },
                    ));
                    break;
                }
                let Some(next) = doc["nextActivitySeq"].as_u64().filter(|next| *next > after)
                else {
                    break;
                };
                after = next;
            }
        }
    }

    pub(super) fn open(
        &mut self,
        host: &NativeProjectHost,
        workspace: &str,
        id: &str,
    ) -> Result<(), String> {
        let doc = activity_detail(host, workspace, id, None);
        self.history_depth = 1;
        self.activity_anchor = None;
        if doc["ok"] != true {
            return Err(text(&doc["code"]).to_owned());
        }
        self.matter_id = id.to_owned();
        self.mode = InputMode::Thread;
        self.composer_mut();
        self.page = Page::Detail;
        self.work.focused = false;
        self.input = false;
        self.scroll = 0;
        self.detail_scroll = 0;
        self.apply_detail(host, workspace, doc);
        self.target = if self.detail.decision.is_some() {
            DetailTarget::Option(0)
        } else {
            self.detail_targets().first().copied().unwrap_or_default()
        };
        Ok(())
    }

    pub(super) fn refresh_detail(&mut self, host: &NativeProjectHost, workspace: &str) {
        if !self.is_chat() {
            let mut doc = activity_detail(host, workspace, &self.matter_id, None);
            if doc["ok"] == true {
                let mut page = doc["activityPage"].clone();
                let mut rows = page["items"].as_array().cloned().unwrap_or_default();
                for _ in 1..self.history_depth {
                    let Some(cursor) = page["nextCursor"].as_str() else {
                        break;
                    };
                    let previous = activity_detail(host, workspace, &self.matter_id, Some(cursor));
                    if previous["ok"] != true {
                        break;
                    }
                    page = previous["activityPage"].clone();
                    let mut older = page["items"].as_array().cloned().unwrap_or_default();
                    older.append(&mut rows);
                    rows = older;
                }
                doc["activityPage"]["items"] = rows.into();
                doc["activityPage"]["nextCursor"] = page["nextCursor"].clone();
                self.apply_detail(host, workspace, doc);
            } else {
                self.work.error = Some(format!("Matter · {}", text(&doc["code"])));
                self.detail = MatterDetail::default();
                self.doc = Value::Null;
            }
        }
    }

    pub(super) fn older_activity(&mut self, host: &NativeProjectHost, workspace: &str) {
        self.activity_anchor = self.detail.activities.first().map(|a| a.id.clone());
        self.history_depth += 1;
        self.refresh_detail(host, workspace);
        self.target = DetailTarget::None;
        self.scroll = 0;
    }

    fn apply_detail(&mut self, host: &NativeProjectHost, workspace: &str, doc: Value) {
        let matter = &doc["matter"];
        let unresolved = &matter["needsYouDecision"];
        let decision =
            (unresolved.is_object() && unresolved["settledAt"].is_null()).then(|| MatterDecision {
                context: text(&unresolved["context"]).to_owned(),
                question: text(&unresolved["question"]).to_owned(),
                options: entries(&unresolved["options"])
                    .map(|option| {
                        (
                            text(&option["label"]).to_owned(),
                            option["recommended"] == true,
                        )
                    })
                    .collect(),
            });
        let run_id = if let Page::Run(id, epoch) = &self.page {
            Some((id.as_str(), *epoch))
        } else {
            None
        };
        let runs: Vec<_> = entries(&doc["runs"])
            .filter_map(|run| run_projection(host, workspace, run, run_id))
            .collect();
        let mut done_means: Vec<_> = entries(&matter["doneMeans"])
            .map(|criterion| {
                (
                    criterion["status"].as_str().unwrap_or("open").to_owned(),
                    text(&criterion["text"]).to_owned(),
                )
            })
            .collect();
        if let Some(criterion) = matter["doneMeans"].as_str() {
            done_means.push(("open".to_owned(), criterion.to_owned()));
        }
        let mut activities: Vec<_> = entries(&doc["activityPage"]["items"])
            .filter_map(|activity| {
                Some(MatterActivity {
                    id: text(&activity["activityId"]).to_owned(),
                    message_id: activity["payload"]["messageId"].as_str().map(str::to_owned),
                    decision_record: decision_record(activity),
                    seq: activity["seq"].as_u64()?,
                    actor: text(&activity["actorKind"]).to_owned(),
                    kind: text(&activity["kind"]).to_owned(),
                    body: text(&activity["body"]).to_owned(),
                })
            })
            .collect();
        activities.sort_by_key(|activity| activity.seq);
        let is_in_place =
            matter["workspaceBinding"] == "in_place" && matter["worktreeFacts"].is_null();
        let git = if is_in_place {
            String::new()
        } else if matter["delivery"]["git"].is_object() {
            lineage(&matter["delivery"]["git"])
        } else {
            runs.first().map_or_else(String::new, |run| run.git.clone())
        };
        let history = host.directory().read_conversation(
            workspace,
            &peer_project_agent::ReadConversationOptions {
                limit: Some(100),
                latest: true,
                ..Default::default()
            },
        );
        let logical = &history["logicalConversationId"];
        let anchors = entries(&history["messages"])
            .filter(|row| row["matterId"] == self.matter_id)
            .filter_map(|row| row["id"].as_str())
            .collect::<std::collections::HashSet<_>>();
        let thread = entries(&history["messages"])
            .filter(|row| {
                logical.is_string()
                    && row["conversationId"] == *logical
                    && (row["matterId"] == self.matter_id
                        || entries(&row["replyTo"])
                            .any(|v| v.as_str().is_some_and(|id| anchors.contains(id))))
            })
            .filter(|row| matches!(row["kind"].as_str(), Some("agent_reply" | "user_input")))
            .map(super::bot_message)
            .collect();
        self.detail = MatterDetail {
            history_anchor: self.activity_anchor.clone(),
            source: doc["matter"]["source"]["originGroupChatId"]
                .as_str()
                .or(logical.as_str())
                .map(str::to_owned),
            deliverables: entries(&matter["deliverables"])
                .map(|d| {
                    format!(
                        "[{}] {} · {} {}",
                        text(&d["kind"]),
                        text(&d["label"]),
                        text(&d["validity"]),
                        text(&d["reasonCode"])
                    )
                })
                .collect(),
            thread,
            number: matter["number"].as_u64().unwrap_or_default(),
            title: text(&matter["title"]).to_owned(),
            status: {
                if let Some(pres) = parse_presentation(&matter["presentation"]) {
                    match pres.detail_line.as_ref() {
                        Some(detail) if !detail.zh.is_empty() => {
                            format!("{} · {}", pres.badge_label.zh, detail.zh)
                        }
                        _ => pres.badge_label.zh,
                    }
                } else {
                    let lifecycle = text(&matter["lifecycleState"]);
                    if lifecycle.is_empty() {
                        text(&matter["status"]).to_owned()
                    } else {
                        lifecycle.to_owned()
                    }
                }
            },
            goal: text(&matter["goal"]).to_owned(),
            done_means,
            git,
            outputs: readable_outputs(&matter["delivery"]),
            runs,
            decision,
            activities,
        };
        if !self.detail_targets().contains(&self.target) {
            self.target = self.detail_targets().first().copied().unwrap_or_default();
        }
        self.doc = doc;
    }

    fn detail_targets(&self) -> Vec<DetailTarget> {
        (0..self.detail.runs.len())
            .map(DetailTarget::Run)
            .chain(
                (0..self
                    .detail
                    .decision
                    .as_ref()
                    .map_or(0, |decision| decision.options.len()))
                    .map(DetailTarget::Option),
            )
            .collect()
    }

    pub(super) async fn write(
        &mut self,
        host: &NativeProjectHost,
        workspace: &str,
        option: Option<usize>,
    ) -> Result<(), String> {
        let mode = self.mode.clone();
        let body = self.composer_mut().draft().trim().to_owned();
        if option.is_none() && body.is_empty() {
            return Ok(());
        }
        if option.is_some() || matches!(mode, InputMode::Answer { .. }) {
            let card = &self.doc["matter"]["needsYouDecision"];
            let (request_id, revision) = match &mode {
                InputMode::Answer { request, revision } if option.is_none() => {
                    (request.as_str(), *revision)
                }
                _ => (
                    card["requestId"].as_str().ok_or("DECISION_CLOSED")?,
                    card["coordinationRevision"]
                        .as_u64()
                        .or(card["revision"].as_u64())
                        .ok_or("DECISION_CLOSED")?,
                ),
            };
            let mut answer = json!({"requestId":request_id,"decisionRevision":revision});
            if let Some(index) = option {
                answer["optionId"] = card["options"]
                    .get(index)
                    .and_then(|o| o["id"].as_str())
                    .ok_or("DECISION_CLOSED")?
                    .into();
            } else {
                answer["text"] = body.into();
            }
            let seed = json!([self.matter_id, answer]).to_string();
            let operation = retry_operation(&mut self.decision_retry, seed);
            let result = write_matter(
                host,
                workspace,
                "project.matter.answer_decision",
                json!({"matterId":self.matter_id,"inputId":operation,"answer":answer}),
            )
            .await;
            if result["ok"] != true {
                self.refresh_detail(host, workspace);
                return Err(text(&result["code"]).into());
            }
            self.decision_retry = None;
        } else {
            let note = mode == InputMode::Comment;
            let seed = json!([self.matter_id, note, body]).to_string();
            let operation = retry_operation(&mut self.draft_retry, seed);
            if note {
                let result = write_matter(
                    host,
                    workspace,
                    "project.matter.comment",
                    json!({"matterId":self.matter_id,"operationId":operation,"body":body}),
                )
                .await;
                if result["ok"] != true {
                    return Err(text(&result["code"]).into());
                }
            } else if !matches!(
                host.ensure_lease(workspace),
                Ok(peer_project_agent::LeaseStatus::Acquired { .. })
            ) {
                let result=write_matter(host,workspace,"project.bot.submitInput",json!({"matterId":self.matter_id,"surface":"tui","inputId":operation,"operationId":operation,"text":body})).await;
                if result["ok"] != true {
                    return Err(text(&result["code"]).into());
                }
            } else {
                host.submit_matter_input(
                    &peer_project_agent::SubmitInputRequest {
                        workspace_id: workspace,
                        input_id: operation,
                        surface: "tui",
                        text: &body,
                        anchor_refs: vec![],
                        quote_refs: vec![],
                        task_refs: vec![],
                        attachment_refs: vec![],
                        attachments: vec![],
                        answer_to: None,
                        history_ref: None,
                        history_snapshot_id: None,
                        history_confirmed: None,
                    },
                    &self.matter_id,
                )
                .map_err(|err| err.code.to_owned())?;
            }
            self.draft_retry = None;
        }
        if option.is_none() {
            self.composer_mut().accepted();
            self.mode = InputMode::Thread;
        }
        self.refresh_detail(host, workspace);
        Ok(())
    }

    pub(super) fn export(
        &self,
        host: &NativeProjectHost,
        workspace: &str,
        root: &std::path::Path,
    ) -> std::io::Result<std::path::PathBuf> {
        use std::io::Write;
        let result = request(
            host,
            workspace,
            "project.matter.export_markdown",
            json!({"matterId": self.matter_id}),
        );
        let markdown = result["markdown"]
            .as_str()
            .ok_or_else(|| std::io::Error::other(text(&result["code"])))?;
        let destination = root.join(format!("matter-{}.md", self.detail.number));
        let mut file = tempfile::NamedTempFile::new_in(root)?;
        file.write_all(markdown.as_bytes())?;
        file.as_file().sync_all()?;
        file.persist_noclobber(&destination)?;
        Ok(destination)
    }

    pub(super) fn focus_composer(&mut self) {
        self.work.focused = false;
        self.sidebar_selected = None;
        self.picker = None;
        self.input = true;
    }

    pub(super) fn refresh_bot_selection(&mut self, old: &[BotRowView], new: &[BotRowView]) {
        let keep = |old_index: usize| {
            old.get(old_index).and_then(|row| {
                new.iter()
                    .position(|bot| bot.workspace_id == row.workspace_id)
            })
        };
        if let Some(index) = self.sidebar_selected {
            self.sidebar_selected =
                Some(keep(index).unwrap_or(index.min(new.len().saturating_sub(1))));
        }
    }

    pub(super) fn global_settings(&mut self) {
        self.picker = Some(Picker::GlobalSettings(0));
    }

    pub(super) fn command_picker(&mut self, actions: &[(String, String)], global_chat: bool) {
        self.picker = if matches!(self.picker, Some(Picker::Commands { .. })) {
            None
        } else {
            Some(Picker::Commands {
                selected: 0,
                actions: actions.to_vec(),
                global_chat,
            })
        };
    }

    pub(super) fn is_picking(&self) -> bool {
        self.picker.is_some()
    }

    pub(super) fn key(
        &mut self,
        key: KeyEvent,
        bots: &[BotRowView],
        cols: u16,
        root: bool,
        draft: &str,
    ) -> Event {
        if let Some(picker) = &mut self.picker {
            if key.code == KeyCode::Esc {
                self.picker = None;
                return Event::Handled;
            }
            return match picker {
                Picker::Commands {
                    selected,
                    actions,
                    global_chat,
                } => match key.code {
                    KeyCode::Up => {
                        *selected = selected.saturating_sub(1);
                        Event::Handled
                    }
                    KeyCode::Down => {
                        *selected = (*selected + 1)
                            .min(frost_commands(*global_chat).len() + actions.len() - 1);
                        Event::Handled
                    }
                    KeyCode::Home => {
                        *selected = 0;
                        Event::Handled
                    }
                    KeyCode::End => {
                        *selected = frost_commands(*global_chat).len() + actions.len() - 1;
                        Event::Handled
                    }
                    KeyCode::Enter => {
                        let event = if let Some((id, _)) = actions.get(*selected) {
                            Event::OpenProjectBot(id.clone())
                        } else {
                            frost_commands(*global_chat)
                                .get(*selected - actions.len())
                                .map_or(Event::Handled, |entry| Event::Command(entry.0))
                        };
                        self.picker = None;
                        event
                    }
                    _ => Event::Handled,
                },
                Picker::GlobalSettings(selected) => match key.code {
                    KeyCode::Up | KeyCode::Home => {
                        *selected = 0;
                        Event::Handled
                    }
                    KeyCode::Down | KeyCode::End => {
                        *selected = 1;
                        Event::Handled
                    }
                    KeyCode::Enter | KeyCode::Char(' ')
                        if key.kind == crossterm::event::KeyEventKind::Press
                            && key.modifiers.is_empty() =>
                    {
                        Event::ToggleGlobalPreference(*selected)
                    }
                    _ => Event::Handled,
                },
            };
        }
        if key.code == KeyCode::F(6) {
            self.focus_work(cols);
            return Event::Handled;
        }
        if key.code == KeyCode::F(4) {
            self.toggle_work(cols);
            return Event::Handled;
        }
        if let Some(selected) = self.sidebar_selected.as_mut() {
            match key.code {
                KeyCode::Up => *selected = selected.saturating_sub(1),
                KeyCode::Down => *selected = (*selected + 1).min(bots.len().saturating_sub(1)),
                KeyCode::Home => *selected = 0,
                KeyCode::End => *selected = bots.len().saturating_sub(1),
                KeyCode::Enter if !bots.is_empty() => {
                    let index = *selected;
                    self.sidebar_selected = None;
                    return Event::SwitchBot(index);
                }
                KeyCode::Esc | KeyCode::Tab => self.sidebar_selected = None,
                _ => return Event::Ignored,
            }
            return Event::Handled;
        }
        if self.work.focused {
            return match key.code {
                KeyCode::Esc if self.work.full_width => {
                    self.work.full_width = false;
                    Event::Handled
                }
                KeyCode::Esc | KeyCode::BackTab => {
                    self.work.focused = false;
                    if cols < 80 {
                        self.visibility = Some(false);
                        self.resize(cols);
                    }
                    Event::Handled
                }
                KeyCode::Tab => {
                    self.work.focused = false;
                    Event::Handled
                }
                KeyCode::Up | KeyCode::Down => {
                    let targets: Vec<_> = self.work.targets().collect();
                    let index = targets
                        .iter()
                        .position(|target| Some(target) == self.work.selected.as_ref())
                        .unwrap_or_default();
                    let next = if key.code == KeyCode::Up {
                        index.saturating_sub(1)
                    } else {
                        (index + 1).min(targets.len().saturating_sub(1))
                    };
                    self.work.selected = targets.get(next).cloned();
                    Event::Handled
                }
                KeyCode::Enter | KeyCode::Right | KeyCode::Char(' ') => {
                    match self.work.selected.clone() {
                        Some(WorkTarget::Group(kind)) => {
                            if self.work.collapsed.contains(&kind) {
                                self.work.collapsed.retain(|item| *item != kind);
                            } else {
                                self.work.collapsed.push(kind);
                            }
                            Event::Handled
                        }
                        Some(WorkTarget::More(kind)) => {
                            if self.work.expanded.contains(&kind) {
                                self.work.expanded.retain(|item| *item != kind);
                            } else {
                                self.work.expanded.push(kind);
                            }
                            Event::Handled
                        }
                        Some(target) if key.code != KeyCode::Char(' ') => Event::Open(target),
                        _ => Event::Handled,
                    }
                }
                _ => Event::Ignored,
            };
        }
        if !root {
            return Event::Ignored;
        }
        if !self.is_chat()
            && key.modifiers == KeyModifiers::CONTROL
            && matches!(key.code, KeyCode::Char('n' | 'r'))
        {
            match key.code {
                KeyCode::Char('n') => self.mode = InputMode::Comment,
                KeyCode::Char('r') if self.detail.decision.is_some() => {
                    let card = &self.doc["matter"]["needsYouDecision"];
                    let Some(request) = card["requestId"].as_str() else {
                        return Event::Handled;
                    };
                    let Some(revision) = card["coordinationRevision"]
                        .as_u64()
                        .or(card["revision"].as_u64())
                    else {
                        return Event::Handled;
                    };
                    self.mode = InputMode::Answer {
                        request: request.to_owned(),
                        revision,
                    };
                }
                _ => return Event::Ignored,
            }
            self.input = true;
            self.composer_mut();
            return Event::Handled;
        }
        if let Page::Run(id, _) = &self.page
            && !self.input
        {
            return match key.code {
                KeyCode::Esc => {
                    self.page = Page::Detail;
                    self.scroll = self.detail_scroll;
                    Event::LeaveRun
                }
                KeyCode::Tab | KeyCode::Enter => {
                    self.input = true;
                    Event::Handled
                }
                KeyCode::Char(c) if key.modifiers.is_empty() && c != 'c' => {
                    self.input = true;
                    self.composer_mut().apply(Action::Insert(c.to_string()));
                    Event::Handled
                }
                KeyCode::Up | KeyCode::Down | KeyCode::PageUp | KeyCode::PageDown => {
                    self.scroll = if matches!(key.code, KeyCode::Up | KeyCode::PageUp) {
                        self.scroll.saturating_sub(3)
                    } else {
                        self.scroll.saturating_add(3)
                    };
                    Event::Handled
                }
                KeyCode::Char('x') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    Event::StopRun(id.clone())
                }
                _ => Event::Ignored,
            };
        }
        if !self.is_chat() {
            return match key.code {
                KeyCode::Char('o') if key.modifiers == KeyModifiers::CONTROL => {
                    Event::Origin(self.matter_id.clone())
                }
                KeyCode::Esc if self.input => {
                    self.input = false;
                    self.mode = InputMode::Thread;
                    Event::Handled
                }
                KeyCode::Esc => {
                    self.page = Page::Chat;
                    self.input = false;
                    Event::LeaveDetail
                }
                KeyCode::Tab | KeyCode::BackTab => {
                    self.input = !self.input;
                    Event::Handled
                }
                KeyCode::Enter if self.input && !key.modifiers.contains(KeyModifiers::SHIFT) => {
                    if key.kind == crossterm::event::KeyEventKind::Press {
                        Event::SubmitDraft
                    } else {
                        Event::Handled
                    }
                }
                KeyCode::Char(c @ '1'..='5')
                    if !self.input
                        && matches!(self.target, DetailTarget::Option(_))
                        && key.modifiers.is_empty() =>
                {
                    let index = c as usize - '1' as usize;
                    if key.kind == crossterm::event::KeyEventKind::Press
                        && self
                            .detail
                            .decision
                            .as_ref()
                            .is_some_and(|card| index < card.options.len())
                    {
                        Event::Answer(index)
                    } else {
                        Event::Handled
                    }
                }
                KeyCode::Up | KeyCode::Down if !self.input => {
                    if key.code == KeyCode::Up {
                        self.scroll = self.scroll.saturating_sub(1);
                    }
                    let targets = self.detail_targets();
                    let index = targets
                        .iter()
                        .position(|target| *target == self.target)
                        .unwrap_or_default();
                    let next = if key.code == KeyCode::Up {
                        index.saturating_sub(1)
                    } else {
                        (index + 1).min(targets.len().saturating_sub(1))
                    };
                    self.target = targets.get(next).copied().unwrap_or_default();
                    Event::Handled
                }
                KeyCode::PageUp if !self.input && self.scroll == 0 => {
                    if let Some(index) =
                        self.detail.activities.iter().position(|activity| {
                            Some(&activity.id) == self.activity_anchor.as_ref()
                        })
                        && index > 0
                    {
                        let previous = &self.detail.activities[index.saturating_sub(3)];
                        self.activity_anchor = Some(previous.id.clone());
                        self.detail.history_anchor.clone_from(&self.activity_anchor);
                        self.target = DetailTarget::None;
                        return Event::Handled;
                    }
                    if self.doc["activityPage"]["nextCursor"].is_string() {
                        Event::OlderActivity
                    } else {
                        self.activity_anchor = None;
                        self.detail.history_anchor = None;
                        Event::Handled
                    }
                }
                KeyCode::PageUp | KeyCode::PageDown => {
                    self.scroll = if key.code == KeyCode::PageUp {
                        self.scroll.saturating_sub(6)
                    } else {
                        self.scroll.saturating_add(6)
                    };
                    if !self.input {
                        self.target = DetailTarget::None;
                    }
                    Event::Handled
                }
                KeyCode::Enter if !self.input => match self.target {
                    DetailTarget::Run(index) => {
                        let id = self.detail.runs[index].session_id.clone();
                        let epoch = self.detail.runs[index].epoch;
                        self.page = Page::Run(id.clone(), epoch);
                        self.detail_scroll = self.scroll;
                        self.scroll = 0;
                        Event::Run(id, epoch)
                    }
                    DetailTarget::Option(index)
                        if key.kind == crossterm::event::KeyEventKind::Press
                            && key.modifiers.is_empty() =>
                    {
                        Event::Answer(index)
                    }
                    DetailTarget::Option(_) => Event::Handled,
                    DetailTarget::None => {
                        self.input = true;
                        Event::Handled
                    }
                },
                _ => {
                    if !self.input
                        && matches!(key.code, KeyCode::Char(_))
                        && !key
                            .modifiers
                            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                    {
                        self.input = true;
                    }
                    if self.input
                        && let Some(action) = action_for_event(crossterm::event::Event::Key(key))
                        && !matches!(action, Action::Interrupt | Action::Submit)
                    {
                        self.composer_mut().apply(action);
                    }
                    Event::Handled
                }
            };
        }
        match key.code {
            KeyCode::Tab if !draft.starts_with('/') => {
                self.focus_work(cols);
                Event::Handled
            }
            KeyCode::Esc if cols < 80 && self.work.visible => {
                self.toggle_work(cols);
                Event::Handled
            }
            KeyCode::Char('o') if draft.is_empty() && key.modifiers.is_empty() => {
                self.deliveries.last().map_or(Event::Ignored, |(_, item)| {
                    Event::Open(WorkTarget::Matter(item.matter_id.clone()))
                })
            }
            _ => Event::Ignored,
        }
    }
}

fn decision_record(activity: &Value) -> Vec<String> {
    if activity["kind"] != "decision_answered" {
        return Vec::new();
    }
    let p = &activity["payload"];
    let mut lines = Vec::new();
    if let Some(q) = p["question"].as_str() {
        lines.push(q.to_owned());
    }
    for (i, o) in entries(&p["options"]).enumerate() {
        lines.push(format!(
            "[{}] {}{}",
            i + 1,
            text(&o["label"]),
            if o["recommended"] == true { " ★" } else { "" }
        ));
    }
    if let Some(state) = p["backfeedState"].as_str() {
        lines.push(state.to_owned());
    }
    lines
}

fn retry_operation(retry: &mut Option<(String, String)>, key: String) -> &str {
    if retry.as_ref().is_none_or(|(current, _)| current != &key) {
        *retry = Some((key, uuid::Uuid::new_v4().to_string()));
    }
    retry
        .as_ref()
        .map_or("", |(_, operation)| operation.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(id: &str, status: &str) -> WorkSessionSummary {
        serde_json::from_value(json!({
            "sessionId": id, "workspaceId": "bot", "conversationId": id, "planId": id,
            "title": id, "status": status, "phase": status, "readOnly": true, "priority": "normal",
            "updatedAt": "2026-12-02T10:00:01Z", "accepted": status == "accepted",
        }))
        .unwrap()
    }

    #[test]
    fn unified_work_deduplicates_authoritative_identities_before_the_preview() {
        let task = session("ordinary", "running");
        let sessions = [
            task.clone(),
            task,
            session("owned-run", "running"),
            session("failed", "failed"),
            session("delivered", "accepted"),
            session("cancelled", "cancelled"),
            session("previous", "accepted"),
        ];
        let owners = [None, None, Some("brief".into()), None, None, None, None];
        let brief = json!({ "matterId": "brief", "title": "Brief", "status": "waiting",
            "revision": 2, "needsYou": true, "lastEffectiveChangeAt": "2026-12-02T10:00:00Z" });
        let list = json!({ "needsYou": [brief, brief], "active": [
            { "matterId": "brief", "revision": 1, "status": "in_progress" },
        ] });
        let (groups, _) = project_work(&list, &sessions, &owners, &[], false);
        assert_eq!(
            groups
                .iter()
                .map(|group| (group.kind, group.count))
                .collect::<Vec<_>>(),
            [
                (MatterGroup::NeedsYou, 1),
                (MatterGroup::Active, 1),
                (MatterGroup::Closed, 4)
            ]
        );
        assert_eq!(groups[0].rows[0].target, WorkTarget::Matter("brief".into()));
        assert_eq!(
            groups[1].rows[0].target,
            WorkTarget::Session("ordinary".into())
        );
        let mut work = WorkView {
            groups,
            ..WorkView::default()
        };
        assert!(work.visible_rows(&work.groups[2]).is_empty());
        work.collapsed.clear();
        assert_eq!(work.visible_rows(&work.groups[2]).len(), 3);
        assert!(
            work.targets()
                .any(|target| target == WorkTarget::More(MatterGroup::Closed))
        );
        assert!(project_work(&json!({}), &[], &[], &[], false).0.is_empty());
    }

    #[test]
    fn work_groups_use_the_current_presentation_even_for_old_archive_rows() {
        let row = |id: &str, phase: &str, status: &str| {
            json!({
                "matterId": id, "title": id, "revision": 1, "status": status,
                "presentation": {"phase":phase, "tone":"warn", "badgeLabel":{"zh":"状态","en":"Status"}, "attentionFlags":[], "actions":[]}
            })
        };
        let data = json!({
            "active": [row("running","settling","in_progress"),row("queued","queued","pending")],
            "delivered": [row("old", "failed","delivered"),row("done","done","delivered")],
            "cancelled": [row("cancelled","cancelled","cancelled")],
        });
        let (groups, _) = project_work(&data, &[], &[], &[], true);
        assert_eq!(
            groups.iter().map(|g| g.kind).collect::<Vec<_>>(),
            MatterGroup::ALL
        );
        assert_eq!(
            groups.iter().map(|g| g.count).collect::<Vec<_>>(),
            [1, 1, 1, 2]
        );
        assert_eq!(groups[0].rows[0].target, WorkTarget::Matter("old".into()));
        let work = WorkView {
            groups,
            ..Default::default()
        };
        assert!(work.visible_rows(&work.groups[3]).is_empty());
        assert_eq!(work.visible_rows(&work.groups[2]).len(), 1);
    }

    #[test]
    fn adr164_wave_b_s11_cli_uses_presentation_and_hides_non_git_lineage() {
        let dirty_matter = json!({
            "matterId": "m-dirty",
            "number": 58,
            "title": "Fix parser",
            "status": "delivered",
            "lifecycleState": "verification_failed",
            "revision": 2,
            "needsYou": false,
            "lastEffectiveChangeAt": "2026-12-17T10:00:00Z",
            "presentation": {
                "phase": "needs_user",
                "tone": "warn",
                "badgeLabel": { "zh": "有未提交改动", "en": "Uncommitted changes" },
                "detailLine": { "zh": "工作树有 2 处未提交改动，暂不能合回", "en": "Worktree has 2 uncommitted changes; cannot merge yet" },
                "attentionFlags": ["uncommitted_worktree_changes"],
                "durationMs": 65000,
                "actions": []
            }
        });
        let unknown_matter = json!({
            "matterId": "m-unk",
            "number": 59,
            "title": "Cleanup disk",
            "status": "in_progress",
            "revision": 2,
            "needsYou": false,
            "lastEffectiveChangeAt": "2026-12-17T10:01:00Z",
            "presentation": {
                "phase": "effect_unknown",
                "tone": "warn",
                "badgeLabel": { "zh": "待对账", "en": "Needs reconciliation" },
                "attentionFlags": [],
                "actions": []
            }
        });
        let list = json!({ "delivered": [dirty_matter], "active": [unknown_matter] });
        let (groups, _) = project_work(&list, &[], &[], &[], true);
        // Both dirty worktree (needs_user) and effect_unknown must group into NeedsYou, NEVER Closed.
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].kind, MatterGroup::NeedsYou);
        assert_eq!(groups[0].count, 2);
        let dirty_row = groups[0]
            .rows
            .iter()
            .find(|r| r.target == WorkTarget::Matter("m-dirty".into()))
            .unwrap();
        assert_eq!(dirty_row.status, "有未提交改动");
        assert!(!dirty_row.status.contains("verification_failed"));
        assert!(dirty_row.when.starts_with("1m 05s"));

        // Non-git / in_place lineage returns empty string instead of meaningless "—".
        assert_eq!(lineage(&json!({})), "");
        assert_eq!(lineage(&json!({ "isolation": "none", "repo": "r" })), "");
        assert_eq!(
            lineage(&json!({ "isolation": "in_place", "repo": "r" })),
            ""
        );
        assert!(!lineage(&json!({ "repo": "r", "baseBranch": "main", "baseSha": "12345678", "taskBranch": "t", "isolation": "worktree" })).is_empty());
    }
}
