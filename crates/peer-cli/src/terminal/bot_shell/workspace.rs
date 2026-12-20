//! Navigation and group input share the device daemon's workspace projections.
use super::*;
use crate::workspace_rpc::{Reply, connect, request};
use ratatui::{
    Frame,
    layout::{Constraint, Layout},
    style::{Modifier, Style},
    widgets::{List, ListItem, ListState, Paragraph, Wrap},
};
use serde_json::{Value, json};
use std::path::Path;

#[derive(Clone, PartialEq)]
pub(super) enum Location {
    Navigation,
    Chats,
    Pages,
    Routines,
    Skills,
    Vault,
    Rules,
    Templates,
    GlobalRules,
    Browser(String, String),
    Approval {
        group: Option<String>,
        turn: String,
        workspace: String,
        conversation: String,
        id: String,
    },
    Members(String),
    Group(String),
    Page(String),
    Runs(String, String, String),
    Template(String),
    Origin(String, String),
    Matter(String, String),
    Bot(String),
}
impl Location {
    fn title(&self) -> &'static str {
        match self {
            Self::Navigation => "Workspace",
            Self::Chats => "Chats",
            Self::Pages | Self::Page(_) => "Pages",
            Self::Routines | Self::Runs(..) => "Routines",
            Self::Skills => "Reusable Skills",
            Self::Vault => "Vault",
            Self::Rules => "Approval rules",
            Self::GlobalRules => "Global rules",
            Self::Templates | Self::Template(_) => "Templates",
            Self::Group(_) => "Group Chats",
            Self::Approval { group: Some(_), .. } => "Group tool approval",
            Self::Approval { group: None, .. } => "Daemon browser approval",
            Self::Browser(..) => "Browser · Daemon",
            Self::Members(_) => "Group members",
            Self::Origin(..) => "Source conversation",
            Self::Matter(..) => "Matter",
            Self::Bot(_) => "Bot",
        }
    }
}
#[derive(Clone)]
struct Row {
    label: String,
    target: Option<Location>,
}
impl Row {
    fn link(label: impl Into<String>, target: Location) -> Self {
        Self {
            label: label.into(),
            target: Some(target),
        }
    }
    fn text(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            target: None,
        }
    }
}
#[derive(Default)]
struct GroupDraft {
    composer: Composer,
    mentions: Vec<Value>,
    attempt: Option<(Value, String)>,
    complete: Option<usize>,
}
#[derive(Default)]
pub(super) struct WorkspaceView {
    stack: Vec<(Location, usize)>,
    suspended: bool,
    query: String,
    page_filter: usize,
    page_search: String,
    search_draft: Option<String>,
    include_revoked: bool,
    member_attempt: Option<(Value, String)>,
    review_card: Value,
    review_size: Option<(u16, u16)>,
    review_operation: Option<(String, String)>,
    rows: Vec<Row>,
    selected: usize,
    detail: String,
    error: String,
    drafts: HashMap<String, GroupDraft>,
    members: Vec<(String, String)>,
    group_revision: u64,
    last_refresh: Option<Instant>,
    member_line: String,
    cursor: Option<String>,
}
fn string<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or_default()
}
fn items<'a>(v: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    v[key].as_array().into_iter().flatten()
}

