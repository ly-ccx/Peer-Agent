//! Static typed bilingual copy table (`zh-CN` default, `en`) aligned with
//! `packages/i18n/src/` product terminology.

#![forbid(unsafe_code)]

/// UI display locale resolved from `settings.locale`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Locale {
    #[default]
    ZhCn,
    En,
}

impl Locale {
    pub fn from_code(code: &str) -> Self {
        let lower = code.trim().to_ascii_lowercase();
        if lower.starts_with("en") {
            Self::En
        } else {
            Self::ZhCn
        }
    }

    pub const fn is_zh(self) -> bool {
        matches!(self, Self::ZhCn)
    }

    pub const fn code(self) -> &'static str {
        match self {
            Self::ZhCn => "zh-CN",
            Self::En => "en",
        }
    }
}

/// Strongly typed product copy strings (zero Wave 0 debug labels).
#[derive(Debug, Clone, Copy)]
pub struct UiStrings {
    pub locale: Locale,

    // ── Sidebar top utility bar & search ──
    pub collapse_sidebar: &'static str,
    pub expand_sidebar: &'static str,
    pub search_bots: &'static str,
    pub search_placeholder: &'static str,
    pub nav_back: &'static str,
    pub nav_forward: &'static str,
    pub new_bot: &'static str,

    // ── Roster sections & empty states ──
    pub pinned_label: &'static str,
    pub global_bot_identity: &'static str,
    pub global_bot_scope: &'static str,
    pub no_preview: &'static str,
    pub no_messages_yet: &'static str,
    pub group_chats: &'static str,
    pub create_group_chat: &'static str,
    pub empty_roster_title: &'static str,
    pub empty_roster_body: &'static str,
    pub working_prefix: &'static str,
    pub peek_right_click_hint: &'static str,
    pub multi_bot_group: &'static str,

    // ── Presence states ──
    pub state_connecting: &'static str,
    pub state_idle: &'static str,
    pub state_working: &'static str,
    pub state_blocked: &'static str,
    pub state_needs_you: &'static str,
    pub state_done_recent: &'static str,

    // ── Sidebar bottom tools ──
    pub settings: &'static str,
    pub usage: &'static str,
    pub remote: &'static str,

    // ── Context menu items ──
    pub menu_new_chat: &'static str,
    pub menu_new_group_topic: &'static str,
    pub menu_pin: &'static str,
    pub menu_unpin: &'static str,
    pub menu_move_earlier: &'static str,
    pub menu_move_later: &'static str,
    pub menu_mark_read: &'static str,
    pub menu_bot_settings: &'static str,
    pub menu_bot_brain: &'static str,
    pub menu_show_in_finder: &'static str,
    pub menu_show_in_explorer: &'static str,
    pub menu_open_folder: &'static str,
    pub menu_copy_path: &'static str,
    pub menu_delete_bot: &'static str,
    pub menu_edit_group: &'static str,
    pub menu_archive_group: &'static str,

    // ── Center header & surface ──
    pub bot_capabilities: &'static str,
    pub work_panel_title: &'static str,
    pub work_panel_open: &'static str,
    pub work_panel_close: &'static str,
    pub workspace_split: &'static str,
    pub bot_profile_settings: &'static str,
    pub active_engine_label: &'static str,
    pub project_folder_label: &'static str,
    pub active_matters_label: &'static str,
    pub ready_to_converse: &'static str,
    pub global_welcome_body: &'static str,
    pub project_welcome_body: &'static str,
    pub group_welcome_body: &'static str,
    pub select_bot_title: &'static str,
    pub select_bot_body: &'static str,
    pub open_work_panel_action: &'static str,
    pub refresh_action: &'static str,

    // ── Work panel (`工作现场`) ──
    pub history_button: &'static str,
    pub matters_heading: &'static str,
    pub no_active_matters: &'static str,
    pub matter_hint: &'static str,
    pub workbench_heading: &'static str,
    pub documents_entry: &'static str,
    pub automations_entry: &'static str,
    pub archive_heading: &'static str,
    pub archive_collapsed: &'static str,
    pub archive_expanded: &'static str,
    pub no_history: &'static str,

    // ── Connection banner (only visible when degraded) ──
    pub core_reconnecting: &'static str,
    pub core_disconnected: &'static str,
    pub retry_connect: &'static str,
}

