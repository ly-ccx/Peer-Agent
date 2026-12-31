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
    pub agent_unavailable: &'static str,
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
    pub matters_heading: &'static str,
    pub no_open_matters: &'static str,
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

    // ── Wave 2: Conversation, Quiet Rail, Cards & Decision Gates ──
    pub load_older_messages: &'static str,
    pub back_to_bottom: &'static str,
    pub receipt_replied: &'static str,
    pub receipt_sending: &'static str,
    pub receipt_queued: &'static str,
    pub receipt_needs_recovery: &'static str,
    pub action_copy: &'static str,
    pub action_copied: &'static str,
    pub action_quote: &'static str,
    pub action_details: &'static str,
    pub action_retry: &'static str,
    pub view_process_trace: &'static str,
    pub hide_process_trace: &'static str,
    pub decision_needs_you: &'static str,
    pub decision_answered: &'static str,
    pub view_matter_link: &'static str,
    pub recommended_badge: &'static str,
    pub free_text_placeholder: &'static str,
    pub draft_rerun: &'static str,
    pub draft_rerun_prompt: &'static str,
    pub submit_decision: &'static str,
    pub approval_heading: &'static str,
    pub obligation_heading: &'static str,
    pub approve_once: &'static str,
    pub approve_always: &'static str,
    pub confirm_obligation: &'static str,
    pub dismiss_obligation: &'static str,
    pub deny_action: &'static str,
    pub approved_label: &'static str,
    pub denied_label: &'static str,
    pub handoff_heading: &'static str,
    pub handoff_accept: &'static str,
    pub failure_view_reason: &'static str,
    pub failure_hide_reason: &'static str,
    pub needs_you_bar_prefix: &'static str,
    pub needs_you_bar_open: &'static str,
    pub you_sender: &'static str,

    // ── Wave 2: Offline Canvas & Mermaid Sandbox ──
    pub canvas_preview_tab: &'static str,
    pub canvas_source_tab: &'static str,
    pub canvas_expand_in_panel: &'static str,
    pub canvas_streaming_notice: &'static str,
    pub canvas_oversize_notice: &'static str,
    pub canvas_airspace_paused: &'static str,
    pub mermaid_diagram_title: &'static str,
    pub mermaid_syntax_fallback: &'static str,
    pub code_copy_label: &'static str,

    // ── Wave 2: Full-Featured Composer, Runtime Capsule & Worktree Baseline ──
    pub composer_placeholder_suffix: &'static str,
    pub composer_add_attachment: &'static str,
    pub composer_send: &'static str,
    pub composer_stop: &'static str,
    pub composer_prediction_hint: &'static str,
    pub composer_remove_quote: &'static str,
    pub composer_attachment_too_large: &'static str,
    pub composer_attachment_empty: &'static str,
    pub composer_attachment_stage_failed: &'static str,
    pub access_ask: &'static str,
    pub access_full: &'static str,
    pub access_session: &'static str,
    pub access_readonly: &'static str,
    pub access_title: &'static str,
    pub worktree_baseline_title: &'static str,
    pub worktree_baseline_note: &'static str,
    pub worktree_managed_heading: &'static str,
    pub worktree_choose_base: &'static str,
    pub worktree_refresh_failed: &'static str,
    pub runtime_engines_heading: &'static str,
    pub runtime_models_heading: &'static str,
    pub runtime_effort_heading: &'static str,
    pub runtime_no_models: &'static str,
    pub runtime_default_model: &'static str,

    // ── Wave 2: Multi-Bot Group Chat & Editor ──
    pub group_composer_placeholder: &'static str,
    pub group_mention_heading: &'static str,
    pub group_coordinator_badge: &'static str,
    pub group_member_badge: &'static str,
    pub group_editor_create_title: &'static str,
    pub group_editor_edit_title: &'static str,
    pub group_editor_name_label: &'static str,
    pub group_editor_name_placeholder: &'static str,
    pub group_editor_desc_label: &'static str,
    pub group_editor_desc_placeholder: &'static str,
    pub group_editor_members_hint: &'static str,
    pub group_editor_set_coordinator: &'static str,
    pub group_editor_save: &'static str,
    pub group_editor_cancel: &'static str,
    pub group_editor_delete: &'static str,
    pub group_editor_confirm_delete: &'static str,
    pub group_streaming_indicator: &'static str,

    // ── Wave 3: Matter Detail, Focus Slot, Dossier & TaskWorkspace ──
    pub matter_open_in_window: &'static str,
    pub matter_more_actions: &'static str,
    pub matter_export_md: &'static str,
    pub matter_handoff_runtime: &'static str,
    pub matter_reopen: &'static str,
    pub matter_force_close: &'static str,
    pub matter_force_close_title: &'static str,
    pub matter_force_close_desc: &'static str,
    pub matter_force_close_confirm: &'static str,
    pub matter_force_close_blockers_kept: &'static str,
    pub matter_accept_delivery: &'static str,
    pub matter_merge_worktree: &'static str,
    pub matter_resolve_conflicts: &'static str,
    pub matter_view_diff: &'static str,
    pub matter_request_revision: &'static str,
    pub matter_stop_runs: &'static str,
    pub matter_retry_finalization: &'static str,
    pub matter_settled_label: &'static str,
    pub matter_evidence_heading: &'static str,
    pub matter_spec_heading: &'static str,
    pub matter_report_heading: &'static str,
    pub matter_no_runs: &'static str,
    pub matter_no_waits: &'static str,
    pub matter_readonly_run_tag: &'static str,
    pub matter_write_run_tag: &'static str,
    pub task_workspace_worktree: &'static str,
    pub task_workspace_baseline: &'static str,
    pub task_workspace_steps: &'static str,
    pub task_workspace_open_diff: &'static str,

    // ── Wave 3: Workbench Tabs, DiffView, Editing, External Gate & Feedback ──
    pub wb_tab_plan: &'static str,
    pub wb_tab_files: &'static str,
    pub wb_tab_documents: &'static str,
    pub wb_tab_changes: &'static str,
    pub wb_tab_pages: &'static str,
    pub wb_tab_terminal: &'static str,
    pub wb_tab_preview: &'static str,
    pub wb_doc_preview: &'static str,
    pub wb_doc_source: &'static str,
    pub wb_doc_diff: &'static str,
    pub wb_diff_unified: &'static str,
    pub wb_diff_split: &'static str,
    pub wb_files_filter_placeholder: &'static str,
    pub wb_files_dir_feedback: &'static str,
    pub wb_changes_baseline_label: &'static str,
    pub wb_changes_pre_merge_check: &'static str,
    pub wb_pages_revisions: &'static str,
    pub wb_pages_compare_rev: &'static str,
    pub wb_pages_canvas_host: &'static str,
    pub wb_term_lazy_title: &'static str,
    pub wb_term_lazy_desc: &'static str,
    pub wb_term_mount_now: &'static str,
    pub wb_term_close_session: &'static str,
    pub wb_preview_controlled_title: &'static str,
    pub wb_preview_airspace_paused: &'static str,
    pub wb_preview_linux_fallback: &'static str,
    pub wb_openui_heading: &'static str,
    pub wb_openui_cleanup_receipt: &'static str,
    pub wb_ext_gate_title: &'static str,
    pub wb_ext_gate_desc: &'static str,
    pub wb_ext_gate_approve: &'static str,
    pub wb_ext_gate_cancel: &'static str,
    pub wb_edit_draft_btn: &'static str,
    pub wb_edit_save_draft: &'static str,
    pub wb_edit_submit_btn: &'static str,
    pub wb_edit_discard_btn: &'static str,
    pub wb_edit_conflict_title: &'static str,
    pub wb_edit_conflict_desc: &'static str,
    pub wb_feedback_pill_title: &'static str,
    pub wb_feedback_comment_placeholder: &'static str,
    pub wb_feedback_inject_btn: &'static str,
    pub wb_open_in_editor: &'static str,
    pub wb_open_parent_in_editor: &'static str,
    pub wb_reveal_in_manager: &'static str,
    pub wb_copy_full_path: &'static str,
    pub resource_window_title: &'static str,
    pub resource_window_new_tab: &'static str,
    pub resource_window_back: &'static str,
    pub resource_window_forward: &'static str,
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
                agent_unavailable: "助手暂不可用",
                no_messages_yet: "还没有消息",
                group_chats: "群聊",
                create_group_chat: "新建群聊",
                empty_roster_title: "尚无机器人",
                empty_roster_body: "点击上方加号绑定本地项目，或等待 Peer 总管初始化。",
                working_prefix: "正在执行：",
                peek_right_click_hint: "右键更多",
                multi_bot_group: "多人群聊",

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
                active_matters_label: "未结任务书",
                ready_to_converse: "已就绪",
                global_welcome_body: "跨项目统筹与总控对话入口。可直接委派任务书，或在右侧工作现场跟踪各项目实时进展。",
                project_welcome_body: "已连接本地项目工作区。所有任务书、执行证据与工作树隔离均由本地 Peer Core 统一治理。",
                group_welcome_body: "多机器人协作群聊。成员按职责分工接力推进并在工作现场沉淀结论。",
                select_bot_title: "选择一位机器人开始协作",
                select_bot_body: "从左侧选择全局 Peer 总管或任意项目机器人，查看工作现场与未结任务书。",
                open_work_panel_action: "展开工作现场",
                refresh_action: "刷新状态",

                matters_heading: "任务书",
                no_open_matters: "当前没有未结任务书",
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

                load_older_messages: "加载更早消息",
                back_to_bottom: "回到底部",
                receipt_replied: "已回复",
                receipt_sending: "发送中",
                receipt_queued: "排队中",
                receipt_needs_recovery: "回复失败",
                action_copy: "复制",
                action_copied: "已复制",
                action_quote: "引用回复",
                action_details: "详情",
                action_retry: "重试",
                view_process_trace: "查看过程记录",
                hide_process_trace: "收起过程记录",
                decision_needs_you: "需要你拍板",
                decision_answered: "已拍板",
                view_matter_link: "查看任务书",
                recommended_badge: "推荐",
                free_text_placeholder: "自由输入回复…",
                draft_rerun: "起草重跑",
                draft_rerun_prompt: "请先核对已完成的部分，确认安全后重新执行本任务。",
                submit_decision: "提交决定",
                approval_heading: "工具授权请求",
                obligation_heading: "上次操作中途中断，待你确认",
                approve_once: "仅本次允许",
                approve_always: "长期允许（写入授权规则）",
                confirm_obligation: "确认并继续",
                dismiss_obligation: "暂不处理",
                deny_action: "拒绝",
                approved_label: "已批准",
                denied_label: "已拒绝",
                handoff_heading: "任务交接",
                handoff_accept: "确认接手",
                failure_view_reason: "查看详情",
                failure_hide_reason: "收起详情",
                needs_you_bar_prefix: "需要你",
                needs_you_bar_open: "去拍板",
                you_sender: "你",

                canvas_preview_tab: "预览",
                canvas_source_tab: "源码",
                canvas_expand_in_panel: "在工作现场展开",
                canvas_streaming_notice: "正在生成中 · 围栏闭合后自动提供预览",
                canvas_oversize_notice: "文档超过 512 KB 隔离预算，已安全回退为源码视图",
                canvas_airspace_paused: "浮层展开中 · 隔离预览已临时挂起",
                mermaid_diagram_title: "流程图",
                mermaid_syntax_fallback: "图表语法暂未识别，已安全展示原始源码",
                code_copy_label: "复制代码",

                composer_placeholder_suffix: "发消息，Enter 发送，Shift+Enter 换行…",
                composer_add_attachment: "添加文件、图片或文件夹",
                composer_send: "发送消息",
                composer_stop: "停止生成",
                composer_prediction_hint: "Tab 采纳 · Esc 清除",
                composer_remove_quote: "移除引用",
                composer_attachment_too_large: "单张图片上限 32 MB，其他文件上限 512 MB",
                composer_attachment_empty: "不能附加空文件",
                composer_attachment_stage_failed: "文件暂存失败，请确认文件可读且非符号链接",
                access_ask: "每次询问",
                access_full: "完全访问",
                access_session: "会话内允许",
                access_readonly: "只读",
                access_title: "本地权限范围",
                worktree_baseline_title: "工作树与基线",
                worktree_baseline_note: "仅记录新任务起点，不改动主目录当前分支",
                worktree_managed_heading: "托管工作树",
                worktree_choose_base: "选择起点基线",
                worktree_refresh_failed: "分支读取失败，请重新打开菜单重试",
                runtime_engines_heading: "执行引擎",
                runtime_models_heading: "可用模型",
                runtime_effort_heading: "思考力度",
                runtime_no_models: "暂无可用模型",
                runtime_default_model: "默认模型",

                group_composer_placeholder: "输入 @ 提及群内机器人，Enter 发送，Shift+Enter 换行…",
                group_mention_heading: "提及群内机器人",
                group_coordinator_badge: "协调者",
                group_member_badge: "成员",
                group_editor_create_title: "新建多人群聊",
                group_editor_edit_title: "编辑群聊",
                group_editor_name_label: "群聊名称",
                group_editor_name_placeholder: "输入群聊名称…",
                group_editor_desc_label: "协作主题",
                group_editor_desc_placeholder: "简述群聊分工与目标（选填）…",
                group_editor_members_hint: "请选择 2–6 位机器人成员",
                group_editor_set_coordinator: "设为协调者",
                group_editor_save: "保存群聊",
                group_editor_cancel: "取消",
                group_editor_delete: "删除群聊",
                group_editor_confirm_delete: "确认删除",
                group_streaming_indicator: "正在协作回复中…",

                matter_open_in_window: "在独立窗口打开",
                matter_more_actions: "更多操作",
                matter_export_md: "复制 Markdown",
                matter_handoff_runtime: "切换执行引擎交接",
                matter_reopen: "重新打开任务书",
                matter_force_close: "强制结案…",
                matter_force_close_title: "确认强制结案任务书",
                matter_force_close_desc: "当前仍存在未解除的阻塞项。强制结案将把当时的阻塞项完整写入协作审计记录并终止待办，不会抹去历史证据。",
                matter_force_close_confirm: "确认保留阻塞项并强制结案",
                matter_force_close_blockers_kept: "已保留结案时的阻塞项记录",
                matter_accept_delivery: "验收通过",
                matter_merge_worktree: "合回工作树",
                matter_resolve_conflicts: "处理合回冲突",
                matter_view_diff: "查看变更对比",
                matter_request_revision: "提出修改意见",
                matter_stop_runs: "停止执行",
                matter_retry_finalization: "重试收尾核验",
                matter_settled_label: "已结案",
                matter_evidence_heading: "证据与文件引用",
                matter_spec_heading: "任务书规范 (spec.md)",
                matter_report_heading: "交付报告 (report.md)",
                matter_no_runs: "暂无子执行运行记录。",
                matter_no_waits: "暂无外部等待或关联链接。",
                matter_readonly_run_tag: "只读调研",
                matter_write_run_tag: "隔离写入",
                task_workspace_worktree: "隔离工作树",
                task_workspace_baseline: "锁定基线提交",
                task_workspace_steps: "执行轨迹",
                task_workspace_open_diff: "在工作台查看变更对比",

                wb_tab_plan: "计划",
                wb_tab_files: "文件",
                wb_tab_documents: "文档",
                wb_tab_changes: "变更",
                wb_tab_pages: "页面",
                wb_tab_terminal: "终端",
                wb_tab_preview: "预览",
                wb_doc_preview: "预览",
                wb_doc_source: "源码",
                wb_doc_diff: "对比",
                wb_diff_unified: "统一视图",
                wb_diff_split: "分栏对比",
                wb_files_filter_placeholder: "按路径或文件名过滤…",
                wb_files_dir_feedback: "目录引用反馈",
                wb_changes_baseline_label: "基线提交",
                wb_changes_pre_merge_check: "合回前核查",
                wb_pages_revisions: "历史修订",
                wb_pages_compare_rev: "对比修订差异",
                wb_pages_canvas_host: "画布全宽预览",
                wb_term_lazy_title: "按需轻量终端",
                wb_term_lazy_desc: "未打开时零常驻进程与零定时器，关闭标签立刻卸载释放。",
                wb_term_mount_now: "挂载终端视图",
                wb_term_close_session: "关闭并卸载终端",
                wb_preview_controlled_title: "受控单面板预览",
                wb_preview_airspace_paused: "浮层展开中 · 预览表面已自动挂起避免遮挡",
                wb_preview_linux_fallback: "暂时无法显示完整预览。",
                wb_openui_heading: "OpenUI 交互结果",
                wb_openui_cleanup_receipt: "清理回执",
                wb_ext_gate_title: "工作区外路径 · 一次性只读预览确认",
                wb_ext_gate_desc: "该路径位于当前授权项目工作区之外。点击确认后仅在本次会话内以只读方式读取，绝不写入磁盘或扩大工作区权限。",
                wb_ext_gate_approve: "仅本次只读预览",
                wb_ext_gate_cancel: "取消",
                wb_edit_draft_btn: "编辑草稿",
                wb_edit_save_draft: "保存草稿",
                wb_edit_submit_btn: "校验基线并提交",
                wb_edit_discard_btn: "放弃草稿",
                wb_edit_conflict_title: "检测到基线版本冲突 · 已拒绝覆盖",
                wb_edit_conflict_desc: "磁盘上的原文件已在草稿打开后发生变化，请先核对差异，再决定重新加载或手工合并。",
                wb_feedback_pill_title: "引用反馈",
                wb_feedback_comment_placeholder: "补充审阅意见或修改要求（选填）…",
                wb_feedback_inject_btn: "注入对话引用",
                wb_open_in_editor: "在编辑器打开",
                wb_open_parent_in_editor: "用编辑器打开所在文件夹",
                wb_reveal_in_manager: "在访达中显示",
                wb_copy_full_path: "复制完整路径",
                resource_window_title: "Peer 资源工作台",
                resource_window_new_tab: "新建标签页",
                resource_window_back: "后退",
                resource_window_forward: "前进",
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
                agent_unavailable: "Agent unavailable",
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
                active_matters_label: "Open matters",
                ready_to_converse: "Ready",
                global_welcome_body: "Global coordinator across all local projects. Delegate matters directly or track live work in the right panel.",
                project_welcome_body: "Connected to local workspace. Matters, evidence, and worktree isolation are governed locally by Peer Core.",
                group_welcome_body: "Multi-bot collaboration thread. Members hand off tasks and record shared outcomes in the work panel.",
                select_bot_title: "Choose a bot to get started",
                select_bot_body: "Pick Peer or any project bot from the sidebar to inspect open matters and work.",
                open_work_panel_action: "Open work panel",
                refresh_action: "Refresh",

                matters_heading: "Matters",
                no_open_matters: "No open matters",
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

                load_older_messages: "Load earlier messages",
                back_to_bottom: "Back to bottom",
                receipt_replied: "Replied",
                receipt_sending: "Sending",
                receipt_queued: "Queued",
                receipt_needs_recovery: "Reply failed",
                action_copy: "Copy",
                action_copied: "Copied",
                action_quote: "Quote reply",
                action_details: "Details",
                action_retry: "Retry",
                view_process_trace: "View trace",
                hide_process_trace: "Hide trace",
                decision_needs_you: "Needs your decision",
                decision_answered: "Decided",
                view_matter_link: "View matter",
                recommended_badge: "Recommended",
                free_text_placeholder: "Write a custom reply…",
                draft_rerun: "Draft a rerun",
                draft_rerun_prompt: "Check what has already been completed and rerun this task only if it is safe to do so.",
                submit_decision: "Submit decision",
                approval_heading: "Tool authorization",
                obligation_heading: "Interrupted action needs confirmation",
                approve_once: "Allow once",
                approve_always: "Always allow (save rule)",
                confirm_obligation: "Confirm & continue",
                dismiss_obligation: "Not now",
                deny_action: "Deny",
                approved_label: "Approved",
                denied_label: "Denied",
                handoff_heading: "Task handoff",
                handoff_accept: "Accept handoff",
                failure_view_reason: "View details",
                failure_hide_reason: "Hide reason",
                needs_you_bar_prefix: "Needs you",
                needs_you_bar_open: "Decide",
                you_sender: "You",

                canvas_preview_tab: "Preview",
                canvas_source_tab: "Source",
                canvas_expand_in_panel: "Expand in work panel",
                canvas_streaming_notice: "Generating · preview activates when fence closes",
                canvas_oversize_notice: "Document exceeds 512 KB sandbox budget; showing safe source",
                canvas_airspace_paused: "Popover open · isolated preview paused",
                mermaid_diagram_title: "Diagram",
                mermaid_syntax_fallback: "Diagram syntax unrecognized; showing safe source",
                code_copy_label: "Copy code",

                composer_placeholder_suffix: "Message, Enter to send, Shift+Enter for newline…",
                composer_add_attachment: "Attach files, images or folders",
                composer_send: "Send message",
                composer_stop: "Stop generation",
                composer_prediction_hint: "Tab accept · Esc clear",
                composer_remove_quote: "Remove quote",
                composer_attachment_too_large: "Images up to 32 MB, other files up to 512 MB",
                composer_attachment_empty: "Cannot attach an empty file",
                composer_attachment_stage_failed: "Failed to stage file; ensure it is a readable regular file",
                access_ask: "Ask first",
                access_full: "Full access",
                access_session: "Session only",
                access_readonly: "Read only",
                access_title: "Local access scope",
                worktree_baseline_title: "Worktrees & baseline",
                worktree_baseline_note: "Records base ref for new tasks without changing main checkout",
                worktree_managed_heading: "Managed worktrees",
                worktree_choose_base: "Choose starting baseline",
                worktree_refresh_failed: "Could not load branches. Reopen to retry.",
                runtime_engines_heading: "Execution engine",
                runtime_models_heading: "Available models",
                runtime_effort_heading: "Reasoning effort",
                runtime_no_models: "No models available",
                runtime_default_model: "Default model",

                group_composer_placeholder: "Type @ to mention a bot, Enter to send, Shift+Enter for newline…",
                group_mention_heading: "Mention a group bot",
                group_coordinator_badge: "Coordinator",
                group_member_badge: "Member",
                group_editor_create_title: "New multi-bot group",
                group_editor_edit_title: "Edit group",
                group_editor_name_label: "Group name",
                group_editor_name_placeholder: "Enter group name…",
                group_editor_desc_label: "Topic",
                group_editor_desc_placeholder: "Describe shared goal or roles (optional)…",
                group_editor_members_hint: "Select 2–6 bot members",
                group_editor_set_coordinator: "Set coordinator",
                group_editor_save: "Save group",
                group_editor_cancel: "Cancel",
                group_editor_delete: "Delete group",
                group_editor_confirm_delete: "Confirm delete",
                group_streaming_indicator: "Responding collaboratively…",

                matter_open_in_window: "Open in window",
                matter_more_actions: "More actions",
                matter_export_md: "Copy Markdown",
                matter_handoff_runtime: "Handoff runtime",
                matter_reopen: "Reopen matter",
                matter_force_close: "Force close…",
                matter_force_close_title: "Confirm force close",
                matter_force_close_desc: "Unresolved blockers remain. Force closing preserves all active blockers in the audit trail without erasing evidence.",
                matter_force_close_confirm: "Keep blockers & force close",
                matter_force_close_blockers_kept: "Closing blockers preserved in audit log",
                matter_accept_delivery: "Accept delivery",
                matter_merge_worktree: "Merge worktree",
                matter_resolve_conflicts: "Resolve conflicts",
                matter_view_diff: "Inspect diff",
                matter_request_revision: "Request revision",
                matter_stop_runs: "Stop runs",
                matter_retry_finalization: "Retry finalization",
                matter_settled_label: "Settled",
                matter_evidence_heading: "Evidence & file refs",
                matter_spec_heading: "Specification (spec.md)",
                matter_report_heading: "Delivery report (report.md)",
                matter_no_runs: "No execution runs recorded yet.",
                matter_no_waits: "No external waits or linked items.",
                matter_readonly_run_tag: "Read-only research",
                matter_write_run_tag: "Isolated write",
                task_workspace_worktree: "Isolated worktree",
                task_workspace_baseline: "Locked baseline SHA",
                task_workspace_steps: "Execution steps",
                task_workspace_open_diff: "Inspect diff in Workbench",

                wb_tab_plan: "Plan",
                wb_tab_files: "Files",
                wb_tab_documents: "Documents",
                wb_tab_changes: "Changes",
                wb_tab_pages: "Pages",
                wb_tab_terminal: "Terminal",
                wb_tab_preview: "Preview",
                wb_doc_preview: "Preview",
                wb_doc_source: "Source",
                wb_doc_diff: "Diff",
                wb_diff_unified: "Unified",
                wb_diff_split: "Split",
                wb_files_filter_placeholder: "Filter by path or filename…",
                wb_files_dir_feedback: "Directory feedback",
                wb_changes_baseline_label: "Baseline commit",
                wb_changes_pre_merge_check: "Pre-merge check",
                wb_pages_revisions: "Revisions",
                wb_pages_compare_rev: "Compare revisions",
                wb_pages_canvas_host: "Full-width Canvas preview",
                wb_term_lazy_title: "On-demand lightweight terminal",
                wb_term_lazy_desc: "Zero background processes or timers when closed; unmounts immediately when dismissed.",
                wb_term_mount_now: "Mount terminal",
                wb_term_close_session: "Close & unmount",
                wb_preview_controlled_title: "Controlled single-pane preview",
                wb_preview_airspace_paused: "Popover open · preview suspended to avoid airspace occlusion",
                wb_preview_linux_fallback: "Full preview is unavailable.",
                wb_openui_heading: "OpenUI interactive result",
                wb_openui_cleanup_receipt: "Cleanup receipt",
                wb_ext_gate_title: "Outside workspace · One-time read-only confirmation",
                wb_ext_gate_desc: "This path lies outside the authorized workspace root. Confirming allows a single read-only preview without modifying files or expanding permissions.",
                wb_ext_gate_approve: "Allow one-time read-only preview",
                wb_ext_gate_cancel: "Cancel",
                wb_edit_draft_btn: "Edit draft",
                wb_edit_save_draft: "Save draft",
                wb_edit_submit_btn: "Verify baseline & commit",
                wb_edit_discard_btn: "Discard draft",
                wb_edit_conflict_title: "Baseline conflict detected · Overwrite blocked",
                wb_edit_conflict_desc: "The underlying file changed on disk since this draft opened. Review differences before reloading or merging.",
                wb_feedback_pill_title: "Selection feedback",
                wb_feedback_comment_placeholder: "Add review comment or instructions (optional)…",
                wb_feedback_inject_btn: "Inject into chat quote",
                wb_open_in_editor: "Open in editor",
                wb_open_parent_in_editor: "Open containing folder in editor",
                wb_reveal_in_manager: "Reveal in file manager",
                wb_copy_full_path: "Copy full path",
                resource_window_title: "Peer Resource Workbench",
                resource_window_new_tab: "New tab",
                resource_window_back: "Back",
                resource_window_forward: "Forward",
            },
        }
    }

    pub fn work_group_heading(
        &self,
        group: peer_contract::projection::MatterWorkGroup,
    ) -> &'static str {
        use peer_contract::projection::MatterWorkGroup::*;
        match (group, self.locale.is_zh()) {
            (NeedsYou, true) => "待处理",
            (NeedsYou, false) => "Needs attention",
            (Active, true) => "进行中",
            (Active, false) => "In progress",
            (Queued, true) => "待启动",
            (Queued, false) => "Not started",
            (Closed, _) => self.archive_heading,
        }
    }

    pub fn open_matters_count(&self, count: usize) -> String {
        if self.locale.is_zh() {
            format!("{count} 项未结")
        } else {
            format!("{count} open")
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

    pub fn quiet_steps_summary(&self, total: usize, anomalies: usize) -> String {
        if self.locale.is_zh() {
            if anomalies > 0 {
                format!("{total} 步 · {anomalies} 处异常")
            } else {
                format!("{total} 步")
            }
        } else if anomalies > 0 {
            format!("{total} steps · {anomalies} issues")
        } else if total == 1 {
            "1 step".to_owned()
        } else {
            format!("{total} steps")
        }
    }

    pub fn received_chars_placeholder(&self, chars: usize) -> String {
        if self.locale.is_zh() {
            format!("已接收 {chars} 字")
        } else {
            format!("Received {chars} chars")
        }
    }

    pub fn worktree_chip_label(&self, worktree_count: usize, base_branch: &str) -> String {
        let base = if base_branch.trim().is_empty() {
            "main"
        } else {
            base_branch.trim()
        };
        if self.locale.is_zh() {
            if worktree_count > 0 {
                format!("{worktree_count} 工作树 · {base}")
            } else {
                format!("基线 {base}")
            }
        } else if worktree_count > 0 {
            format!("{worktree_count} worktrees · {base}")
        } else {
            format!("Base {base}")
        }
    }

    pub fn effort_display_label(&self, raw: &str) -> String {
        let lower = raw.trim().to_ascii_lowercase();
        if self.locale.is_zh() {
            match lower.as_str() {
                "auto" | "default" | "" => "自动".to_owned(),
                "off" | "none" | "minimal" => "关闭".to_owned(),
                "low" => "低".to_owned(),
                "medium" | "med" => "中".to_owned(),
                "high" => "高".to_owned(),
                "xhigh" | "very_high" | "extra_high" => "极高".to_owned(),
                "max" => "最高".to_owned(),
                "ultra" => "超高".to_owned(),
                "persistent" => "持续".to_owned(),
                _ => raw.to_owned(),
            }
        } else {
            match lower.as_str() {
                "auto" | "default" | "" => "Auto".to_owned(),
                "off" | "none" | "minimal" => "Off".to_owned(),
                "low" => "Low".to_owned(),
                "medium" | "med" => "Medium".to_owned(),
                "high" => "High".to_owned(),
                "xhigh" | "very_high" | "extra_high" => "XHigh".to_owned(),
                "max" => "Max".to_owned(),
                "ultra" => "Ultra".to_owned(),
                "persistent" => "Persistent".to_owned(),
                _ => raw.to_owned(),
            }
        }
    }

    pub fn selected_members_count(&self, count: usize) -> String {
        if self.locale.is_zh() {
            format!("选择 2–6 位成员 · 已选 {count} 位")
        } else {
            format!("Choose 2–6 members · {count} selected")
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
        assert_eq!(zh.open_matters_count(3), "3 项未结");
        assert_eq!(en.open_matters_count(3), "3 open");
    }
}

#[test]
fn rerun_draft_uses_the_current_locale() {
    let english = UiStrings::for_locale(Locale::En);
    assert_eq!(english.draft_rerun, "Draft a rerun");
    assert!(
        english
            .draft_rerun_prompt
            .starts_with("Check what has already been completed")
    );
    assert!(
        UiStrings::for_locale(Locale::ZhCn)
            .draft_rerun_prompt
            .starts_with("请先核对")
    );
}