impl WorkspaceView {
    pub(super) fn location(&self) -> Option<&Location> {
        if self.suspended {
            None
        } else {
            self.stack.last().map(|(loc, _)| loc)
        }
    }
    pub(super) fn active(&self) -> bool {
        self.location().is_some()
    }
    pub(super) fn close(&mut self) {
        self.suspended = false;
        self.stack.clear();
    }
    pub(super) async fn resume(&mut self, home: &Path, bots: &[BotRowView]) {
        if self.suspended {
            self.suspended = false;
            self.reload(home, bots, false).await;
        }
    }
    fn navigate(&mut self, loc: Location) {
        self.suspended = false;
        if let Some(last) = self.stack.last_mut() {
            last.1 = self.selected;
        }
        self.review_size = None;
        self.review_operation = None;
        self.query.clear();
        self.search_draft = None;
        self.member_attempt = None;
        self.stack.push((loc, 0));
        self.selected = 0;
        self.cursor = None;
    }
    pub(super) async fn open(&mut self, loc: Location, home: &Path, bots: &[BotRowView]) {
        self.navigate(loc);
        self.reload(home, bots, false).await;
    }
    pub(super) fn paste(&mut self, text: String) {
        if let Some(draft) = &mut self.search_draft {
            draft.extend(
                text.chars()
                    .filter(|c| !c.is_control())
                    .take(160usize.saturating_sub(draft.chars().count())),
            );
            return;
        }
        if let Some(Location::Group(id)) = self.location().cloned() {
            let draft = self.drafts.entry(id).or_default();
            Self::edit(draft, Action::Insert(text));
        }
    }
    fn edit(draft: &mut GroupDraft, action: Action) {
        let before = draft.composer.draft().to_owned();

        draft.composer.apply(action);
        let after = draft.composer.draft();
        if before == after {
            return;
        }
        let cursor = draft.composer.cursor();
        // Detect the replaced span in Unicode scalars before translating to the
        // daemon's UTF-16 offsets. Edits can join adjacent grapheme clusters.
        let prefix = before
            .chars()
            .zip(after.chars())
            .take_while(|(a, b)| a == b)
            .map(|(c, _)| c.len_utf8())
            .sum::<usize>();
        let suffix = before[prefix..]
            .chars()
            .rev()
            .zip(after[prefix..].chars().rev())
            .take_while(|(a, b)| a == b)
            .map(|(c, _)| c.len_utf8())
            .sum::<usize>();
        let start = before[..prefix].encode_utf16().count();
        let old_end = before[..before.len() - suffix].encode_utf16().count();
        let new_end = after[..after.len() - suffix].encode_utf16().count();
        draft.mentions.retain_mut(|m| {
            let (s, e) = (
                m["start"].as_u64().unwrap_or_default() as usize,
                m["end"].as_u64().unwrap_or_default() as usize,
            );
            if e <= start {
                return true;
            }
            if s < old_end {
                return false;
            }
            m["start"] = json!(s - old_end + new_end);
            m["end"] = json!(e - old_end + new_end);
            true
        });
        draft.complete = after[..cursor].ends_with('@').then_some(0);
    }
    async fn reload(&mut self, home: &Path, bots: &[BotRowView], append: bool) {
        let Some(loc) = self.location().cloned() else {
            return;
        };
        self.review_card = Value::Null;
        self.last_refresh = Some(Instant::now());
        let mut rows = Vec::new();
        let mut detail = String::new();
        if matches!(loc, Location::Navigation | Location::Chats) {
            for anchor in [
                Location::Chats,
                Location::Pages,
                Location::Routines,
                Location::Vault,
            ] {
                rows.push(Row::link(anchor.title(), anchor));
            }
            for bot in bots {
                let prefix = if bot.is_global { "[Global] " } else { "" };
                rows.push(Row::link(
                    format!("{prefix}{}", bot.display_name),
                    Location::Bot(bot.workspace_id.clone()),
                ));
                if bot.is_global && bot.pinned {
                    rows.push(Row::text("─"));
                }
            }
        }
        let result: Reply<()> = async {
            let mut client = connect(home).await?;
            match &loc {
                Location::Navigation | Location::Chats => {
                    let bot_ids: Vec<_> = bots.iter().map(|b| &b.workspace_id).collect();
                    let presence = request(
                        &mut client,
                        "presence.snapshot",
                        json!({"entityKind":"bot","entityIds":bot_ids}),
                    )
                    .await?;
                    let state_for = |id: &str| {
                        items(&presence, "snapshots")
                            .find(|p| p["entityId"] == id)
                            .and_then(|p| p["state"].as_str())
                            .unwrap_or("unknown")
                    };
                    for row in &mut rows {
                        if let Some(Location::Bot(id)) = &row.target {
                            row.label.push_str(&format!(" · {}", state_for(id)));
                        }
                    }
                    let teams = request(&mut client, "workspace.botTeams.get", json!({})).await?;
                    let mut assigned = HashSet::new();
                    let mut team_rows = Vec::new();
                    for t in items(&teams, "groups") {
                        team_rows.push(Row::text(format!("Bot Team · {}", string(t, "title"))));
                        for id in items(t, "memberBotIds").filter_map(Value::as_str) {
                            if let Some(b) = bots.iter().find(|b| b.workspace_id == id) {
                                team_rows.push(Row::link(
                                    format!(
                                        "  {}{} · {}",
                                        if b.is_global { "[Global] " } else { "" },
                                        b.display_name,
                                        state_for(id)
                                    ),
                                    Location::Bot(id.into()),
                                ));
                                assigned.insert(id.to_owned());
                            }
                        }
                    }
                    rows.retain(
                        |r| !matches!(&r.target,Some(Location::Bot(id)) if assigned.contains(id)),
                    );
                    rows.extend(team_rows);
                    let groups = request(
                        &mut client,
                        "group.chat.list",
                        json!({"archived":false,"limit":100}),
                    )
                    .await?;
                    rows.push(Row::text("Group Chats"));
                    rows.extend(items(&groups, "items").map(|g| {
                        Row::link(
                            string(&g["meta"], "title"),
                            Location::Group(string(&g["meta"], "id").into()),
                        )
                    }));
                }
                Location::Group(id) | Location::Members(id) => {
                    let group =
                        request(&mut client, "group.chat.get", json!({"groupChatId":id})).await?;
                    self.group_revision = group["meta"]["revision"].as_u64().unwrap_or_default();
                    self.members = items(&group, "effectiveMembers")
                        .map(|m| (string(m, "botId").into(), string(m, "name").into()))
                        .collect();
                    self.member_line = format!(
                        "{} · {}",
                        string(&group["meta"], "title"),
                        self.members
                            .iter()
                            .map(|(id, n)| format!(
                                "[@{n}{}]",
                                if group["meta"]["coordinatorBotId"] == *id {
                                    " ★"
                                } else {
                                    ""
                                }
                            ))
                            .collect::<Vec<_>>()
                            .join(" ")
                    );
                    if matches!(loc, Location::Members(_)) {
                        for bot in bots {
                            let member = self.members.iter().any(|(id, _)| *id == bot.workspace_id);
                            rows.push(Row::link(
                                format!(
                                    "{} {}{}",
                                    if member { "[x]" } else { "[ ]" },
                                    bot.display_name,
                                    if group["meta"]["coordinatorBotId"] == bot.workspace_id {
                                        " ★"
                                    } else {
                                        ""
                                    }
                                ),
                                Location::Bot(bot.workspace_id.clone()),
                            ));
                        }
                    } else {
                        let stream = request(
                            &mut client,
                            "group.chat.window",
                            json!({"groupChatId":id,"limit":100}),
                        )
                        .await?;
                        for e in items(&stream, "events") {
                            let payload = &e["payload"];
                            let bot = string(e, "authorBotId");
                            let author = self
                                .members
                                .iter()
                                .find(|(id, _)| id == bot)
                                .map(|(_, n)| n.as_str())
                                .unwrap_or_else(|| string(e, "authorKind"));
                            let kind = string(e, "type");
                            let text = payload["text"]
                                .as_str()
                                .or(payload["summary"].as_str())
                                .or(payload["state"].as_str())
                                .unwrap_or(kind);
                            let text = if kind=="handoff" {
                                let target=string(payload,"targetBotId");
                                let name=self.members.iter().find(|(id,_)|id==target).map_or(target,|(_,n)|n.as_str());
                                format!("-> {name} · {}",string(payload,"reason"))
                            }else {text.to_owned()};
                            let target = match kind {
                                "approval_ref" => Some(Location::Approval {
                                    group: Some(id.clone()),
                                    turn: string(payload, "turnId").into(),
                                    workspace: string(payload, "workspaceId").into(),
                                    conversation: string(payload, "conversationId").into(),
                                    id: string(payload, "approvalId").into(),
                                }),
                                "matter_ref" => Some(Location::Matter(
                                    string(payload, "workspaceId").into(),
                                    string(payload, "matterId").into(),
                                )),
                                "page_ref" => {
                                    Some(Location::Page(string(payload, "pageId").into()))
                                }
                                _ => None,
                            };
                            rows.push(Row {
                                label: format!("{author} · {text}"),
                                target,
                            });
                        }
                        self.drafts.entry(id.clone()).or_default();
                    }
                }
                Location::Approval {
                    workspace,
                    conversation,
                    id,
                    ..
                } => {
                    self.review_card =
                        fetch_approval(&mut client, workspace, conversation, id).await?;
                }
                Location::Origin(workspace, matter) => {
                    (self.selected, rows) = source_conversation(&mut client, workspace, matter).await?;
                }
                Location::Browser(workspace, conversation) => {
                    let status = request(
                        &mut client, "browser.control",
                        json!({"action":"status","workspaceId":workspace,"conversationId":conversation}),
                    ).await?;
                    let takeover = &status["takeover"];
                    let entry = takeover["entry"].as_str().or_else(|| takeover["reason"].as_str())
                        .or_else(|| takeover["surface"].as_str()).unwrap_or_default();
                    rows.push(Row::text(format!("Default · {}\nTakeover · {entry}", string(&status, "defaultTarget"))));
                    let approvals = request(
                        &mut client, "project.bot.listApprovals",
                        json!({"workspaceId":workspace,"conversationId":conversation,"directTurn":true}),
                    ).await?;
                    for choice in items(&status, "selections") {
                        let id = string(choice, "selectionId");
                        let details = &choice["details"];
                        let name = details["origin"].as_str().or_else(|| details["profile"]["name"].as_str()).unwrap_or_default();
                        let target = details["targetId"].as_str().or_else(|| details["profile"]["profileId"].as_str()).unwrap_or_default();
                        rows.push(Row::text(format!("{} · {name}\n{id} · {}s\nTarget · {target}",
                            string(details, "targetKind"), choice["expiresInSeconds"])));
                        if let Some(turn) = choice["turnId"].as_str() {
                            for card in items(&approvals,"directCards").filter(|row| {
                                row["refs"]["turnId"] == turn && row["allowedDecisions"].is_array()
                            }) {
                                rows.push(Row::link(format!("Review · {}",string(card,"content")), Location::Approval {
                                    group: None, turn: turn.into(), workspace: workspace.clone(), conversation: conversation.clone(),
                                    id: string(&card["refs"], "approvalId").into(),
                                }));
                            }
                        }
                    }
                    rows.push(Row::text("/browser run <selection-id> <request>"));
                }
                Location::Vault => rows.extend(
                    [Location::GlobalRules, Location::Templates, Location::Rules]
                        .map(|l| Row::link(l.title(), l)),
                ),
                Location::Page(id) => {
                    let page = request(&mut client, "page.get", json!({"pageId":id})).await?;
                    detail = format!(
                        "{} · revision {}\n{}\n{}",
                        string(&page["record"], "title"),
                        page["record"]["revision"],
                        id,
                        string(&page, "content")
                    );
                    if page["record"]["format"] == "html_canvas" {
                        detail = format!("HTML Canvas · source view (native terminal)\npeer page get {id} --revision {} --json\nSource · {}\n{detail}", page["record"]["revision"],page["record"]["ownerBotId"]);
                    }
                }
                Location::Template(id) => {
                    let v = request(&mut client, "vault.templates.get", json!({"templateId":id}))
                        .await?;
                    detail = string(&v["template"], "content").into();
                }
                Location::GlobalRules => {
                    detail = string(
                        &request(&mut client, "vault.global_rules.get", json!({})).await?,
                        "content",
                    )
                    .into();
                }
                Location::Skills => {
                    let projects = peer_project_agent::ProjectRegistry::new(home).list()
                        .map_err(|_| crate::workspace_rpc::failure("REGISTRY_UNAVAILABLE","Cannot read the project registry."))?;
                    let paths: Vec<_> = projects.iter().filter(|entry| bots.iter().any(|bot| bot.workspace_id == entry.workspace_id))
                        .map(|entry| &entry.real_path).collect();
                    let skills = request(&mut client, "classic.skills.list", json!({"workspacePaths":paths})).await?;
                    for skill in skills.as_array().into_iter().flatten() {
                        let enabled = if skill["enabled"] == true { "mounted" } else { "unmounted" };
                        rows.push(Row::text(format!("{} · {} · {} · {enabled}",string(skill,"skillId"), string(skill,"scope"),string(skill,"source"))));
                    }
                }
                Location::Pages
                | Location::Routines
                | Location::Rules
                | Location::Templates
                | Location::Runs(..) => {
                    let method = match loc {
                        Location::Pages => "page.list",
                        Location::Routines => "routine.list",
                        Location::Rules => "vault.rules.list",
                        Location::Templates => "vault.templates.list",
                        _ => "routine.runs",
                    };
                    let mut p = json!({"limit":50});
                    if append {
                        p["cursor"] = json!(self.cursor);
                    }
                    if loc == Location::Pages {
                        match self.page_filter {
                            1 => p["kind"] = "matter_dossier".into(),
                            2 => p["kind"] = "document".into(),
                            3 => p["pinned"] = true.into(),
                            _ => (),
                        }
                        p["query"] = self.page_search.as_str().into();
                    }
                    if loc == Location::Rules {
                        p["includeRevoked"] = self.include_revoked.into();
                    }
                    if let Location::Runs(id, ..) = &loc {
                        p["routineId"] = id.as_str().into();
                    }
                    let v = request(&mut client, method, p).await?;
                    self.cursor = v["nextCursor"].as_str().map(str::to_owned);
                    for item in items(&v, "items") {
                        let id = string(item, "id").to_owned();
                        let target = match loc {
                            Location::Pages if item["kind"] == "matter_dossier" => id
                                .strip_prefix("matter:")
                                .and_then(|s| s.rsplit_once(':'))
                                .map(|(w, m)| Location::Matter(w.into(), m.into())),
                            Location::Pages => Some(Location::Page(id.clone())),
                            Location::Routines if item["readOnly"] != true => {
                                Some(Location::Runs(id.clone(),string(item,"targetKind").into(),string(item,"targetId").into()))
                            }
                            Location::Runs(_, ref kind, ref owner) if item["conversationId"].is_string() => {
                                if kind == "group_chat" && item["conversationId"] == owner.as_str() {
                                    Some(Location::Group(owner.clone()))
                                } else if kind == "bot" && bots.iter().any(|bot| bot.workspace_id == *owner) {
                                    Some(Location::Bot(owner.clone()))
                                } else {
                                    None
                                }
                            }
                            Location::Routines if item["sourceKind"] == "project_watch" => {
                                Some(Location::Bot(string(item, "targetId").into()))
                            }
                            Location::Templates => Some(Location::Template(id.clone())),
                            _ => None,
                        };
                        let label = item["name"]
                            .as_str()
                            .or(item["title"].as_str())
                            .or(item["capability"].as_str())
                            .unwrap_or(&id);
                        let state = item["diagnostic"]
                            .as_str()
                            .or(item["status"].as_str())
                            .or(item["decision"].as_str())
                            .unwrap_or_default();
                        let description = match loc {
                            Location::Pages => format!("{label} · {} · r{}{}", string(item,"format"), item["revision"], if item["pinned"] == true {" · pinned"} else {""}),
                            Location::Runs(..) => format!("{id} · {state} · {}", string(item,"conversationId")),
                            Location::Routines => format!("{label} · {} · {} {state}",string(item,"targetId"),if item["enabled"] == true {"on"} else {"off"}),
                            Location::Rules => format!("{label} · {} · {state} · {}", item["botScope"],item["scopeConstraint"]),
                            _ => format!("{label} {state}"),
                        };
                        rows.push(Row {
                            label: description,
                            target,
                        });
                    }
                }
                _ => (),
            }
            Ok(())
        }
        .await;
        self.error = result
            .err()
            .map(|v| string(&v, "code").to_owned())
            .unwrap_or_default();
        if append {
            self.rows.extend(rows);
        } else {
            self.rows = rows;
        }
        self.detail = detail;
        self.selected = self.selected.min(self.rows.len().saturating_sub(1));
    }
    pub(super) async fn refresh_group(&mut self, home: &Path, bots: &[BotRowView]) -> bool {
        if (matches!(
            self.location(),
            Some(Location::Group(_) | Location::Browser(..))
        ) || (self.active()
            && matches!(
                self.error.as_str(),
                "DAEMON_UNAVAILABLE" | "RPC_DISCONNECTED" | "RPC_TIMEOUT"
            )))
            && self
                .last_refresh
                .is_none_or(|t| t.elapsed() > Duration::from_secs(2))
        {
            self.reload(home, bots, false).await;
            true
        } else {
            false
        }
    }
    pub(super) async fn key(
        &mut self,
        key: KeyEvent,
        home: &Path,
        bots: &[BotRowView],
    ) -> Option<Location> {
        let loc = self.location()?.clone();
        if key.kind != KeyEventKind::Press {
            return None;
        }
        if loc == Location::Pages
            && let Some(draft) = &mut self.search_draft
        {
            match key.code {
                KeyCode::Enter => {
                    self.page_search = self.search_draft.take().unwrap_or_default();
                    self.selected = 0;
                    self.reload(home, bots, false).await;
                }
                KeyCode::Esc => self.search_draft = None,
                KeyCode::Backspace => {
                    draft.pop();
                }
                KeyCode::Char(c)
                    if KeyModifiers::SHIFT.contains(key.modifiers)
                        && !c.is_control()
                        && draft.chars().count() < 160 =>
                {
                    draft.push(c)
                }
                _ => (),
            }
            return None;
        }
        if loc == Location::Pages && key.code == KeyCode::Char('/') {
            self.search_draft = Some(self.page_search.clone());
            return None;
        }
        if matches!(key.code, KeyCode::Tab | KeyCode::BackTab) {
            match loc {
                Location::Pages => {
                    self.page_filter =
                        (self.page_filter + if key.code == KeyCode::Tab { 1 } else { 3 }) % 4
                }
                Location::Rules => self.include_revoked = !self.include_revoked,
                Location::Routines => {
                    self.open(Location::Skills, home, bots).await;
                    return None;
                }
                Location::Skills => {
                    self.stack.pop();
                    self.selected = self.stack.last().map(|(_, n)| *n).unwrap_or_default();
                    self.reload(home, bots, false).await;
                    return None;
                }
                _ => (),
            }
            if matches!(loc, Location::Pages | Location::Rules) {
                self.selected = 0;
                self.reload(home, bots, false).await;
                return None;
            }
        }
        if let Location::Approval {
            workspace,
            conversation,
            id,
            group,
            turn,
        } = &loc
        {
            match key.code {
                KeyCode::Esc => {
                    self.stack.pop();
                    self.reload(home, bots, false).await;
                }
                KeyCode::Char('c') if key.modifiers == KeyModifiers::CONTROL => {
                    let result = async {
                        let mut client = connect(home).await?;
                        if let Some(group) = group {
                            request(
                                &mut client,
                                "group.chat.cancel",
                                json!({"groupChatId":group,"turnId":turn,"scope":"turn"}),
                            )
                            .await
                        } else {
                            request(
                                &mut client,
                                "project.bot.stopResponse",
                                json!({"workspaceId":workspace,"turnId":turn}),
                            )
                            .await
                        }
                    }
                    .await;
                    if let Err(e) = result {
                        self.error = string(&e, "code").into();
                    } else {
                        self.stack.pop();
                        self.reload(home, bots, false).await;
                    }
                }
                KeyCode::PageUp | KeyCode::Up => {
                    self.selected =
                        self.selected
                            .saturating_sub(if key.code == KeyCode::Up { 1 } else { 6 })
                }
                KeyCode::PageDown | KeyCode::Down => {
                    self.selected =
                        self.selected
                            .saturating_add(if key.code == KeyCode::Down { 1 } else { 6 })
                }
                KeyCode::Char(n @ '1'..='3') if key.modifiers.is_empty() => {
                    let size = crossterm::terminal::size().unwrap_or_default();
                    if n != '3'
                        && (self.review_size != Some(size)
                            || !peer_tui::frost::project_review_fits(size))
                    {
                        return None;
                    }
                    let decision = match n {
                        '1' => "allow_once",
                        '2' => "allow_always",
                        _ => "deny",
                    };
                    if !items(&self.review_card, "allowedDecisions").any(|v| v == decision) {
                        return None;
                    }
                    let operation = &mut self.review_operation;
                    if operation.is_none() {
                        *operation = Some((decision.into(), uuid::Uuid::new_v4().to_string()));
                    }
                    let (choice, operation) = operation.as_ref()?;
                    if choice != decision {
                        self.error = "Retry the pending decision.".into();
                        return None;
                    }
                    let result = async {
                        let mut client=connect(home).await?;
                        let current=fetch_approval(&mut client,workspace,conversation,id).await?;
                        if current["policyRevision"]!=self.review_card["policyRevision"] || current["approvalReview"]!=self.review_card["approvalReview"] || current["suggestedRuleScope"]!=self.review_card["suggestedRuleScope"] || !items(&current,"allowedDecisions").any(|v|v==decision){
                            return Err(crate::workspace_rpc::failure("APPROVAL_CHANGED","Reopen the review to see its current scope."));
                        }
                        request(&mut client,"project.bot.decideApproval",json!({"workspaceId":workspace,"approvalId":id,"decision":decision,"expectedPolicyRevision":current["policyRevision"],"operationId":operation})).await
                    }.await;
                    match result {
                        Ok(_) => {
                            self.stack.pop();
                            self.reload(home, bots, false).await;
                        }
                        Err(e) => {
                            self.error = string(&e, "code").into();
                            self.review_size = None;
                        }
                    }
                }
                _ => (),
            }
            return None;
        }
        if let Location::Members(id) = &loc
            && (key.code == KeyCode::Enter
                || key.code == KeyCode::Char('c') && key.modifiers.is_empty())
        {
            let Some(Location::Bot(target)) =
                self.rows.get(self.selected).and_then(|r| r.target.as_ref())
            else {
                return None;
            };
            let mut ids: Vec<_> = self.members.iter().map(|(id, _)| id.clone()).collect();
            let patch = if key.code == KeyCode::Enter {
                if ids.contains(target) {
                    ids.retain(|s| s != target);
                } else {
                    ids.push(target.clone());
                }
                json!({"memberBotIds":ids})
            } else {
                json!({"coordinatorBotId":target})
            };
            let mut payload =
                json!({"groupChatId":id,"expectedRevision":self.group_revision,"patch":patch});
            if self
                .member_attempt
                .as_ref()
                .is_none_or(|(last, _)| last != &payload)
            {
                self.member_attempt = Some((payload.clone(), uuid::Uuid::new_v4().to_string()));
            }
            payload["operationId"] = json!(self.member_attempt.as_ref()?.1);
            let result = async {
                let mut client = connect(home).await?;
                request(&mut client, "group.chat.update", payload).await
            }
            .await;
            match result {
                Ok(_) => {
                    self.member_attempt = None;
                    self.reload(home, bots, false).await;
                }
                Err(e) => self.error = string(&e, "code").into(),
            }
            return None;
        }
        if matches!(loc, Location::Navigation | Location::Chats) {
            match key.code {
                KeyCode::Char(c) if key.modifiers.is_empty() && self.query.len() < 128 => {
                    self.query.push(c)
                }
                KeyCode::Backspace => {
                    self.query.pop();
                }
                _ => {}
            }
            if matches!(key.code, KeyCode::Char(_) | KeyCode::Backspace) {
                let query = self.query.to_lowercase();
                if let Some(i) = self
                    .rows
                    .iter()
                    .position(|r| r.target.is_some() && r.label.to_lowercase().contains(&query))
                {
                    self.selected = i;
                }
                return None;
            }
        }
        let group = if let Location::Group(id) = &loc {
            Some(id.clone())
        } else {
            None
        };
        if let Some(id) = group.as_ref() {
            let draft = self.drafts.entry(id.clone()).or_default();
            if let Some(index) = draft.complete
                && !self.members.is_empty()
            {
                let index = index.min(self.members.len() - 1);
                match key.code {
                    KeyCode::Down => draft.complete = Some((index + 1) % self.members.len()),
                    KeyCode::Up => draft.complete = Some(index.saturating_sub(1)),
                    KeyCode::Esc => draft.complete = None,
                    KeyCode::Enter | KeyCode::Tab => {
                        let (bot, name) = &self.members[index];
                        let cursor = draft.composer.cursor();
                        let start = draft.composer.draft()[..cursor]
                            .encode_utf16()
                            .count()
                            .saturating_sub(1);
                        Self::edit(draft, Action::Insert(format!("{name} ")));
                        draft.mentions.push(json!({"botId":bot,"start":start,"end":start+1+name.encode_utf16().count()}));
                        draft.complete = None;
                    }
                    _ => {
                        draft.complete = None;
                        if let Some(action) = action_for_event(Event::Key(key)) {
                            Self::edit(draft, action);
                        }
                    }
                }
                return None;
            }
            if key.code == KeyCode::Enter && !draft.composer.draft().is_empty() {
                let body = draft.composer.draft();
                let boundary = body == "/new";
                let payload = json!({"groupChatId":id,"text":body,"mentions":draft.mentions,"onBusy":"queue"});
                if draft
                    .attempt
                    .as_ref()
                    .is_none_or(|(prev, _)| prev != &payload)
                {
                    draft.attempt = Some((payload.clone(), uuid::Uuid::new_v4().to_string()));
                }
                let op = &draft.attempt.as_ref().expect("allocated input identity").1;
                let result = async {
                    let mut client = connect(home).await?;
                    if boundary {
                        request(
                            &mut client,
                            "group.chat.newConversation",
                            json!({"groupChatId":id,"operationId":op}),
                        )
                        .await
                    } else {
                        let mut p = payload;
                        p["inputId"] = op.as_str().into();
                        p["operationId"] = op.as_str().into();
                        request(&mut client, "group.chat.send", p).await
                    }
                }
                .await;
                match result {
                    Ok(_) => {
                        *draft = GroupDraft::default();
                        self.reload(home, bots, false).await;
                        self.selected = self.rows.len().saturating_sub(1);
                    }
                    Err(e) => self.error = string(&e, "code").to_owned(),
                }
                return None;
            }
            if draft.composer.draft().is_empty() && matches!(key.code, KeyCode::Home | KeyCode::End)
            {
                self.selected = if key.code == KeyCode::Home {
                    0
                } else {
                    self.rows.len().saturating_sub(1)
                };
                return None;
            }
            if !matches!(
                key.code,
                KeyCode::Esc
                    | KeyCode::Up
                    | KeyCode::Down
                    | KeyCode::Enter
                    | KeyCode::PageDown
                    | KeyCode::PageUp
            ) && let Some(action) = action_for_event(Event::Key(key))
            {
                Self::edit(draft, action);
                return None;
            }
        }
        match key.code {
            KeyCode::Esc => {
                self.stack.pop();
                self.selected = self.stack.last().map(|(_, s)| *s).unwrap_or_default();
                self.reload(home, bots, false).await;
            }
            KeyCode::Home => self.selected = 0,
            KeyCode::End => self.selected = self.rows.len().saturating_sub(1),
            KeyCode::Down | KeyCode::PageDown if !self.detail.is_empty() => {
                self.selected =
                    self.selected
                        .saturating_add(if key.code == KeyCode::Down { 1 } else { 8 });
            }
            KeyCode::Down | KeyCode::PageDown => {
                if self.selected + 1 >= self.rows.len() && self.cursor.is_some() {
                    self.reload(home, bots, true).await;
                }
                self.selected = (self.selected + if key.code == KeyCode::Down { 1 } else { 8 })
                    .min(self.rows.len().saturating_sub(1));
            }
            KeyCode::Up | KeyCode::PageUp => {
                self.selected =
                    self.selected
                        .saturating_sub(if key.code == KeyCode::Up { 1 } else { 8 })
            }
            KeyCode::Enter => {
                if let Some(target) = self.rows.get(self.selected).and_then(|r| r.target.clone()) {
                    if matches!(target, Location::Matter(..)) {
                        self.suspended = true;
                        return Some(target);
                    }
                    if matches!(target, Location::Bot(_)) {
                        self.close();
                        return Some(target);
                    }
                    self.open(target, home, bots).await;
                }
            }
            _ => (),
        }
        None
    }
    pub(super) fn review_focused(&self) -> bool {
        matches!(self.location(), Some(Location::Approval { .. }))
    }
    pub(super) fn resized(&mut self) {
        self.review_size = None;
    }
    pub(super) fn render(
        &mut self,
        frame: &mut Frame<'_>,
        palette: &peer_tui::TuiPalette,
        locale: TuiLocale,
    ) {
        let Some(loc) = self.location() else {
            return;
        };
        let area = frame.area();
        if let Location::Approval { workspace, id, .. } = loc {
            let card = &self.review_card;
            let text = format!(
                "{}\n{} · {}\n{}\n{}",
                self.error,
                workspace,
                id,
                card["approvalReview"].as_str().unwrap_or_default(),
                serde_json::to_string_pretty(&card["suggestedRuleScope"]).unwrap_or_default()
            );
            let blocked =
                (!items(card, "allowedDecisions").any(|v| v == "allow_always")).then(|| {
                    card["persistentRuleBlockedReason"]
                        .as_str()
                        .unwrap_or("ONCE_ONLY_SCOPE")
                });
            self.selected = peer_tui::frost::render_tool_review(
                frame,
                &text,
                blocked,
                false,
                self.selected,
                locale,
                palette,
            );
            self.review_size = card["policyRevision"]
                .is_string()
                .then_some((area.width, area.height));
            return;
        }
        let layout = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(2),
        ])
        .split(area);
        frame.render_widget(
            Paragraph::new(terminal_text(loc.title()))
                .style(Style::new().fg(palette.text).add_modifier(Modifier::BOLD)),
            layout[0],
        );
        let group = matches!(loc, Location::Group(_) | Location::Members(_));
        frame.render_widget(
            Paragraph::new(if group {
                terminal_text(&self.member_line)
            } else {
                String::new()
            }),
            layout[1],
        );
        if !self.detail.is_empty() {
            frame.render_widget(
                Paragraph::new(terminal_text(&self.detail))
                    .wrap(Wrap { trim: false })
                    .scroll((u16::try_from(self.selected).unwrap_or(u16::MAX), 0)),
                layout[2],
            );
        } else {
            let list = List::new(self.rows.iter().map(|r| {
                if r.label == "─" {
                    ListItem::new(
                        if std::env::var("TERM").as_deref() == Ok("dumb") {
                            "-"
                        } else {
                            "─"
                        }
                        .repeat(usize::from(layout[2].width.saturating_sub(2))),
                    )
                } else {
                    ListItem::new(terminal_text(&r.label))
                }
            }))
            .highlight_symbol("> ")
            .highlight_style(Style::new().add_modifier(Modifier::REVERSED));
            frame.render_stateful_widget(
                list,
                layout[2],
                &mut ListState::default().with_selected(Some(self.selected)),
            );
        }
        let footer = if let Location::Group(id) = loc
            && let Some(d) = self.drafts.get(id)
        {
            let completion = d
                .complete
                .and_then(|i| self.members.get(i))
                .map(|(_, n)| format!(" · @{n} (Tab)"))
                .unwrap_or_default();
            format!("{}{}\n> {}", self.error, completion, d.composer.draft())
        } else if loc == &Location::Pages {
            let filter = ["All", "Matters", "Documents & Canvas", "Pinned"][self.page_filter];
            format!(
                "{} {filter} · Tab filters · / Search · {}{}",
                self.error,
                self.search_draft.as_ref().unwrap_or(&self.page_search),
                if self.search_draft.is_some() {
                    " · Enter"
                } else {
                    ""
                }
            )
        } else {
            let hint = if matches!(loc, Location::Routines | Location::Skills) {
                "Tab Routines / Skills · Enter open · Esc"
            } else if loc == &Location::Rules {
                if self.include_revoked {
                    "All rules · Tab active only"
                } else {
                    "Active rules · Tab include revoked"
                }
            } else if matches!(loc, Location::Members(_)) {
                "Enter +/- · c coordinator"
            } else {
                "↑↓ Enter · Esc"
            };
            format!("{} {} {hint}", self.error, self.query)
        };
        frame.render_widget(Paragraph::new(terminal_text(&footer)), layout[3]);
    }
}

