//! Pure Matter projection and Frost terminal chrome for the native Bot shell.
mod project_review;
pub use project_review::{
    ProjectCreationAvatar, ProjectCreationReview, project_review_fits, render_project_review,
    render_tool_review,
};
mod render;
mod theme;

pub(crate) use render::*;
pub use theme::{frost_ansi, frost_palette, terminal_supports_truecolor};

pub use peer_protocol::projection::MatterWorkGroup as MatterGroup;

fn preview(kind: MatterGroup) -> usize {
    if kind == MatterGroup::Closed { 3 } else { 5 }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkTarget {
    Matter(String),
    Session(String),
    Card(String),
    Group(MatterGroup),
    More(MatterGroup),
}

#[derive(Clone, Debug)]
pub struct WorkRow {
    pub target: WorkTarget,
    pub number: Option<u64>,
    pub title: String,
    pub status: String,
    pub when: String,
}

#[derive(Clone, Debug)]
pub struct WorkGroup {
    pub kind: MatterGroup,
    pub rows: Vec<WorkRow>,
    pub count: usize,
}

pub struct WorkView {
    pub full_width: bool,
    pub groups: Vec<WorkGroup>,
    pub collapsed: Vec<MatterGroup>,
    pub expanded: Vec<MatterGroup>,
    pub selected: Option<WorkTarget>,
    pub focused: bool,
    pub visible: bool,
    pub outputs: Vec<String>,
    pub error: Option<String>,
}

impl Default for WorkView {
    fn default() -> Self {
        Self {
            full_width: false,
            groups: Vec::new(),
            collapsed: vec![MatterGroup::Closed],
            expanded: Vec::new(),
            selected: None,
            focused: false,
            visible: false,
            outputs: Vec::new(),
            error: None,
        }
    }
}

impl WorkView {
    pub fn visible_rows<'a>(&self, group: &'a WorkGroup) -> &'a [WorkRow] {
        let limit = if self.collapsed.contains(&group.kind) {
            0
        } else if self.expanded.contains(&group.kind) {
            group.rows.len()
        } else {
            preview(group.kind).min(group.rows.len())
        };
        &group.rows[..limit]
    }

    pub fn has_more(&self, group: &WorkGroup) -> bool {
        !self.collapsed.contains(&group.kind) && group.rows.len() > preview(group.kind)
    }

    pub fn targets(&self) -> impl Iterator<Item = WorkTarget> + '_ {
        self.groups
            .iter()
            .filter(|group| !group.rows.is_empty())
            .flat_map(|group| {
                std::iter::once(WorkTarget::Group(group.kind))
                    .chain(
                        self.visible_rows(group)
                            .iter()
                            .map(|row| row.target.clone()),
                    )
                    .chain(self.has_more(group).then_some(WorkTarget::More(group.kind)))
            })
    }

    pub fn count(&self, kind: MatterGroup) -> usize {
        self.groups
            .iter()
            .find(|group| group.kind == kind)
            .map_or(0, |group| group.count)
    }
}

#[derive(Clone, Debug, Default)]
pub struct MatterDetail {
    pub history_anchor: Option<String>,
    pub source: Option<String>,
    pub deliverables: Vec<String>,
    pub thread: Vec<crate::BotMessageView>,
    pub number: u64,
    pub title: String,
    pub status: String,
    pub goal: String,
    pub done_means: Vec<(String, String)>,
    pub git: String,
    pub outputs: Vec<String>,
    pub runs: Vec<MatterRun>,
    pub decision: Option<MatterDecision>,
    pub activities: Vec<MatterActivity>,
}

#[derive(Clone, Debug, Default)]
pub struct MatterRun {
    pub epoch: u64,
    pub session_id: String,
    pub role: String,
    pub status: String,
    pub model: String,
    pub effort: String,
    pub git: String,
    pub output: String,
    pub isolation_zh: Vec<String>,
    pub isolation_en: Vec<String>,
    pub plan: Option<String>,
}

#[derive(Clone, Debug)]
pub struct MatterDecision {
    pub context: String,
    pub question: String,
    pub options: Vec<(String, bool)>,
}

#[derive(Clone, Debug)]
pub struct MatterActivity {
    pub id: String,
    pub message_id: Option<String>,
    pub decision_record: Vec<String>,
    pub seq: u64,
    pub actor: String,
    pub kind: String,
    pub body: String,
}