impl UiStrings {
    pub const fn for_locale(locale: Locale) -> Self {
        match locale {
            Locale::ZhCn => Self {
                locale,
                collapse_sidebar: "收起侧边栏",
                expand_sidebar: "展开侧边栏",
                search_bots: "搜索项目与消息",
                search_placeholder: "搜索机器人或项目…",
                nav_back: "后退",
                nav_forward: "前进",
                new_bot: "新建机器人",

                pinned_label: "置顶",
                global_bot_identity: "全局总管 · 跨项目协调",
                global_bot_scope: "全局总管 · 跨项目协调",
                no_preview: "随时开始新的对话或交代任务",
                no_messages_yet: "还没有消息",
                group_chats: "群聊",
                create_group_chat: "新建群聊",
                empty_roster_title: "尚无机器人",
                empty_roster_body: "点击上方加号绑定本地项目，或等待 Peer 总管初始化。",
                working_prefix: "正在执行：",
                peek_right_click_hint: "右键更多",
                multi_bot_group: "多 Bot 群聊",

                state_connecting: "正在连接",
                state_idle: "空闲",
                state_working: "正在工作",
                state_blocked: "已受阻",
                state_needs_you: "等你确认",
                state_done_recent: "刚完成",

                settings: "设置",
                usage: "用量",
                remote: "远程",

                menu_new_chat: "新开对话",
                menu_new_group_topic: "新开群聊话题",
                menu_pin: "置顶到顶部",
                menu_unpin: "取消置顶",
                menu_move_earlier: "向前移动",
                menu_move_later: "向后移动",
                menu_mark_read: "标为已读",
                menu_bot_settings: "机器人设置…",
                menu_bot_brain: "模型、技能与记忆…",
                menu_show_in_finder: "在访达中打开目录",
                menu_show_in_explorer: "在资源管理器中打开目录",
                menu_open_folder: "打开项目目录",
                menu_copy_path: "复制项目路径",
                menu_delete_bot: "删除机器人…",
                menu_edit_group: "编辑群聊与成员…",
                menu_archive_group: "归档群聊…",

                bot_capabilities: "能力与工具",
                work_panel_title: "工作现场",
                work_panel_open: "展开工作现场",
                work_panel_close: "收起工作现场",
                workspace_split: "资源与文件",
                bot_profile_settings: "机器人设置",
                active_engine_label: "当前执行引擎",
                project_folder_label: "工作目录",
                active_matters_label: "活跃任务书",
                ready_to_converse: "已就绪",
                global_welcome_body: "跨项目统筹与总控对话入口。可直接委派任务书，或在右侧工作现场跟踪各项目实时进展。",
                project_welcome_body: "已连接本地项目工作区。所有任务书、执行证据与工作树隔离均由本地 Peer Core 统一治理。",
                group_welcome_body: "多机器人协作群聊。成员按职责分工接力推进并在工作现场沉淀结论。",
                select_bot_title: "选择一位机器人开始协作",
                select_bot_body: "从左侧选择全局 Peer 总管或任意项目机器人，查看工作现场与活跃任务书。",
                open_work_panel_action: "展开工作现场",
                refresh_action: "刷新状态",

                history_button: "历史",
                matters_heading: "任务书",
                no_active_matters: "当前没有活跃任务书",
                matter_hint: "需要分步推进、协作或核验的工作会在这里留下任务书。",
                workbench_heading: "项目工作台",
                documents_entry: "产出与文档",
                automations_entry: "自动化与守望",
                archive_heading: "历史与归档",
                archive_collapsed: "已折叠",
                archive_expanded: "展开中",
                no_history: "暂无匹配的历史记录。",

                core_reconnecting: "正在重新连接本地 Peer Core 服务…",
                core_disconnected: "本地 Peer Core 服务暂不可用",
                retry_connect: "重新连接",
            },
            Locale::En => Self {
                locale,
                collapse_sidebar: "Collapse sidebar",
                expand_sidebar: "Expand sidebar",
                search_bots: "Search projects and messages",
                search_placeholder: "Search bots or projects…",
                nav_back: "Back",
                nav_forward: "Forward",
                new_bot: "New bot",

                pinned_label: "Pinned",
                global_bot_identity: "Global lead · across projects",
                global_bot_scope: "Global lead · across projects",
                no_preview: "Start a conversation or assign a task",
                no_messages_yet: "No messages yet",
                group_chats: "Group chats",
                create_group_chat: "Create group chat",
                empty_roster_title: "No bots yet",
                empty_roster_body: "Click the plus button above to bind a local project, or wait for Peer to initialize.",
                working_prefix: "Working: ",
                peek_right_click_hint: "Right-click for more",
                multi_bot_group: "Multi-bot group",

                state_connecting: "Connecting",
                state_idle: "Idle",
                state_working: "Working",
                state_blocked: "Blocked",
                state_needs_you: "Needs you",
                state_done_recent: "Just finished",

                settings: "Settings",
                usage: "Usage",
                remote: "Remote",

                menu_new_chat: "New chat",
                menu_new_group_topic: "New group topic",
                menu_pin: "Pin to top",
                menu_unpin: "Unpin",
                menu_move_earlier: "Move earlier",
                menu_move_later: "Move later",
                menu_mark_read: "Mark as read",
                menu_bot_settings: "Bot settings…",
                menu_bot_brain: "Model, skills, and memory…",
                menu_show_in_finder: "Show in Finder",
                menu_show_in_explorer: "Show in File Explorer",
                menu_open_folder: "Open project folder",
                menu_copy_path: "Copy project path",
                menu_delete_bot: "Delete bot…",
                menu_edit_group: "Edit group and members…",
                menu_archive_group: "Archive group…",

                bot_capabilities: "Capabilities",
                work_panel_title: "Work panel",
                work_panel_open: "Open work panel",
                work_panel_close: "Close work panel",
                workspace_split: "Resources & files",
                bot_profile_settings: "Bot settings",
                active_engine_label: "Execution engine",
                project_folder_label: "Workspace",
                active_matters_label: "Active matters",
                ready_to_converse: "Ready",
                global_welcome_body: "Global coordinator across all local projects. Delegate matters directly or track live work in the right panel.",
                project_welcome_body: "Connected to local workspace. Matters, evidence, and worktree isolation are governed locally by Peer Core.",
                group_welcome_body: "Multi-bot collaboration thread. Members hand off tasks and record shared outcomes in the work panel.",
                select_bot_title: "Choose a bot to get started",
                select_bot_body: "Pick Peer or any project bot from the sidebar to inspect live matters and work.",
                open_work_panel_action: "Open work panel",
                refresh_action: "Refresh",

                history_button: "History",
                matters_heading: "Matters",
                no_active_matters: "No active matters",
                matter_hint: "Multi-step, collaborative, or verified tasks appear here as matters.",
                workbench_heading: "Project workbench",
                documents_entry: "Outputs & documents",
                automations_entry: "Automations & watches",
                archive_heading: "History & archive",
                archive_collapsed: "Collapsed",
                archive_expanded: "Expanded",
                no_history: "No matching history records.",

                core_reconnecting: "Reconnecting to local Peer Core…",
                core_disconnected: "Local Peer Core is currently unavailable",
                retry_connect: "Reconnect",
            },
        }
    }

