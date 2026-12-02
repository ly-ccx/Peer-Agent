//! Native host adapter for the Frost Matter panel. The terminal consumes the
//! same Core method names and authority as the desktop RPC client.
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use peer_core_rpc::request_local_project_matter;
use peer_project_agent::{NativeProjectHost, matter::MatterService, now_iso, parse_iso_ms};
use peer_tui::{
    Action, BotRowView, BotTaskRow, Composer, action_for_event,
    frost::{
        DetailTarget, FROST_COMMANDS, FrostOverlay, FrostPage, FrostView, MatterActivity,
        MatterDecision, MatterDelivery, MatterDetail, MatterGroup, MatterRun, WorkGroup, WorkRow,
        WorkTarget, WorkView, human_output,
    },
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

#[derive(Default)]
enum Page {
    #[default]
    Chat,
    Detail,
    Run(String),
}

enum Picker {
    Bots {
        query: String,
        indices: Vec<usize>,
        selected: usize,
    },
    Commands(usize),
}

#[derive(Default)]
pub(super) struct MatterPanel {
    pub(super) work: WorkView,
    visibility: Option<bool>,
    page: Page,
    matter_id: String,
    doc: Value,
    detail: MatterDetail,
    target: DetailTarget,
    input: bool,
    scroll: u16,
    detail_scroll: u16,
    drafts: HashMap<String, Composer>,
    comment_retry: Option<(String, String, String)>,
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
    Run(String),
    LeaveRun,
    Answer(usize),
    Comment,
    StopRun(String),
    SwitchBot(usize),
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

fn lineage(git: &Value) -> String {
    let repo = text(&git["repo"]);
    let base = text(&git["baseBranch"]);
    let sha: String = text(&git["baseSha"]).chars().take(8).collect();
    let branch = text(&git["taskBranch"]);
    let isolation = text(&git["isolation"]);
    if repo.is_empty() && base.is_empty() && branch.is_empty() {
        return "—".to_owned();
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
    open_run: Option<&str>,
) -> Option<MatterRun> {
    let sid = raw["sessionId"].as_str()?;
    let mut result = MatterRun {
        session_id: sid.to_owned(),
        role: raw["role"]
            .as_str()
            .or(raw["title"].as_str())
            .unwrap_or("Worker")
            .to_owned(),
        status: text(&raw["state"]).to_owned(),
        model: text(&raw["model"]).to_owned(),
        effort: text(&raw["effort"]).to_owned(),
        git: if raw["liveIsolationLost"] == true {
            "—".to_owned()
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
    if let Ok(report) = host.supervisor().read_report(workspace, sid)
        && raw["followUpEpoch"].as_u64() == Some(report.summary.follow_up_epoch.unwrap_or_default())
    {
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
        if open_run == Some(sid) {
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
        self.work.visible = self.visibility.unwrap_or(cols >= 104);
        if cols < 144 {
            self.sidebar_selected = None;
        }
    }

    pub(super) fn toggle_work(&mut self, cols: u16) {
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

    pub(super) fn is_run(&self) -> bool {
        matches!(self.page, Page::Run(_))
    }

    pub(super) fn run_id(&self) -> Option<&str> {
        match &self.page {
            Page::Run(id) => Some(id),
            _ => None,
        }
    }

    pub(super) fn uses_composer(&self) -> bool {
        matches!(self.page, Page::Detail)
            && self.input
            && self.picker.is_none()
            && !self.work.focused
    }

    pub(super) fn composer(&self) -> Option<&Composer> {
        (!self.is_chat()).then(|| &self.drafts[&self.matter_id])
    }

    pub(super) fn composer_mut(&mut self) -> &mut Composer {
        self.drafts.entry(self.matter_id.clone()).or_default()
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
    ) -> FrostView<'a> {
        let page = match &self.page {
            Page::Chat => FrostPage::Chat,
            Page::Detail => FrostPage::Matter(&self.detail),
            Page::Run(id) => self
                .detail
                .runs
                .iter()
                .find(|run| &run.session_id == id)
                .map_or(FrostPage::Matter(&self.detail), |run| {
                    FrostPage::Run(&self.detail, run)
                }),
        };
        let overlay = self.picker.as_ref().map(|picker| match picker {
            Picker::Bots {
                query,
                indices,
                selected,
            } => FrostOverlay::Bots {
                query,
                indices,
                selected: *selected,
            },
            Picker::Commands(selected) => FrostOverlay::Commands {
                selected: *selected,
            },
        });
        FrostView {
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
            input_focused: match self.page {
                Page::Chat => !self.work.focused && self.sidebar_selected.is_none(),
                Page::Detail => self.input && !self.work.focused,
                Page::Run(_) => false,
            },
        }
    }

    pub(super) fn refresh_list(
        &mut self,
        host: &NativeProjectHost,
        workspace: &str,
        tasks: &[BotTaskRow],
        zh: bool,
    ) {
        let list = request(
            host,
            workspace,
            "project.matter.list",
            json!({"page":{"limit":100,"deliveredLimit":100}}),
        );
        if list["ok"] != true {
            self.work.error = Some(format!("Matter · {}", text(&list["code"])));
            return;
        }
        self.work.error = None;
        let now = parse_iso_ms(&now_iso()).unwrap_or_default();
        let needs: HashSet<_> = entries(&list["needsYou"])
            .filter_map(|row| row["matterId"].as_str())
            .collect();
        let legacy_keys: Vec<_> = tasks
            .iter()
            .map(|task| json!({"sessionId":task.session_id}))
            .collect();
        let owners = MatterService::new(host.data_home())
            .session_owners(workspace, &legacy_keys)
            .ok();
        let mut groups = Vec::new();
        for kind in MatterGroup::ALL {
            let key = match kind {
                MatterGroup::NeedsYou => "needsYou",
                MatterGroup::Active => "active",
                MatterGroup::Delivered => "delivered",
                MatterGroup::Cancelled => "cancelled",
                MatterGroup::Legacy => "",
            };
            let mut rows: Vec<_> = entries(&list[key])
                .filter_map(|row| {
                    let id = row["matterId"].as_str()?;
                    let status = text(&row["status"]);
                    if (kind == MatterGroup::Active && needs.contains(id))
                        || (kind == MatterGroup::Delivered && status != "delivered")
                    {
                        return None;
                    }
                    Some(WorkRow {
                        target: WorkTarget::Matter(id.to_owned()),
                        number: row["number"].as_u64(),
                        title: text(&row["title"]).to_owned(),
                        status: status.to_owned(),
                        reason: text(&row["waitReason"]).to_owned(),
                        when: relative(text(&row["lastEffectiveChangeAt"]), now, zh),
                    })
                })
                .collect();
            if kind == MatterGroup::Legacy
                && let Some(owners) = &owners
            {
                rows.extend(
                    tasks
                        .iter()
                        .zip(owners)
                        .filter(|(_, owner)| owner.is_none())
                        .map(|(task, _)| WorkRow {
                            target: WorkTarget::Legacy(task.session_id.clone()),
                            number: None,
                            title: task.title.clone(),
                            status: task.status.clone(),
                            reason: if zh {
                                "只读详情"
                            } else {
                                "Read-only details"
                            }
                            .to_owned(),
                            when: relative(&task.updated_at, now, zh),
                        }),
                );
            }
            let count = match kind {
                MatterGroup::Active => list["activeCount"]
                    .as_u64()
                    .map_or(rows.len(), |n| (n as usize).saturating_sub(needs.len())),
                MatterGroup::Cancelled => list["cancelledCount"]
                    .as_u64()
                    .map_or(rows.len(), |n| n as usize),
                _ => rows.len(),
            };
            groups.push(WorkGroup { kind, rows, count });
        }
        self.work.groups = groups;
        let selected = self.work.selected.as_ref();
        if !self.work.targets().any(|item| Some(&item) == selected) {
            let first = self.work.targets().next();
            self.work.selected = first;
        }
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
        let doc = detail(host, workspace, id, 0, 40);
        if doc["ok"] != true {
            return Err(text(&doc["code"]).to_owned());
        }
        self.matter_id = id.to_owned();
        self.drafts.entry(id.to_owned()).or_default();
        self.page = Page::Detail;
        self.work.focused = false;
        self.input = false;
        self.scroll = 0;
        self.detail_scroll = 0;
        self.apply_detail(host, workspace, doc);
        self.target = self.detail_targets().first().copied().unwrap_or_default();
        Ok(())
    }

    pub(super) fn refresh_detail(&mut self, host: &NativeProjectHost, workspace: &str) {
        if !self.is_chat() {
            let mut doc = detail(host, workspace, &self.matter_id, 0, 40);
            if let Some(after) = doc["lastActivitySeq"]
                .as_u64()
                .filter(|n| *n > 40)
                .map(|n| n - 40)
            {
                doc = detail(host, workspace, &self.matter_id, after, 40);
            }
            if doc["ok"] == true {
                self.apply_detail(host, workspace, doc);
            } else {
                self.work.error = Some(format!("Matter · {}", text(&doc["code"])));
                self.page = Page::Chat;
            }
        }
    }

    fn apply_detail(&mut self, host: &NativeProjectHost, workspace: &str, doc: Value) {
        let matter = &doc["matter"];
        let unresolved = &matter["needsYouDecision"];
        let decision = unresolved.is_object().then(|| MatterDecision {
            context: text(&unresolved["context"]).to_owned(),
            question: text(&unresolved["question"]).to_owned(),
            options: entries(&unresolved["options"])
                .take(3)
                .map(|option| {
                    (
                        text(&option["label"]).to_owned(),
                        option["recommended"] == true,
                    )
                })
                .collect(),
        });
        let run_id = if let Page::Run(id) = &self.page {
            Some(id.as_str())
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
        let mut activities: Vec<_> = entries(&doc["activities"])
            .filter_map(|activity| {
                Some(MatterActivity {
                    seq: activity["seq"].as_u64()?,
                    actor: text(&activity["actorKind"]).to_owned(),
                    kind: text(&activity["kind"]).to_owned(),
                    body: text(&activity["body"]).to_owned(),
                })
            })
            .collect();
        activities.sort_by_key(|activity| activity.seq);
        let git = if matter["delivery"]["git"].is_object() {
            lineage(&matter["delivery"]["git"])
        } else {
            runs.first().map_or_else(String::new, |run| run.git.clone())
        };
        self.detail = MatterDetail {
            number: matter["number"].as_u64().unwrap_or_default(),
            title: text(&matter["title"]).to_owned(),
            status: text(&matter["status"]).to_owned(),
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

    pub(super) fn write(
        &mut self,
        host: &NativeProjectHost,
        workspace: &str,
        option: Option<usize>,
    ) -> Result<(), String> {
        let (method, payload) = if let Some(index) = option {
            let matter = &self.doc["matter"];
            let card = &matter["needsYouDecision"];
            let option = card["options"]
                .get(index)
                .and_then(|row| row["id"].as_str())
                .ok_or("DECISION_CLOSED")?;
            let request_id = card["requestId"].as_str().ok_or("DECISION_CLOSED")?;
            let revision = matter["revision"].as_u64().ok_or("REVISION_CONFLICT")?;
            let seed = format!(
                "tui-answer:{}:{request_id}:{revision}:{option}",
                self.matter_id
            );
            let operation = retry_operation(&mut self.decision_retry, seed);
            (
                "project.matter.answer_decision",
                json!({
                    "matterId":self.matter_id, "operationId":operation,
                    "revision":revision,"briefRevision":matter["briefRevision"],
                    "answer":{"requestId":request_id,"optionId":option},
                }),
            )
        } else {
            let body = self.composer_mut().draft().trim().to_owned();
            if body.is_empty() {
                return Ok(());
            }
            let id = self.matter_id.clone();
            if self
                .comment_retry
                .as_ref()
                .is_none_or(|(old_id, old_body, _)| old_id != &id || old_body != &body)
            {
                self.comment_retry =
                    Some((id.clone(), body.clone(), uuid::Uuid::new_v4().to_string()));
            }
            let operation = self
                .comment_retry
                .as_ref()
                .map(|(_, _, operation)| operation.as_str());
            (
                "project.matter.comment",
                json!({"matterId": id, "operationId":operation, "body":body}),
            )
        };
        let result = request(host, workspace, method, payload);
        self.refresh_detail(host, workspace);
        if result["ok"] != true {
            return Err(text(&result["code"]).to_owned());
        }
        if option.is_none() {
            self.composer_mut().accepted();
            self.comment_retry = None;
        } else {
            self.decision_retry = None;
        }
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

    pub(super) fn toggle_bots(&mut self, cols: u16, bots: &[BotRowView], current: Option<&str>) {
        let index = current
            .and_then(|id| bots.iter().position(|bot| bot.workspace_id == id))
            .unwrap_or(0);
        if cols >= 144 {
            self.sidebar = !self.sidebar;
            self.sidebar_selected = self.sidebar.then_some(index);
            self.work.focused = false;
        } else if matches!(self.picker, Some(Picker::Bots { .. })) {
            self.picker = None;
        } else {
            self.picker = Some(Picker::Bots {
                query: String::new(),
                indices: (0..bots.len()).collect(),
                selected: index,
            });
        }
    }

    pub(super) fn command_picker(&mut self) {
        self.picker = if matches!(self.picker, Some(Picker::Commands(_))) {
            None
        } else {
            Some(Picker::Commands(0))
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
                Picker::Commands(selected) => match key.code {
                    KeyCode::Up => {
                        *selected = selected.saturating_sub(1);
                        Event::Handled
                    }
                    KeyCode::Down => {
                        *selected = (*selected + 1).min(FROST_COMMANDS.len() - 1);
                        Event::Handled
                    }
                    KeyCode::Enter => {
                        let command = FROST_COMMANDS[*selected].0;
                        self.picker = None;
                        Event::Command(command)
                    }
                    _ => Event::Handled,
                },
                Picker::Bots {
                    query,
                    indices,
                    selected,
                } => {
                    match key.code {
                        KeyCode::Up => *selected = selected.saturating_sub(1),
                        KeyCode::Down => {
                            *selected = (*selected + 1).min(indices.len().saturating_sub(1))
                        }
                        KeyCode::Enter => {
                            if let Some(index) = indices.get(*selected).copied() {
                                self.picker = None;
                                return Event::SwitchBot(index);
                            }
                        }
                        KeyCode::Backspace | KeyCode::Char(_) => {
                            match key.code {
                                KeyCode::Backspace => {
                                    query.pop();
                                }
                                KeyCode::Char(c)
                                    if !key
                                        .modifiers
                                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                                        && query.len() < 128 =>
                                {
                                    query.push(c)
                                }
                                _ => return Event::Handled,
                            }
                            let needle = query.to_lowercase();
                            *indices = bots
                                .iter()
                                .enumerate()
                                .filter(|(_, bot)| fuzzy(&bot.display_name.to_lowercase(), &needle))
                                .map(|(i, _)| i)
                                .collect();
                            *selected = 0;
                        }
                        _ => {}
                    }
                    Event::Handled
                }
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
                KeyCode::Esc | KeyCode::BackTab => {
                    self.work.focused = false;
                    if cols < 104 {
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
        if let Page::Run(id) = &self.page {
            return match key.code {
                KeyCode::Esc => {
                    self.page = Page::Detail;
                    self.scroll = self.detail_scroll;
                    Event::LeaveRun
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
        if matches!(self.page, Page::Detail) {
            return match key.code {
                KeyCode::Esc => {
                    self.page = Page::Chat;
                    self.input = false;
                    Event::Handled
                }
                KeyCode::Tab | KeyCode::BackTab => {
                    self.input = !self.input;
                    Event::Handled
                }
                KeyCode::Enter if self.input && !key.modifiers.contains(KeyModifiers::SHIFT) => {
                    Event::Comment
                }
                KeyCode::Char(c @ '1'..='3') if !self.input && key.modifiers.is_empty() => {
                    Event::Answer(c as usize - '1' as usize)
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
                        self.page = Page::Run(id.clone());
                        self.detail_scroll = self.scroll;
                        self.scroll = 0;
                        Event::Run(id)
                    }
                    DetailTarget::Option(index) => Event::Answer(index),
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
            KeyCode::Esc if cols < 104 && self.work.visible => {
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

fn fuzzy(name: &str, query: &str) -> bool {
    let mut name = name.chars();
    query
        .chars()
        .all(|wanted| name.by_ref().any(|character| character == wanted))
}

fn retry_operation(retry: &mut Option<(String, String)>, key: String) -> &str {
    if retry.as_ref().is_none_or(|(current, _)| current != &key) {
        *retry = Some((key, uuid::Uuid::new_v4().to_string()));
    }
    retry
        .as_ref()
        .map_or("", |(_, operation)| operation.as_str())
}