#[derive(Clone, Debug)]
pub struct MatterDelivery {
    pub matter_id: String,
    pub number: u64,
    pub title: String,
    pub summary: String,
    pub outputs: Vec<String>,
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub enum DetailTarget {
    #[default]
    None,
    Run(usize),
    Option(usize),
}

#[derive(Clone, Copy)]
pub enum FrostPage<'a> {
    Chat,
    Matter(&'a MatterDetail),
    Run(&'a MatterDetail, &'a MatterRun),
}

impl FrostPage<'_> {
    pub fn is_chat(self) -> bool {
        matches!(self, Self::Chat)
    }
}

#[derive(Clone, Copy)]
pub enum FrostOverlay<'a> {
    Bus {
        lines: &'a [String],
        scroll: u16,
    },
    Bots {
        query: &'a str,
        indices: &'a [usize],
        selected: usize,
    },
    Commands {
        selected: usize,
        project_open_actions: &'a [(String, String)],
        commands: &'a [(&'static str, &'static str, &'static str)],
    },
    GlobalSettings {
        selected: usize,
        preferences: Option<(bool, bool)>,
        notice: Option<&'a str>,
    },
}

const FROST_COMMANDS: &[(&str, &str, &str)] = &[
    (
        "/global-settings",
        "全局助手设置",
        "Global assistant settings",
    ),
    (
        "/bind",
        "绑定当前目录为项目 Bot",
        "Bind current folder as a project bot",
    ),
    ("/model", "模型与推理强度", "Model and reasoning effort"),
    (
        "/theme",
        "主题 · Obsidian / Paper",
        "Theme · Obsidian / Paper",
    ),
    (
        "/takeover",
        "接管本机执行 · Ctrl+T",
        "Take over execution · Ctrl+T",
    ),
    ("/history", "阅读聊天历史", "Read chat history"),
    ("/classic", "普通对话", "Classic conversation"),
    ("/cards", "查看交互卡片", "Show interaction cards"),
    ("/bots", "机器人列表 · Ctrl+B / F2", "Bots · Ctrl+B / F2"),
    ("/panel", "工作现场 · F4 / F6", "Work panel · F4 / F6"),
    ("/export", "导出 Markdown", "Export Markdown"),
    ("/pages", "Pages · 页面目录", "Pages"),
    ("/routines", "自动任务", "Automated tasks"),
    (
        "/browser",
        "浏览器会话与审批",
        "Browser sessions and approvals",
    ),
    ("/vault", "权限规则与模板", "Permission rules and templates"),
    ("/expand", "展开 / 回到分栏", "Expand / return to split"),
    ("/members", "管理群成员", "Manage group members"),
    ("/rules", "查看规则", "View rules"),
    ("/new", "新开对话", "New conversation"),
    (
        "/leases",
        "宿主机租约与协调记录",
        "Host leases and coordination",
    ),
    ("/lease release ", "强制释放租约", "Force release a lease"),
    ("/bus mute ", "跨 Bot 静音", "Mute inter-bot communication"),
];

pub fn frost_commands(_global_chat: bool) -> &'static [(&'static str, &'static str, &'static str)] {
    FROST_COMMANDS
}

pub struct HostLeaseStatus<'a> {
    pub resource: &'a str,
    pub short_resource: &'a str,
    pub holder: &'a str,
    pub remaining_seconds: u64,
    pub draining: bool,
}

pub struct FrostView<'a> {
    pub host_lease: Option<HostLeaseStatus<'a>>,
    pub bus_muted: bool,
    pub compose_label: Option<(&'static str, &'static str)>,
    pub page: FrostPage<'a>,
    pub host_notice: Option<&'a str>,
    pub work: &'a WorkView,
    pub deliveries: &'a [(String, MatterDelivery)],
    pub branch: &'a str,
    pub live_run: Option<&'a str>,
    pub can_stop_run: bool,
    pub sidebar: bool,
    pub sidebar_selected: Option<usize>,
    pub overlay: Option<FrostOverlay<'a>>,
    pub input_focused: bool,
    pub detail_target: DetailTarget,
    pub scroll: u16,
}

pub fn human_output(value: &str) -> bool {
    !value.trim().is_empty() && !value.to_ascii_lowercase().contains("tool-result://")
}