    pub fn active_matters_count(&self, count: usize) -> String {
        if self.locale.is_zh() {
            format!("{count} 项活跃")
        } else {
            format!("{count} active")
        }
    }

    pub fn working_count(&self, count: usize) -> String {
        if self.locale.is_zh() {
            format!("{count} 个工作中")
        } else {
            format!("{count} working")
        }
    }

    pub fn member_count(&self, count: usize) -> String {
        if self.locale.is_zh() {
            format!("{count} 位机器人成员")
        } else if count == 1 {
            "1 bot member".to_owned()
        } else {
            format!("{count} bot members")
        }
    }

    pub fn more_subtasks(&self, count: usize) -> String {
        if self.locale.is_zh() {
            format!("再显示 {count} 个任务")
        } else {
            format!("Show {count} more")
        }
    }

    pub fn needs_you_summary(&self, count: usize) -> String {
        if self.locale.is_zh() {
            format!("{count} 项等你确认")
        } else {
            format!("{count} awaiting you")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locale_defaults_to_zh_cn_and_switches_cleanly_to_english() {
        assert_eq!(Locale::from_code(""), Locale::ZhCn);
        assert_eq!(Locale::from_code("zh-CN"), Locale::ZhCn);
        assert_eq!(Locale::from_code("en-US"), Locale::En);

        let zh = UiStrings::for_locale(Locale::ZhCn);
        let en = UiStrings::for_locale(Locale::En);
        assert_eq!(zh.work_panel_title, "工作现场");
        assert_eq!(zh.matters_heading, "任务书");
        assert_eq!(zh.workbench_heading, "项目工作台");
        assert_eq!(zh.archive_heading, "历史与归档");
        assert_eq!(en.work_panel_title, "Work panel");
        assert_eq!(zh.active_matters_count(3), "3 项活跃");
        assert_eq!(en.active_matters_count(3), "3 active");
    }
}
