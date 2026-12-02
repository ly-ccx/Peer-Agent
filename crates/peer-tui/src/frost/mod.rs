//! Pure Matter projection and Frost terminal chrome for the native Bot shell.
mod render;
mod theme;

pub(crate) use render::*;
pub use theme::{frost_ansi, frost_palette, terminal_supports_truecolor};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MatterGroup {
    NeedsYou,
    Active,
    Delivered,
    Cancelled,
    Legacy,
}

impl MatterGroup {
    pub const ALL: [Self; 5] = [
        Self::NeedsYou,
        Self::Active,
        Self::Delivered,
        Self::Cancelled,
        Self::Legacy,
    ];
    pub const fn collapsible(self) -> bool {
        matches!(self, Self::Delivered | Self::Cancelled | Self::Legacy)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkTarget {
    Matter(String),
    Legacy(String),
    Group(MatterGroup),
}

#[derive(Clone, Debug)]
pub struct WorkRow {
    pub target: WorkTarget,
    pub number: Option<u64>,
    pub title: String,
    pub status: String,
    pub reason: String,
    pub when: String,
}

#[derive(Clone, Debug)]
pub struct WorkGroup {
    pub kind: MatterGroup,
    pub rows: Vec<WorkRow>,
    pub count: usize,
}

#[derive(Default)]
pub struct WorkView {
    pub groups: Vec<WorkGroup>,
    pub expanded: Vec<MatterGroup>,
    pub selected: Option<WorkTarget>,
    pub focused: bool,
    pub visible: bool,
    pub outputs: Vec<String>,
    pub error: Option<String>,
}

impl WorkView {
    pub fn targets(&self) -> impl Iterator<Item = WorkTarget> + '_ {
        self.groups.iter().flat_map(|group| {
            let rows_visible = !group.kind.collapsible() || self.expanded.contains(&group.kind);
            group
                .kind
                .collapsible()
                .then_some(WorkTarget::Group(group.kind))
                .into_iter()
                .chain(
                    group
                        .rows
                        .iter()
                        .filter(move |_| rows_visible)
                        .map(|row| row.target.clone()),
                )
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
    Bots {
        query: &'a str,
        indices: &'a [usize],
        selected: usize,
    },
    Commands {
        selected: usize,
    },
}

pub const FROST_COMMANDS: [(&str, &str, &str); 9] = [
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
];

pub struct FrostView<'a> {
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