async fn source_conversation(
    client: &mut peer_core_rpc::DaemonClient,
    workspace: &str,
    matter: &str,
) -> Reply<(usize, Vec<Row>)> {
    let unavailable = || {
        crate::workspace_rpc::failure(
            "ORIGIN_MESSAGE_UNAVAILABLE",
            "Source message is no longer available.",
        )
    };
    let doc = request(
        client,
        "project.matter.get",
        json!({
            "workspaceId": workspace, "matterId": matter,
            "page": {"activityLimit": 1, "runLimit": 1}
        }),
    )
    .await?;
    let source = &doc["matter"]["source"];
    if source["validity"] != "available" {
        return Err(unavailable());
    }
    let (method, collection, identity, cursor, continuation, mut params) =
        if let Some(group) = source["originGroupChatId"].as_str() {
            (
                "group.chat.window",
                "events",
                "messageId",
                "beforeCursor",
                "nextBeforeCursor",
                json!({"groupChatId": group, "limit": 50}),
            )
        } else {
            (
                "project.bot.readConversation",
                "messages",
                "id",
                "before",
                "nextCursor",
                json!({"workspaceId": workspace, "limit": 50}),
            )
        };
    let wanted = source["originMessageId"]
        .as_str()
        .or(source["messageId"].as_str())
        .ok_or_else(unavailable)?;
    loop {
        let page = request(client, method, params.clone()).await?;
        if method == "project.bot.readConversation"
            && source["logicalConversationId"].is_string()
            && source["logicalConversationId"] != page["logicalConversationId"]
        {
            return Err(unavailable());
        }
        if let Some(index) =
            items(&page, collection).position(|message| message[identity] == wanted)
        {
            let rows = items(&page, collection)
                .map(|message| {
                    let who = message["authorBotId"]
                        .as_str()
                        .or(message["role"].as_str())
                        .unwrap_or("user");
                    let body = message["content"]
                        .as_str()
                        .or(message["payload"]["text"].as_str())
                        .unwrap_or_default();
                    Row::text(format!("{who} · {body}"))
                })
                .collect();
            return Ok((index, rows));
        }
        let next = page[continuation]
            .as_str()
            .filter(|next| params[cursor].as_str() != Some(*next))
            .ok_or_else(unavailable)?;
        params[cursor] = next.into();
    }
}

async fn fetch_approval(
    client: &mut peer_core_rpc::DaemonClient,
    workspace: &str,
    conversation: &str,
    id: &str,
) -> Reply<Value> {
    let page = request(
        client,
        "project.bot.listApprovals",
        json!({"workspaceId":workspace,"conversationId":conversation,"directTurn":true}),
    )
    .await?;
    items(&page, "directCards")
        .find(|c| c["refs"]["approvalId"] == id && c["allowedDecisions"].is_array())
        .cloned()
        .ok_or_else(|| {
            crate::workspace_rpc::failure("APPROVAL_NOT_LIVE", "Approval is no longer pending.")
        })
}
