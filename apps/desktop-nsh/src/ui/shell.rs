//! Production Frost v2 three-floating-card desktop shell (`BotListShell.tsx` 1:1):
//! - Left chrome column: `WorkspaceRoster` (transparent over `chrome_canvas`, `264pt`)
//! - Center floating paper card (`16pt` radius, `--shadow-card`, `48pt` embedded header):
//!   hosts live single-Bot conversation stream + full-featured Composer OR multi-Bot
//!   Group Chat thread + `@mention` Composer.
//! - Right floating `工作现场` Work Panel (`352pt` wide, collapsible, ADR 147 active count badge)
//! - Floating `RosterPeekCard`, `RosterContextMenu`, and `GroupEditorModal` overlays,
//!   all coordinated with [`OverlayAirspaceCoordinator`] so OS WebViews never occlude
//!   native popovers or modals (ADR 166 R7).

#![forbid(unsafe_code)]

use crate::rpc::types::BotPresentation;

use std::{
    collections::HashSet,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use nsh_core::{
    element::{View, overlay},
    geometry::px,
    prelude::*,
};

use crate::{
    platform::{
        deeplink::{DeepLinkRoute, parse_peer_deep_link},
        editors::reveal_in_file_manager,
    },
    rpc::{
        BotListItem, CapabilityWorkbenchTab, GroupChatView, GroupMentionSpan,
        InputPredictionRequest, ProjectionSnapshot, RuntimeBinding, SelectionFeedbackItem,
        SettingsSection, WorkbenchWorkspaceState, WorkspaceAccessLevel,
    },
    state::{
        AppCommand, CapturePopoverMode, GroupThreadState, RightPanelRoute, RuntimeBridge,
        RuntimeSnapshot, ShellViewMode,
    },
    ui::{
        airspace::{
            OVERLAY_AUTOMATIONS_CENTER, OVERLAY_BOT_DRAWER, OVERLAY_CAPABILITIES_WORKBENCH,
            OVERLAY_FDA_GUIDE, OVERLAY_FIRST_RUN_ONBOARDING, OVERLAY_GROUP_EDITOR,
            OVERLAY_ONBOARDING_MODAL, OVERLAY_ROSTER_PEEK, OVERLAY_RUNTIME_CAPSULE,
            OVERLAY_SEARCH_MODAL, OVERLAY_SETTINGS_CENTER, OVERLAY_TRAY_POPOVER,
            OVERLAY_USAGE_MODAL, OverlayAirspaceCoordinator,
        },
        bot_settings::BotDrawerTab,
        canvas,
        cat_avatar::{AvatarCornerMarker, bot_avatar_view},
        controls::{empty_state, icon_button, neutral_badge, secondary_button, status_dot},
        conversation::{BotConversationCallbacks, bot_conversation_view},
        group::{
            group_editor::{
                GroupEditorCallbacks, GroupEditorMode, GroupEditorSubmit, group_editor_modal,
            },
            group_thread::{GroupThreadCallbacks, group_thread_view, stacked_member_avatars},
        },
        i18n::{Locale, UiStrings},
        icons::{PeerIconName, peer_icon},
        matter::{
            FocusCardCallbacks, MatterDetailCallbacks, TaskWorkspaceCallbacks, matter_detail_card,
            task_workspace_card,
        },
        resource_window::{
            ResourceWindowCallbacks, ResourceWindowInstance, ResourceWindowTab,
            native_resource_window_surface,
        },
        roster::{
            ContextMenuRequest, RosterCallbacks, RosterSelection, move_pin, workspace_roster,
        },
        roster_menu::{RosterEntryKind, RosterMenuActionId, RosterTarget},
        roster_peek::{PEEK_OPEN_DELAY_MS, RosterPeekState, roster_peek_card},
        settings::settings_center_view,
        shell_wave4::{Wave4OverlaySignals, build_settings_center_callbacks, wave4_overlays_layer},
        showcase::showcase_view,
        surface_effects::header_action,
        theme::{
            CARD_HEADER_HEIGHT, FONT_SIZE_META, FONT_SIZE_MICRO, FONT_SIZE_TITLE, FrostTheme,
            RADIUS_ROW, StatusTone,
        },
        tray::{TrayAction, project_tray_snapshot, resolve_tray_icon_mode, tray_popover_card},
        work_panel::{WorkPanelExpansion, work_panel_card},
        workbench::{
            ActiveSelectionDraft, DiffDisplayMode, DocumentViewMode, WorkbenchCallbacks,
            WorkbenchTabId, workbench_surface_view,
        },
    },
};

static OP_SEQ: AtomicU64 = AtomicU64::new(1);

pub(crate) fn next_op_id(prefix: &str) -> String {
    let seq = OP_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}-{}-{seq}", now_epoch_ms())
}

/// Orthogonal MainStage task-workspace takeover target (Item #735).
/// Supports both Matter-bound runs and standalone direct workers spawned without a Matter.
/// Stored separately from `right_route` so closing `TaskWorkspaceView`, switching
/// Bots, or clicking `[≡ 1]` can never replay a stale takeover route.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum TaskWorkspaceTarget {
    MatterRun {
        matter_id: String,
        route_key: String,
    },
    StandaloneWorker {
        workspace_id: String,
        session_id: String,
        follow_up_epoch: u64,
        worker_conversation_id: Option<String>,
        title: String,
        runtime_id: String,
        model_id: Option<String>,
        status: String,
    },
}

#[derive(Clone, Copy)]
pub(super) struct TaskWorkspaceSlot(pub Signal<Option<TaskWorkspaceTarget>>);

/// Configuration for [`peer_shell`].
#[derive(Clone, PartialEq)]
pub struct ShellProps {
    pub initial_theme: FrostTheme,
    pub shared_theme: Option<Signal<FrostTheme>>,
    pub shared_recording_shortcut: Option<Signal<bool>>,
    pub initial_snapshot: Option<RuntimeSnapshot>,
    pub initial_view_mode: ShellViewMode,
    pub initial_work_panel_open: bool,
    pub initial_right_route: RightPanelRoute,
    pub initial_capture_popover: CapturePopoverMode,
    pub initial_settings_section: SettingsSection,
    pub initial_bot_drawer_open: bool,
    pub initial_usage_modal_open: bool,
    pub initial_search_modal_open: bool,
    pub initial_onboarding_open: bool,
    pub initial_automations_open: bool,
    pub initial_capabilities_open: bool,
    pub initial_fda_guide_open: bool,
    pub webview_available_override: Option<bool>,
    pub subscribe_bridge: bool,
}

impl Default for ShellProps {
    fn default() -> Self {
        Self {
            initial_theme: FrostTheme::Paper,
            shared_theme: None,
            shared_recording_shortcut: None,
            initial_snapshot: None,
            initial_view_mode: ShellViewMode::Main,
            initial_work_panel_open: true,
            initial_right_route: RightPanelRoute::Overview,
            initial_capture_popover: CapturePopoverMode::None,
            initial_settings_section: SettingsSection::General,
            initial_bot_drawer_open: false,
            initial_usage_modal_open: false,
            initial_search_modal_open: false,
            initial_onboarding_open: false,
            initial_automations_open: false,
            initial_capabilities_open: false,
            initial_fda_guide_open: false,
            webview_available_override: None,
            subscribe_bridge: true,
        }
    }
}

// The logical anchor remains the exact hit-test and accessibility frame.
// Only the residual distance to it animates. Keep both values alive when
// switching rows replaces the contents of the card.
#[derive(Clone, Copy)]
struct PeekPosition {
    height: Signal<f32>,
    target: Memo<f32>,
    origin: nsh_core::element::AnimatedValue,
    visual: nsh_core::element::AnimatedValue,
}
impl PeekPosition {
    fn new(anchor: Signal<f32>) -> Self {
        let height = signal(0f32);
        let target = computed(move || {
            anchor.get().clamp(
                52.,
                (nsh_core::element::window().height.0 - height.get() - 16.).max(52.),
            )
        });
        let origin = nsh_core::element::animated_value(target.get_untracked());
        effect(move || origin.set(target.get()));
        let visual = super::motion::follow(move || target.get(), 130.);
        Self {
            height,
            target,
            origin,
            visual,
        }
    }
}

// The Peek is non-modal. Neither its full-window positioning plane nor
// its offset wrapper may intercept input outside the interactive card.
fn peek_plane(
    card: View,
    position: PeekPosition,
    columns: super::columns::Columns,
) -> impl IntoElement {
    let PeekPosition {
        height,
        target,
        origin,
        visual,
    } = position;
    overlay()
        .w_full()
        .h_full()
        .pointer_events(nsh_core::PointerEvents::BoxNone)
        .child(
            view()
                .absolute()
                .test_id("roster-peek")
                .on_layout(move |b: &nsh_core::Bounds<nsh_core::Points>| {
                    height.set(b.size.height.0)
                })
                .top(move || px(target.get()))
                .bind_translate_y(&visual.sub(&origin))
                .left(move || px(columns.left() + 8.))
                .pointer_events(nsh_core::PointerEvents::BoxNone)
                .child(card),
        )
}

fn schedule_peek_close(state: Signal<RosterPeekState>) {
    let current = state.get_untracked();
    let Some(deadline) = current.pending_close_at_ms else {
        return;
    };
    spawn(async move {
        tokio::time::sleep(Duration::from_millis(
            super::roster_peek::PEEK_CLOSE_DELAY_MS,
        ))
        .await;
        if let Some(mut latest) = state.try_get()
            && latest.generation == current.generation
            && latest.pending_close_at_ms == Some(deadline)
        {
            latest.tick(deadline);
            state.try_set(latest);
        }
    });
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn resolve_default_selection(snap: &RuntimeSnapshot) -> Option<RosterSelection> {
    if let Some(bot) = crate::state::default_bot(&snap.bots) {
        return Some(RosterSelection::Bot(bot.workspace_id.clone()));
    }
    snap.groups
        .first()
        .map(|g| RosterSelection::Group(g.meta.id.clone()))
}

fn link_workspace<'a>(
    snap: &'a RuntimeSnapshot,
    sel: &Option<RosterSelection>,
) -> Option<&'a BotListItem> {
    match sel {
        Some(RosterSelection::Group(_)) => {
            let id = active_group(snap, sel)?
                .meta
                .coordinator_bot_id
                .as_deref()?;
            snap.bots
                .iter()
                .find(|b| b.effective_bot_id() == id || b.workspace_id == id)
        }
        Some(RosterSelection::Bot(ws)) => snap
            .bots
            .iter()
            .find(|b| b.workspace_id == *ws)
            .or_else(|| snap.bots.iter().find(|b| b.effective_bot_id() == ws)),
        None => snap
            .bots
            .iter()
            .find(|b| b.is_global())
            .or_else(|| snap.bots.first()),
    }
}
fn active_bot<'a>(
    snap: &'a RuntimeSnapshot,
    sel: &Option<RosterSelection>,
) -> Option<&'a BotListItem> {
    if matches!(sel, Some(RosterSelection::Group(_))) {
        None
    } else {
        link_workspace(snap, sel)
    }
}

fn active_group<'a>(
    snap: &'a RuntimeSnapshot,
    sel: &Option<RosterSelection>,
) -> Option<&'a GroupChatView> {
    match sel {
        Some(RosterSelection::Group(id)) => snap.groups.iter().find(|g| g.meta.id == *id),
        _ => None,
    }
}

/// Top-level pure-Rust Frost v2 desktop shell.
pub fn peer_shell(props: ShellProps) -> View {
    let bridge = if props.subscribe_bridge {
        RuntimeBridge::global()
    } else {
        RuntimeBridge::new_isolated()
    };
    peer_shell_with_bridge(props, bridge)
}

pub(crate) fn peer_shell_with_bridge(props: ShellProps, bridge: Arc<RuntimeBridge>) -> View {
    provide_context(crate::ui::composer::continuity::ComposerMemory::default());
    let initial = props.initial_snapshot.unwrap_or_else(|| bridge.snapshot());
    let initial_sel = resolve_default_selection(&initial);
    let initial_pins = initial.pin_order.clone();

    let theme = props
        .shared_theme
        .unwrap_or_else(|| signal(props.initial_theme));
    let fields = super::runtime_fields::RuntimeFields::new(&initial);
    provide_context(fields);
    let notice_bus = super::controls::NoticeBus::provide();
    let scrubber_lens = super::conversation::scrubber::ScrubberLensState::new();
    provide_context(scrubber_lens);
    {
        let last_review_seq = signal(0u64);
        effect(move || {
            let notice = fields.live.with(|s| s.checkout_review_notice.clone());
            if let Some((seq, msg, is_err)) = notice
                && seq > last_review_seq.get_untracked()
            {
                last_review_seq.set(seq);
                if is_err {
                    notice_bus.warning(msg, None);
                } else {
                    notice_bus.success(msg);
                }
            }
        });
    }
    super::conversation::cards::provide_drafts();
    let sizes = super::conversation::markdown::ChatSizes(signal((
        initial.settings_state.body_font_size,
        initial.settings_state.code_font_size,
    )));
    provide_context(sizes);
    let persisted = computed(move || {
        fields.live.with(|s| {
            (
                s.settings_state.body_font_size,
                s.settings_state.code_font_size,
            )
        })
    });
    effect(move || sizes.0.set(persisted.get()));
    provide_context(bridge.clone());
    let snapshot = signal(initial);
    let columns = super::columns::Columns::new(fields.column_widths);
    provide_context(columns);
    provide_context(super::shell_wave4::SurfaceState(fields.live));
    let dispatch_bridge = bridge.clone();
    provide_context(super::shell_wave4::SettingsDispatch(Rc::new(move |cmd| {
        dispatch_bridge.send_worker_command(cmd)
    })));
    let display_profile = computed(move || snapshot.with(|s| s.edits.source.client));
    let display_locale = computed(move || snapshot.with(|s| s.locale.clone()));
    let view_mode = signal(props.initial_view_mode);
    let settings_continuity = super::settings::SettingsContinuity::new(view_mode);
    provide_context(settings_continuity);
    let selection = signal(initial_sel);
    provide_context(super::navigation::Locate(signal(None)));
    let visits = Rc::new(std::cell::RefCell::new(super::navigation::Visits::default()));
    let recorded = visits.clone();
    effect(move || {
        if let Some(row) = selection.get() {
            recorded.borrow_mut().record(row)
        }
    });
    let sidebar_open = signal(true);
    let work_panel_open = signal(props.initial_work_panel_open);
    let panel_motion = super::motion::Presence::new(move || work_panel_open.get(), true, 24.);
    let settings_motion =
        super::motion::Presence::modal(move || view_mode.get() == ShellViewMode::SettingsCenter);
    let (initial_right_route, initial_task_workspace) = match props.initial_right_route {
        RightPanelRoute::TaskWorkspace { matter_id, run_id } => (
            RightPanelRoute::MatterDetail(matter_id.clone()),
            Some(TaskWorkspaceTarget::MatterRun {
                matter_id,
                route_key: run_id,
            }),
        ),
        other => (other, None),
    };
    let right_route = signal(initial_right_route);
    let task_workspace = signal(initial_task_workspace);
    provide_context(TaskWorkspaceSlot(task_workspace));
    let inspector = super::conversation::quiet_rail::Inspector::new(work_panel_open);
    provide_context(inspector);
    effect(move || {
        let _ = selection.get();
        let _ = right_route.get();
        let _ = task_workspace.get();
        inspector.selected.set(None);
    });
    super::matter::matter_composer::provide();
    super::matter::detail_view::provide_positions();
    let wide = signal(false);
    let canvas_offset = super::motion::canvas(wide);
    provide_context(super::work_panel::PanelWidth(wide));
    effect(move || {
        if !work_panel_open.get() {
            inspector.selected.set(None);
            wide.set(false);
        }
    });
    let workbench_tab = signal(WorkbenchTabId::Files);
    let workbench_doc_mode = signal(DocumentViewMode::Diff);
    let highlighted_matter_id = signal(Option::<String>::None);
    let links_bridge = bridge.clone();
    let link_generation = signal(0u64);
    let local_link = super::action_feedback::LocalLink(Rc::new(move |raw| {
        let sel = selection.get_untracked();
        let snap = links_bridge.snapshot();
        let Some(bot) = link_workspace(&snap, &sel) else {
            return super::action_feedback::notice(
                &links_bridge,
                "当前助手尚未绑定项目工作区，无法解析相对路径。",
                "No workspace is bound to this conversation.",
            );
        };
        let ws = bot.workspace_id.clone();
        let root = bot.path.clone();
        let b = links_bridge.clone();
        let gen_id = link_generation.get_untracked().wrapping_add(1);
        link_generation.set(gen_id);
        if let Some(internal) = crate::state::workspace_link::parse_internal_link(&raw) {
            let ws_open = ws.clone();
            let b_open = b.clone();
            let open_matter_or_run =
                move |snap: &RuntimeSnapshot, mid: String, run_hint: Option<String>| {
                    if let Some(target_run) = run_hint {
                        if let Some(detail) = snap
                            .matter_details
                            .get(&mid)
                            .filter(|d| d.workspace_id == ws_open)
                            && let Some(run) = detail
                                .runs
                                .iter()
                                .find(|r| r.run_id == target_run || r.session_id == target_run)
                        {
                            let route_key = run.route_key(&ws_open);
                            right_route.set(RightPanelRoute::MatterDetail(mid.clone()));
                            task_workspace.set(Some(TaskWorkspaceTarget::MatterRun {
                                matter_id: mid.clone(),
                                route_key,
                            }));
                            work_panel_open.set(true);
                            highlighted_matter_id.set(Some(mid.clone()));
                            b_open.send_worker_command(AppCommand::LoadMatterDetail {
                                workspace_id: ws_open.clone(),
                                matter_id: mid,
                            });
                            return;
                        }
                        if let Some(worker) = snap
                            .bots
                            .iter()
                            .find(|bot| bot.workspace_id == ws_open)
                            .and_then(|bot| {
                                bot.active_workers
                                    .iter()
                                    .find(|w| w.run_id == target_run || w.session_id == target_run)
                            })
                        {
                            let route_key = crate::rpc::matter::worker_route_key(
                                &ws_open,
                                &worker.session_id,
                                worker.follow_up_epoch,
                                &worker.run_id,
                            );
                            right_route.set(RightPanelRoute::MatterDetail(mid.clone()));
                            task_workspace.set(Some(TaskWorkspaceTarget::MatterRun {
                                matter_id: mid.clone(),
                                route_key,
                            }));
                            work_panel_open.set(true);
                            highlighted_matter_id.set(Some(mid.clone()));
                            b_open.send_worker_command(AppCommand::LoadMatterDetail {
                                workspace_id: ws_open.clone(),
                                matter_id: mid,
                            });
                            return;
                        }
                    }
                    task_workspace.set(None);
                    right_route.set(RightPanelRoute::MatterDetail(mid.clone()));
                    work_panel_open.set(true);
                    highlighted_matter_id.set(Some(mid.clone()));
                    b_open.send_worker_command(AppCommand::LoadMatterDetail {
                        workspace_id: ws_open.clone(),
                        matter_id: mid,
                    });
                };
            match internal {
                crate::state::workspace_link::InternalLinkTarget::MatterById {
                    matter_id,
                    run_id,
                } => {
                    open_matter_or_run(&snap, matter_id, run_id);
                    return;
                }
                crate::state::workspace_link::InternalLinkTarget::MatterByNumber {
                    number,
                    run_id,
                } => {
                    let cached_id = snap
                        .projections
                        .get(&ws)
                        .and_then(|p| p.items.iter().find(|m| m.number == Some(number)))
                        .map(|m| m.matter_id.clone())
                        .or_else(|| {
                            snap.matter_details
                                .values()
                                .find(|d| d.workspace_id == ws && u64::from(d.number) == number)
                                .map(|d| d.matter_id.clone())
                        });
                    if let Some(mid) = cached_id {
                        open_matter_or_run(&snap, mid, run_id);
                        return;
                    }
                    let b_lookup = b.clone();
                    let ws_lookup = ws.clone();
                    let _lookup = spawn(async move {
                        let Some(mid) = b_lookup
                            .resolve_matter_id_by_number(ws_lookup, number)
                            .await
                        else {
                            return super::action_feedback::notice(
                                &b_lookup,
                                &format!("未找到任务 #{number}，请检查链接。"),
                                &format!("Task #{number} was not found."),
                            );
                        };
                        if link_generation.try_get() != Some(gen_id)
                            || selection.try_get() != Some(sel)
                        {
                            return;
                        }
                        let fresh = b_lookup.snapshot();
                        open_matter_or_run(&fresh, mid, run_id);
                    });
                    return;
                }
                crate::state::workspace_link::InternalLinkTarget::RunById { run_id } => {
                    if let Some((mid, route_key)) = snap
                        .matter_details
                        .values()
                        .filter(|d| d.workspace_id == ws)
                        .find_map(|d| {
                            d.runs
                                .iter()
                                .find(|r| r.run_id == run_id || r.session_id == run_id)
                                .map(|r| (d.matter_id.clone(), r.route_key(&ws)))
                        })
                    {
                        right_route.set(RightPanelRoute::MatterDetail(mid.clone()));
                        task_workspace.set(Some(TaskWorkspaceTarget::MatterRun {
                            matter_id: mid.clone(),
                            route_key,
                        }));
                        work_panel_open.set(true);
                        highlighted_matter_id.set(Some(mid.clone()));
                        b.send_worker_command(AppCommand::LoadMatterDetail {
                            workspace_id: ws.clone(),
                            matter_id: mid,
                        });
                        return;
                    }
                    if let Some(worker) = snap
                        .bots
                        .iter()
                        .find(|bot| bot.workspace_id == ws)
                        .and_then(|bot| {
                            bot.active_workers
                                .iter()
                                .find(|w| w.run_id == run_id || w.session_id == run_id)
                        })
                    {
                        if let Some(mid) = worker.matter_id.clone().filter(|s| !s.is_empty()) {
                            let route_key = crate::rpc::matter::worker_route_key(
                                &ws,
                                &worker.session_id,
                                worker.follow_up_epoch,
                                &worker.run_id,
                            );
                            right_route.set(RightPanelRoute::MatterDetail(mid.clone()));
                            task_workspace.set(Some(TaskWorkspaceTarget::MatterRun {
                                matter_id: mid.clone(),
                                route_key,
                            }));
                            work_panel_open.set(true);
                            highlighted_matter_id.set(Some(mid.clone()));
                            b.send_worker_command(AppCommand::LoadMatterDetail {
                                workspace_id: ws.clone(),
                                matter_id: mid,
                            });
                            return;
                        }
                        task_workspace.set(Some(TaskWorkspaceTarget::StandaloneWorker {
                            workspace_id: ws.clone(),
                            session_id: worker.session_id.clone(),
                            follow_up_epoch: worker.follow_up_epoch,
                            worker_conversation_id: worker.worker_conversation_id.clone(),
                            title: worker.title.clone(),
                            runtime_id: worker.runtime_id.clone(),
                            model_id: worker.model_id.clone(),
                            status: worker.status.clone(),
                        }));
                        work_panel_open.set(true);
                        return;
                    }
                    return super::action_feedback::notice(
                        &b,
                        "未找到该执行线程，可能已归档或尚未加载。",
                        "Execution thread was not found.",
                    );
                }
            }
        }
        let _job = spawn(async move {
            let route = right_route.get_untracked();
            let active_task = task_workspace.get_untracked();
            let run = match &active_task {
                Some(TaskWorkspaceTarget::MatterRun {
                    matter_id,
                    route_key,
                }) => snap
                    .matter_details
                    .get(matter_id)
                    .filter(|d| d.workspace_id == ws)
                    .and_then(|d| d.runs.iter().find(|r| r.route_key(&ws) == *route_key))
                    .cloned(),
                _ => None,
            };
            let result = b
                .open_link_file(ws, root, raw, run, || {
                    link_generation.try_get() == Some(gen_id)
                        && selection.try_get() == Some(sel.clone())
                        && right_route.try_get() == Some(route.clone())
                        && task_workspace.try_get() == Some(active_task.clone())
                })
                .await;
            if link_generation.try_get() != Some(gen_id)
                || selection.try_get() != Some(sel)
                || right_route.try_get() != Some(route)
                || task_workspace.try_get() != Some(active_task)
            {
                return;
            }
            let tab = match result {
                Ok(crate::state::workspace_link::Destination::Document) => {
                    workbench_doc_mode.set(DocumentViewMode::Preview);
                    WorkbenchTabId::Documents
                }
                Ok(_) => WorkbenchTabId::Preview,
                Err(msg) => {
                    return super::action_feedback::notice(
                        &b,
                        msg,
                        "Cannot open the file. Check its path and workspace permissions.",
                    );
                }
            };
            task_workspace.set(None);
            workbench_tab.set(tab);
            right_route.set(RightPanelRoute::Workbench(tab));
            work_panel_open.set(true);
            wide.set(true);
        });
    }));
    provide_context(local_link.clone());

    let default_diff =
        computed(move || snapshot.with(|s| DiffDisplayMode::from(s.settings_state.diff_style)));
    let workbench_diff_mode = signal(default_diff.get_untracked());
    effect(move || workbench_diff_mode.set(default_diff.get()));
    let work_expansion = WorkPanelExpansion::new(
        crate::ui::surface_effects::capture()
            && matches!(
                std::env::var("PEER_NSH_CAPTURE_SUITE").as_deref(),
                Ok("r43-work-panel-single-status-and-interrupted"
                    | "r44-native-work-panel-interrupted"
                    | "r34-task-workspace-parent-completed-delivery")
            ),
    );
    let groups_expanded = signal(true);
    let search_open = signal(props.initial_search_modal_open);
    let settings_section = signal(props.initial_settings_section);
    let settings_locate_git = signal(false);
    let recording_shortcut = props
        .shared_recording_shortcut
        .unwrap_or_else(|| signal(false));
    let embedded = bridge.is_embedded_capture();
    let guide = use_context::<super::fda_guide::Guide>().unwrap_or_else(|| {
        super::fda_guide::Guide::new(signal(props.initial_fda_guide_open), embedded)
    });
    let fda_guide_open = guide.open;
    provide_context(guide.clone());
    let capture_guide = if embedded {
        view().child(super::fda_guide::embedded(
            guide,
            bridge.clone(),
            theme,
            snapshot,
        ))
    } else {
        view()
    };
    let bot_drawer_open = signal(props.initial_bot_drawer_open);
    let bot_drawer_tab = signal(BotDrawerTab::Overview);
    provide_context(super::conversation::recovery::EngineSettings(Rc::new(
        move || {
            bot_drawer_tab.set(BotDrawerTab::Brain);
            bot_drawer_open.set(true);
        },
    )));
    let usage_modal_open = signal(props.initial_usage_modal_open);
    let onboarding_open = signal(props.initial_onboarding_open);
    let automations_open = signal(props.initial_automations_open);
    let capabilities_open = signal(props.initial_capabilities_open);
    let capabilities_tab = signal(CapabilityWorkbenchTab::InstalledSkills);
    let webview_available_override = props.webview_available_override;
    let show_canvas = signal(false);
    let pin_order = signal(initial_pins);
    let expanded_subtasks = signal(HashSet::<String>::new());
    let peek_state = signal(RosterPeekState::new());
    let peek_anchor = signal(52f32);
    let peek_position = PeekPosition::new(peek_anchor);
    let context_menu = signal(Option::<ContextMenuRequest>::None);
    let drawer_motion = super::motion::Presence::new(move || bot_drawer_open.get(), true, 14.);
    let search_motion = super::motion::Presence::modal(move || search_open.get());
    let sidebar_motion = super::motion::Presence::new(move || sidebar_open.get(), true, -12.);
    let peek_key = signal(None::<String>);
    let peek_motion = super::motion::Presence::new(
        move || {
            if context_menu.get().is_none()
                && let Some(key) = peek_state.get().active_key()
            {
                peek_key.set(Some(key.to_owned()));
                true
            } else {
                false
            }
        },
        false,
        5.,
    );
    let group_editor_mode = signal(Option::<GroupEditorMode>::None);
    let retained_editor = signal(None);
    let editor_motion = super::motion::Presence::modal(move || {
        if let Some(mode) = group_editor_mode.get() {
            retained_editor.set(Some(mode));
            true
        } else {
            false
        }
    });
    let runtime_popover_open = signal(matches!(
        props.initial_capture_popover,
        CapturePopoverMode::RuntimeCapsule
    ));
    let capture_popover_mode = signal(props.initial_capture_popover);
    let airspace = OverlayAirspaceCoordinator::new();
    provide_context(airspace);
    let checkout = super::checkout::mount(airspace, fields);
    let last_wake = signal(0u32);
    let web_ref = element_ref();

    let live_appearance = props.subscribe_bridge && !embedded;
    let appearance = super::appearance::mount(theme, fields.live, live_appearance);

    // Keep Airspace occlusion coordinator in lockstep with shell-level overlays.
    effect(move || {
        airspace.set_open(OVERLAY_ROSTER_PEEK, peek_motion.interactive.get());
    });
    effect(move || {
        airspace.set_open(OVERLAY_GROUP_EDITOR, group_editor_mode.get().is_some());
    });
    effect(move || {
        airspace.set_open(OVERLAY_RUNTIME_CAPSULE, runtime_popover_open.get());
    });
    effect(move || {
        airspace.set_open(
            OVERLAY_SETTINGS_CENTER,
            view_mode.get() == ShellViewMode::SettingsCenter,
        );
    });
    effect(move || {
        airspace.set_open(
            OVERLAY_FIRST_RUN_ONBOARDING,
            view_mode.get() == ShellViewMode::Onboarding,
        );
    });
    effect(move || {
        airspace.set_open(OVERLAY_BOT_DRAWER, drawer_motion.interactive.get());
    });
    effect(move || {
        airspace.set_open(OVERLAY_USAGE_MODAL, usage_modal_open.get());
    });
    effect(move || {
        airspace.set_open(OVERLAY_SEARCH_MODAL, search_motion.interactive.get());
    });
    effect(move || {
        airspace.set_open(OVERLAY_ONBOARDING_MODAL, onboarding_open.get());
    });
    effect(move || {
        airspace.set_open(OVERLAY_AUTOMATIONS_CENTER, automations_open.get());
    });
    effect(move || {
        airspace.set_open(OVERLAY_CAPABILITIES_WORKBENCH, capabilities_open.get());
    });
    effect(move || {
        airspace.set_open(
            OVERLAY_TRAY_POPOVER,
            capture_popover_mode.get() == CapturePopoverMode::TrayPopover,
        );
    });
    effect(move || {
        airspace.set_open(OVERLAY_FDA_GUIDE, fda_guide_open.get());
    });

    // Trigger immediate LocalCoreClient wake probe when the OS wakes from sleep.
    if props.subscribe_bridge && !bridge.is_embedded_capture() {
        let b = bridge.clone();
        nsh_core::element::desktop::current_window().on_focus_change(move |focused| {
            if focused
                && let Some(id) = b.login.reprobe.lock().ok().and_then(|mut slot| slot.take())
            {
                b.send_worker_command(AppCommand::ProbeInstance(id));
            }
        });
    }
    let wake_bridge = bridge.clone();
    effect(move || {
        let current = wake_count();
        let prev = last_wake.get_untracked();
        if current > prev {
            last_wake.set(current);
            wake_bridge.send_worker_command(AppCommand::WakeProbe);
        }
    });

    if props.subscribe_bridge {
        // Menu, tray, search, deep links and navigation all converge here.
        super::drafts::watch_access(fields.live, selection, bridge.clone());
        let missing_page = computed(move || {
            fields.live.with(|s| {
                if !s.ready || !s.connected {
                    return None;
                }
                let target = selection.get()?;
                let registration = match &target {
                    RosterSelection::Bot(ws) => {
                        let bot = s.bots.iter().find(|b| b.workspace_id == *ws)?;
                        if s.conversations
                            .get(ws)
                            .is_some_and(|c| !c.read.needs_head())
                        {
                            return None;
                        }
                        bot.effective_bot_id().to_owned()
                    }
                    RosterSelection::Group(id) => {
                        s.groups
                            .iter()
                            .find(|g| g.meta.id == *id && !g.meta.archived)?;
                        if s.group_threads
                            .get(id)
                            .is_some_and(|g| !g.read.needs_head())
                        {
                            return None;
                        }
                        id.clone()
                    }
                };
                Some((s.generation, registration, target))
            })
        });
        let b = bridge.clone();
        effect(move || {
            if let Some((_, _, target)) = missing_page.get() {
                b.send_worker_command(match target {
                    RosterSelection::Bot(workspace_id) => AppCommand::RequestConversation {
                        workspace_id,
                        before: None,
                    },
                    RosterSelection::Group(group_chat_id) => AppCommand::RequestGroupWindow {
                        group_chat_id,
                        before_cursor: None,
                    },
                });
            }
        });
        // Groups only ever read the matched coordinator's projection.
        let missing_projection = computed(move || {
            fields.live.with(|s| {
                if !work_panel_open.get() || !s.ready || !s.connected {
                    return None;
                }
                let bot = link_workspace(s, &selection.get())?;
                let ws = &bot.workspace_id;
                if s.projections.contains_key(ws) || s.projection_reads.contains_key(ws) {
                    return None;
                }
                Some((
                    s.generation,
                    ws.clone(),
                    s.main_runtime_conversation_id(ws)?,
                ))
            })
        });
        let projection_bridge = bridge.clone();
        effect(move || {
            if let Some((_, ws, _)) = missing_projection.get() {
                projection_bridge.send_worker_command(AppCommand::RequestProjection(ws));
            }
        });
        let target =
            computed(
                move || match (work_panel_open.get(), right_route.get(), selection.get()) {
                    (true, RightPanelRoute::Workbench(_), Some(RosterSelection::Bot(ws))) => {
                        Some(ws)
                    }
                    _ => None,
                },
            );
        let b = bridge.clone();
        effect(move || {
            if let Some(ws) = target.get()
                && (!b.is_embedded_capture()
                    || !snapshot.with_untracked(|s| s.workbench_workspaces.contains_key(&ws)))
            {
                b.send_worker_command(AppCommand::LoadDirectory(ws, ".".into()));
            }
        });
    }
    // Ensure selection tracks available bots when initial bootstrap arrives.
    effect(move || {
        let snap = snapshot.get();
        let current = selection.get_untracked();
        let valid = match &current {
            Some(RosterSelection::Bot(ws)) => snap.bots.iter().any(|b| b.workspace_id == *ws),
            Some(RosterSelection::Group(gid)) => snap.groups.iter().any(|g| g.meta.id == *gid),
            None => false,
        };
        if !valid && let Some(next) = resolve_default_selection(&snap) {
            selection.set(Some(next));
        }
        if pin_order.get_untracked() != snap.pin_order {
            pin_order.set(snap.pin_order.clone());
        }
    });

    let queue_tick = signal(bridge.worker_queues.version());
    provide_context(crate::state::worker_queue::WorkerQueueTick(queue_tick));

    // Pure event-driven bridge listener (zero polling timers, zero idle CPU wakeups).
    if props.subscribe_bridge {
        let sub_bridge = bridge.clone();
        let wake = sub_bridge.ui_wake();
        let alive = Arc::new(AtomicBool::new(true));
        let alive_cleanup = Arc::clone(&alive);
        let wake_cleanup = Arc::clone(&wake);
        cleanup(move || {
            alive_cleanup.store(false, Ordering::SeqCst);
            wake_cleanup.notify_waiters();
        });
        let _task = spawn(async move {
            let mut last_snap_ver = 0u64;
            let mut last_queue_ver = sub_bridge.worker_queues.version();
            let mut first = true;
            loop {
                let notified = wake.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if !alive.load(Ordering::SeqCst) {
                    return;
                }
                for cmd in sub_bridge.drain_ui_commands() {
                    if !alive.load(Ordering::SeqCst) {
                        return;
                    }
                    match cmd {
                        AppCommand::CopyLogin(value) => {
                            super::action_feedback::copy(sub_bridge.clone(), value)
                        }
                        AppCommand::SetTheme(next) => {
                            let mode = if next.is_dark() {
                                crate::rpc::SettingsAppearanceMode::Dark
                            } else {
                                crate::rpc::SettingsAppearanceMode::Light
                            };
                            let _ = appearance.select(mode);
                            let _ = theme.try_set(next);
                        }
                        AppCommand::ToggleTheme => {
                            let (saved_mode, ack, ready) = fields.live.with_untracked(|s| {
                                (s.settings_state.appearance_mode, s.appearance_seq, s.ready)
                            });
                            let (mode, seq) = appearance.toggle(
                                theme.get_untracked(),
                                saved_mode,
                                ack,
                                live_appearance && ready,
                            );
                            let mut edit = None;
                            sub_bridge.update_snapshot(|s| {
                                edit = Some(crate::state_wave4::edits::theme_intent(s, mode));
                            });
                            if let Some(edit) = edit {
                                sub_bridge.send_worker_command(AppCommand::SavePreferencesAt {
                                    seq,
                                    edit,
                                });
                            }
                        }
                        AppCommand::ToggleCanvas => {
                            show_canvas.update(|v| *v = !*v);
                        }
                        AppCommand::SetViewMode(mode) => {
                            let _ = view_mode.try_set(mode);
                        }
                        AppCommand::SetCapturePopover(mode) => {
                            let _ = capture_popover_mode.try_set(mode);
                            let _ = runtime_popover_open
                                .try_set(matches!(mode, CapturePopoverMode::RuntimeCapsule));
                        }
                        AppCommand::SelectBot(idx) => {
                            let snap = snapshot.get_untracked();
                            if let Some(bot) = snap.bots.get(idx) {
                                peek_state.update(RosterPeekState::on_row_click);
                                runtime_popover_open.set(false);
                                let _ = task_workspace.try_set(None);
                                let _ = wide.try_set(false);
                                let _ = right_route.try_set(RightPanelRoute::Overview);
                                let _ = selection
                                    .try_set(Some(RosterSelection::Bot(bot.workspace_id.clone())));
                            }
                        }
                        AppCommand::SelectWorkspace(ws_id) => {
                            peek_state.update(RosterPeekState::on_row_click);
                            runtime_popover_open.set(false);
                            let _ = task_workspace.try_set(None);
                            let _ = wide.try_set(false);
                            let _ = right_route.try_set(RightPanelRoute::Overview);
                            let _ = selection.try_set(Some(RosterSelection::Bot(ws_id)));
                        }
                        AppCommand::SelectGroup(gid) => {
                            peek_state.update(RosterPeekState::on_row_click);
                            runtime_popover_open.set(false);
                            let _ = task_workspace.try_set(None);
                            let _ = wide.try_set(false);
                            let _ = right_route.try_set(RightPanelRoute::Overview);
                            let _ = selection.try_set(Some(RosterSelection::Group(gid)));
                        }
                        AppCommand::ToggleSidebar => {
                            sidebar_open.update(|v| *v = !*v);
                        }
                        AppCommand::ToggleWorkPanel => {
                            if task_workspace.get_untracked().is_some() {
                                let _ = task_workspace.try_set(None);
                                let _ = wide.try_set(false);
                                let _ = inspector.selected.try_set(None);
                                let _ = work_panel_open.try_set(true);
                            } else {
                                let next = !work_panel_open.get_untracked();
                                if !next {
                                    let _ = task_workspace.try_set(None);
                                    let _ = wide.try_set(false);
                                }
                                let _ = work_panel_open.try_set(next);
                            }
                        }
                        AppCommand::SetWorkPanelOpen(open) => {
                            let _ = task_workspace.try_set(None);
                            if !open {
                                let _ = wide.try_set(false);
                            }
                            let _ = work_panel_open.try_set(open);
                        }
                        AppCommand::SetRightPanelRoute(route) => match route {
                            RightPanelRoute::TaskWorkspace { matter_id, run_id } => {
                                let _ = wide.try_set(false);
                                let _ = inspector.selected.try_set(None);
                                let _ = right_route
                                    .try_set(RightPanelRoute::MatterDetail(matter_id.clone()));
                                let _ =
                                    task_workspace.try_set(Some(TaskWorkspaceTarget::MatterRun {
                                        matter_id,
                                        route_key: run_id,
                                    }));
                                let _ = work_panel_open.try_set(true);
                            }
                            other => {
                                if let RightPanelRoute::Workbench(tab) = other {
                                    let _ = workbench_tab.try_set(tab);
                                }
                                let _ = task_workspace.try_set(None);
                                let _ = right_route.try_set(other);
                                let _ = work_panel_open.try_set(true);
                            }
                        },
                        AppCommand::OpenSettingsSection(sec) => {
                            let _ = bot_drawer_open.try_set(false);
                            let _ = usage_modal_open.try_set(false);
                            let _ = search_open.try_set(false);
                            let _ = onboarding_open.try_set(false);
                            let _ = automations_open.try_set(false);
                            let _ = capabilities_open.try_set(false);
                            let _ = settings_section.try_set(sec);
                            let _ = view_mode.try_set(ShellViewMode::SettingsCenter);
                        }
                        AppCommand::CloseSettings => {
                            sub_bridge.update_snapshot(
                                crate::state_wave4::edits::clear_abandoned_failures,
                            );
                            settings_continuity.on_close(sub_bridge.snapshot().edits.settled);
                            let _ = recording_shortcut.try_set(false);
                            let _ = view_mode.try_set(ShellViewMode::Main);
                        }
                        AppCommand::SetBotDrawerOpen(open) => {
                            if open {
                                let brain = super::surface_effects::capture()
                                    && std::env::var("PEER_NSH_CAPTURE_SUITE").is_ok_and(|v| {
                                        v.starts_with("r32-bot") || v == "r37-drawer-brain"
                                    });
                                let _ = bot_drawer_tab.try_set(if brain {
                                    BotDrawerTab::Brain
                                } else {
                                    BotDrawerTab::Overview
                                });
                            }
                            let _ = bot_drawer_open.try_set(open);
                        }
                        AppCommand::SetUsageModalOpen(open) => {
                            let _ = usage_modal_open.try_set(open);
                        }
                        AppCommand::SetSearchModalOpen(open) => {
                            let _ = search_open.try_set(open);
                        }
                        AppCommand::CloseGroupEditor(id) => {
                            if match group_editor_mode.get_untracked() {
                                Some(GroupEditorMode::Create) => id.is_none(),
                                Some(GroupEditorMode::Edit(group)) => {
                                    id.as_deref() == Some(&group.meta.id)
                                }
                                None => false,
                            } {
                                group_editor_mode.set(None);
                            }
                        }
                        AppCommand::StartCurrentConversation => {
                            if let Some(bot) =
                                active_bot(&sub_bridge.snapshot(), &selection.get_untracked())
                            {
                                sub_bridge.send_worker_command(AppCommand::NewBotConversation(
                                    bot.workspace_id.clone(),
                                ));
                            } else {
                                sub_bridge.update_snapshot(|s| {
                                    s.command_error = Some("请先选择机器人".into())
                                });
                            }
                        }
                        AppCommand::SetOnboardingModalOpen(open) => {
                            let _ = onboarding_open.try_set(open);
                        }
                        AppCommand::SetAutomationsOpen(open) => {
                            let _ = automations_open.try_set(open);
                        }
                        AppCommand::SetCapabilitiesOpen(open) => {
                            let _ = capabilities_open.try_set(open);
                        }
                        AppCommand::SetFdaGuideOpen(open) => {
                            let _ = fda_guide_open.try_set(open);
                        }
                        AppCommand::HandleDeepLink(raw_uri) => {
                            if let Ok(route) = parse_peer_deep_link(&raw_uri) {
                                match route {
                                    DeepLinkRoute::Bot { workspace_id } => {
                                        let _ = view_mode.try_set(ShellViewMode::Main);
                                        let _ = task_workspace.try_set(None);
                                        let _ = wide.try_set(false);
                                        let _ = right_route.try_set(RightPanelRoute::Overview);
                                        let _ = selection.try_set(Some(RosterSelection::Bot(
                                            workspace_id.clone(),
                                        )));
                                        sub_bridge.send_worker_command(
                                            AppCommand::RequestProjection(workspace_id.clone()),
                                        );
                                        sub_bridge.send_worker_command(
                                            AppCommand::RequestConversation {
                                                workspace_id,
                                                before: None,
                                            },
                                        );
                                    }
                                    DeepLinkRoute::Group { group_id } => {
                                        let _ = view_mode.try_set(ShellViewMode::Main);
                                        let _ = task_workspace.try_set(None);
                                        let _ = wide.try_set(false);
                                        let _ = right_route.try_set(RightPanelRoute::Overview);
                                        let _ = selection.try_set(Some(RosterSelection::Group(
                                            group_id.clone(),
                                        )));
                                        sub_bridge.send_worker_command(
                                            AppCommand::RequestGroupWindow {
                                                group_chat_id: group_id,
                                                before_cursor: None,
                                            },
                                        );
                                    }
                                    DeepLinkRoute::Matter {
                                        matter_id,
                                        workspace_id,
                                    } => {
                                        let _ = view_mode.try_set(ShellViewMode::Main);
                                        let _ = task_workspace.try_set(None);
                                        let _ = wide.try_set(false);
                                        if let Some(ws) = workspace_id {
                                            let _ =
                                                selection.try_set(Some(RosterSelection::Bot(ws)));
                                        }
                                        let _ = right_route
                                            .try_set(RightPanelRoute::MatterDetail(matter_id));
                                        let _ = work_panel_open.try_set(true);
                                    }
                                    DeepLinkRoute::Settings {
                                        section,
                                        locate_git,
                                    } => {
                                        let _ = settings_locate_git.try_set(locate_git);
                                        let _ = settings_section.try_set(section);
                                        let _ = view_mode.try_set(ShellViewMode::SettingsCenter);
                                    }
                                    DeepLinkRoute::OAuthCallback {
                                        code,
                                        state,
                                        session_id,
                                    } => {
                                        let resolved_session = session_id
                                            .or_else(|| {
                                                snapshot.with_untracked(|s| {
                                                    s.oauth_session
                                                        .as_ref()
                                                        .map(|o| o.session_id.clone())
                                                })
                                            })
                                            .or(state)
                                            .unwrap_or_else(|| "oauth-callback".to_owned());
                                        sub_bridge.send_worker_command(
                                            AppCommand::SubmitOAuthCode {
                                                session_id: resolved_session,
                                                code,
                                            },
                                        );
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
                if !alive.load(Ordering::SeqCst) {
                    return;
                }
                for notice in sub_bridge.drain_notices() {
                    notice_bus.push(notice);
                }
                let cur_qver = sub_bridge.worker_queues.version();
                if cur_qver != last_queue_ver {
                    last_queue_ver = cur_qver;
                    let _ = queue_tick.try_set(cur_qver);
                }
                let cur_ver = sub_bridge.snapshot_version();
                if first || cur_ver != last_snap_ver {
                    first = false;
                    last_snap_ver = cur_ver;
                    let latest = sub_bridge.presentation_snapshot();
                    batch(|| fields.publish(snapshot, latest));
                }
                if sub_bridge.snapshot_version() != last_snap_ver {
                    // Coalesce burst wakes arriving during this turn onto the next
                    // display frame without adding a blind 16ms sleep after idle.
                    let _ = nsh_core::element::next_frame().await;
                    continue;
                }
                notified.await;
            }
        });
    }

    let select_bot_bridge = bridge.clone();
    let select_group_bridge = bridge.clone();
    let subtask_bridge = bridge.clone();
    let menu_bridge = bridge.clone();
    let select_bot: Rc<dyn Fn(String)> = Rc::new(move |ws_id: String| {
        peek_state.update(RosterPeekState::on_row_click);
        context_menu.set(None);
        runtime_popover_open.set(false);
        show_canvas.set(false);
        task_workspace.set(None);
        wide.set(false);
        right_route.set(RightPanelRoute::Overview);
        selection.set(Some(RosterSelection::Bot(ws_id.clone())));
        select_bot_bridge.send_worker_command(AppCommand::RequestProjection(ws_id.clone()));
        select_bot_bridge.send_worker_command(AppCommand::RequestConversation {
            workspace_id: ws_id,
            before: None,
        });
    });
    let select_group: Rc<dyn Fn(String)> = Rc::new(move |gid: String| {
        peek_state.update(RosterPeekState::on_row_click);
        context_menu.set(None);
        runtime_popover_open.set(false);
        show_canvas.set(false);
        task_workspace.set(None);
        wide.set(false);
        right_route.set(RightPanelRoute::Overview);
        selection.set(Some(RosterSelection::Group(gid.clone())));
        select_group_bridge.send_worker_command(AppCommand::RequestGroupWindow {
            group_chat_id: gid,
            before_cursor: None,
        });
    });
    let open_bot = select_bot.clone();
    let open_group = select_group.clone();
    let navigate = Rc::new(move |back: bool| {
        let next = fields.roster.with_untracked(|s| {
            visits.borrow_mut().step(back, |row| match row {
                RosterSelection::Bot(id) => s.bots.iter().any(|b| &b.workspace_id == id),
                RosterSelection::Group(id) => s
                    .groups
                    .iter()
                    .any(|g| &g.meta.id == id && !g.meta.archived),
            })
        });
        match next {
            Some(RosterSelection::Bot(id)) => open_bot(id),
            Some(RosterSelection::Group(id)) => open_group(id),
            None => {}
        }
    });
    let backward = navigate.clone();
    let roster_callbacks = RosterCallbacks {
        on_select_bot: select_bot,
        on_select_group: select_group,
        on_select_subtask: Rc::new(move |ws_id: String, matter_id: Option<String>| {
            peek_state.update(RosterPeekState::on_row_click);
            context_menu.set(None);
            runtime_popover_open.set(false);
            show_canvas.set(false);
            task_workspace.set(None);
            wide.set(false);
            selection.set(Some(RosterSelection::Bot(ws_id.clone())));
            highlighted_matter_id.set(matter_id.clone());
            work_panel_open.set(true);
            if let Some(mid) = matter_id {
                right_route.set(RightPanelRoute::MatterDetail(mid.clone()));
                subtask_bridge.send_worker_command(AppCommand::LoadMatterDetail {
                    workspace_id: ws_id.clone(),
                    matter_id: mid,
                });
            }
            subtask_bridge.send_worker_command(AppCommand::RequestProjection(ws_id.clone()));
            subtask_bridge.send_worker_command(AppCommand::RequestConversation {
                workspace_id: ws_id,
                before: None,
            });
        }),
        on_select_worker: {
            let b_worker = bridge.clone();
            Rc::new(
                move |ws_id: String, worker: peer_contract::common::ActiveWorkerRow| {
                    peek_state.update(RosterPeekState::on_row_click);
                    context_menu.set(None);
                    runtime_popover_open.set(false);
                    show_canvas.set(false);
                    wide.set(false);
                    selection.set(Some(RosterSelection::Bot(ws_id.clone())));
                    work_panel_open.set(true);
                    if let Some(mid) = worker.matter_id.clone() {
                        let route_key =
                            super::runtime_fields::active_worker_route_key(&ws_id, &worker);
                        highlighted_matter_id.set(Some(mid.clone()));
                        right_route.set(RightPanelRoute::MatterDetail(mid.clone()));
                        task_workspace.set(Some(TaskWorkspaceTarget::MatterRun {
                            matter_id: mid.clone(),
                            route_key,
                        }));
                        b_worker.send_worker_command(AppCommand::LoadMatterDetail {
                            workspace_id: ws_id.clone(),
                            matter_id: mid,
                        });
                    } else {
                        highlighted_matter_id.set(None);
                        right_route.set(RightPanelRoute::Overview);
                        task_workspace.set(Some(TaskWorkspaceTarget::StandaloneWorker {
                            workspace_id: ws_id.clone(),
                            session_id: worker.session_id,
                            follow_up_epoch: worker.follow_up_epoch,
                            worker_conversation_id: worker.worker_conversation_id,
                            title: worker.title,
                            runtime_id: worker.runtime_id,
                            model_id: worker.model_id,
                            status: worker.status,
                        }));
                    }
                    b_worker.send_worker_command(AppCommand::RequestProjection(ws_id.clone()));
                    b_worker.send_worker_command(AppCommand::RequestConversation {
                        workspace_id: ws_id,
                        before: None,
                    });
                },
            )
        },
        on_pointer_down_item: Rc::new(move || {
            peek_state.update(RosterPeekState::on_pointer_down);
        }),
        on_hover_enter_item: Rc::new(move |roster_key: String, top: f32| {
            // Window pointer minus local pointer is the visible row origin,
            // including the scroll offset, even for nested pinned tiles.
            let mut st = peek_state.get_untracked();
            let follow = st.active_key().is_some();
            let generation = st.on_hover_enter(roster_key, now_epoch_ms());
            if follow {
                st.commit_if_current(generation);
                peek_anchor.set(top);
            }
            peek_state.set(st);
            if !follow {
                spawn(async move {
                    nsh_core::element::timer(Duration::from_millis(PEEK_OPEN_DELAY_MS)).await;
                    if let Some(mut latest) = peek_state.try_get()
                        && latest.commit_if_current(generation)
                    {
                        peek_anchor.set(top);
                        peek_state.set(latest);
                    }
                });
            }
        }),
        on_hover_leave_item: Rc::new(move || {
            peek_state.update(|st| st.on_hover_leave(now_epoch_ms()));
            schedule_peek_close(peek_state);
        }),
        on_open_context_menu: Rc::new(move |req: ContextMenuRequest| {
            use super::native_menu::{self, Anchor};
            let Some(model) = snapshot.with_untracked(|s| {
                pin_order.with_untracked(|order| RosterTarget::resolve(&req, s, order))
            }) else {
                return;
            };
            let target = req.roster_key.clone();
            let position = req.position;
            let request = req.clone();
            let bridge_act = menu_bridge.clone();
            let initial = model.clone();
            let items = model.items(Rc::new(move |act| {
                if context_menu.get_untracked().as_ref() != Some(&req) {
                    return;
                }
                let Some(current) = snapshot.with_untracked(|s| {
                    pin_order.with_untracked(|order| RosterTarget::resolve(&req, s, order))
                }) else {
                    return;
                };
                if current != initial {
                    return;
                }
                let is_global = current.input.global;
                let pin_index_opt = current.input.pinned.then_some(current.input.pin_index);
                let visible_clone = current.pins;
                let req_id = &req.id;
                let req_key = &req.roster_key;
                match act {
                    RosterMenuActionId::NewChat => {
                        if req.kind == RosterEntryKind::Bot {
                            bridge_act.send_worker_command(AppCommand::NewBotConversation(
                                req_id.clone(),
                            ));
                        } else {
                            bridge_act.send_worker_command(AppCommand::NewGroupConversation {
                                group_chat_id: req_id.clone(),
                                operation_id: next_op_id("grp-topic"),
                            });
                        }
                    }
                    RosterMenuActionId::TogglePin => {
                        if is_global {
                            bridge_act.send_worker_command(AppCommand::TogglePin(req_key.clone()));
                        } else {
                            let mut pins = pin_order.get_untracked();
                            {
                                if let Some(pos) = pins.iter().position(|k| k == req_key) {
                                    pins.remove(pos);
                                } else {
                                    pins.push(req_key.clone());
                                }
                            }
                            bridge_act.send_worker_command(AppCommand::SavePins(pins));
                        }
                    }
                    RosterMenuActionId::MoveEarlier => {
                        if let Some(idx) = pin_index_opt
                            && idx > 0
                        {
                            let before = visible_clone.get(idx - 1).map(String::as_str);
                            if !is_global {
                                bridge_act.send_worker_command(AppCommand::SavePins(move_pin(
                                    &visible_clone,
                                    req_key,
                                    before,
                                )));
                            }
                        }
                    }
                    RosterMenuActionId::MoveLater => {
                        if let Some(idx) = pin_index_opt
                            && idx + 1 < visible_clone.len()
                        {
                            let before = visible_clone.get(idx + 2).map(String::as_str);
                            if !is_global {
                                bridge_act.send_worker_command(AppCommand::SavePins(move_pin(
                                    &visible_clone,
                                    req_key,
                                    before,
                                )));
                            }
                        }
                    }
                    RosterMenuActionId::EditGroup => {
                        if let Some(g) = snapshot.with_untracked(|s| {
                            s.groups.iter().find(|g| g.meta.id == *req_id).cloned()
                        }) {
                            group_editor_mode.set(Some(GroupEditorMode::Edit(Box::new(g))));
                        }
                    }
                    RosterMenuActionId::Archive => {
                        if let Some(g) = snapshot.with_untracked(|s| {
                            s.groups.iter().find(|g| g.meta.id == *req_id).cloned()
                        }) {
                            bridge_act.send_worker_command(AppCommand::ArchiveGroupChat {
                                group_chat_id: g.meta.id.clone(),
                                operation_id: next_op_id("grp-arc"),
                                expected_revision: g.meta.revision,
                            });
                        }
                    }
                    RosterMenuActionId::Settings => {
                        if req.kind == RosterEntryKind::Bot {
                            selection.set(Some(RosterSelection::Bot(req_id.clone())));
                            bot_drawer_tab.set(BotDrawerTab::Overview);
                            bot_drawer_open.set(true);
                        }
                    }
                    RosterMenuActionId::Brain => {
                        if req.kind == RosterEntryKind::Bot {
                            selection.set(Some(RosterSelection::Bot(req_id.clone())));
                            bot_drawer_tab.set(BotDrawerTab::Brain);
                            bot_drawer_open.set(true);
                        }
                    }
                    RosterMenuActionId::MarkRead => {
                        bridge_act.send_worker_command(AppCommand::MarkBotRead(req_id.clone()))
                    }
                    RosterMenuActionId::CopyPath | RosterMenuActionId::OpenFolder => {
                        if let Some(bot) = snapshot.with_untracked(|s| {
                            s.bots.iter().find(|b| b.workspace_id == *req_id).cloned()
                        }) && !bot.path.trim().is_empty()
                        {
                            if act == RosterMenuActionId::CopyPath {
                                super::action_feedback::copy(bridge_act.clone(), bot.path);
                            } else if reveal_in_file_manager(&bot.path).is_err() {
                                super::action_feedback::notice(
                                    &bridge_act,
                                    "无法定位项目目录",
                                    "Cannot reveal project folder",
                                );
                            }
                        }
                    }
                    RosterMenuActionId::Delete if !is_global => {
                        bridge_act.send_worker_command(AppCommand::DeleteBot(req_id.clone()));
                    }
                    _ => {}
                }
            }));
            if native_menu::show(
                airspace,
                target,
                Anchor::Point(position),
                items,
                move || {
                    context_menu.try_set(None);
                    if let Some(mut state) = peek_state.try_get() {
                        state.on_menu_close();
                        peek_state.try_set(state);
                    }
                },
            ) {
                peek_state.update(RosterPeekState::on_menu_open);
                context_menu.set(Some(request));
            }
        }),
        on_toggle_sidebar: Rc::new(move || {
            peek_state.update(RosterPeekState::on_window_resize_or_blur);
            sidebar_open.update(|v| *v = !*v);
        }),
        on_new_bot: Rc::new(move || {
            peek_state.update(RosterPeekState::clear_peek);
            context_menu.set(None);
            onboarding_open.set(true);
        }),
        on_new_group: Rc::new(move || {
            peek_state.update(RosterPeekState::clear_peek);
            context_menu.set(None);
            group_editor_mode.set(Some(GroupEditorMode::Create));
        }),
        on_nav_back: Rc::new(move || backward(true)),
        on_nav_forward: Rc::new(move || navigate(false)),
        on_open_settings: {
            let b = bridge.clone();
            Rc::new(move || {
                peek_state.update(RosterPeekState::clear_peek);
                context_menu.set(None);
                view_mode.set(ShellViewMode::SettingsCenter);
                b.send_worker_command(AppCommand::HydrateWave4Domains);
            })
        },
        on_open_usage: {
            let b = bridge.clone();
            Rc::new(move || {
                peek_state.update(RosterPeekState::clear_peek);
                context_menu.set(None);
                usage_modal_open.set(true);
                b.send_worker_command(AppCommand::HydrateWave4Domains);
            })
        },
        on_open_remote: {
            let b = bridge.clone();
            Rc::new(move || {
                peek_state.update(RosterPeekState::clear_peek);
                context_menu.set(None);
                settings_section.set(SettingsSection::Remote);
                view_mode.set(ShellViewMode::SettingsCenter);
                b.send_worker_command(AppCommand::HydrateWave4Domains);
            })
        },
        on_open_updates: {
            let b = bridge.clone();
            Rc::new(move || {
                peek_state.update(RosterPeekState::clear_peek);
                context_menu.set(None);
                settings_section.set(SettingsSection::Updates);
                view_mode.set(ShellViewMode::SettingsCenter);
                b.send_worker_command(AppCommand::HydrateWave4Domains);
            })
        },
    };

    let ambient = super::ambient::Ambient::new(snapshot.with_untracked(|s| {
        (
            s.settings_state.chat_ambient_style,
            s.settings_state.chat_ambient_flow,
        )
    }));
    provide_context(ambient);
    let glass_opacity = signal(snapshot.with_untracked(|s| s.settings_state.glass_opacity));
    effect(move || {
        if view_mode.get() != ShellViewMode::SettingsCenter {
            ambient.prefs.set(fields.live.with(|s| {
                (
                    s.settings_state.chat_ambient_style,
                    s.settings_state.chat_ambient_flow,
                )
            }));
            glass_opacity.set(fields.live.with(|s| s.settings_state.glass_opacity));
        }
    });
    let center_bridge = bridge.clone();
    let right_bridge = bridge.clone();

    let editor_bridge = bridge.clone();
    let boot = super::startup::Startup::new(snapshot);
    let boot_overlay = boot.overlay(theme, snapshot, bridge.clone());
    // Blocking panels own Escape and focus restoration in their native dialog.
    // A window-level shortcut here would close the drawer under a nested picker.
    // The conversation overlays unmount in Settings. Keep the data reads owned by the shell.
    let refresh = bridge.clone();
    effect(move || {
        if view_mode.get() == ShellViewMode::SettingsCenter {
            let section = settings_section.get();
            if section == SettingsSection::Instructions
                && let Some(ws) = snapshot.with_untracked(|s| {
                    s.bots
                        .iter()
                        .find(|b| b.is_global())
                        .map(|b| b.workspace_id.clone())
                })
            {
                refresh.send_worker_command(AppCommand::LoadBotMemory(ws))
            }
            refresh.send_worker_command(AppCommand::RefreshSettingsIfStale);
        }
    });
    let settings_bridge = bridge.clone();
    let overlays_bridge = bridge.clone();
    let quota_bridge = bridge.clone();
    #[cfg(target_os = "macos")]
    let configure_main = std::cell::Cell::new(props.subscribe_bridge && !embedded);
    let wave4_signals = Wave4OverlaySignals {
        drawer_motion,
        search_motion,
        view_mode,
        settings_section,
        settings_locate_git,
        bot_drawer_open,
        bot_drawer_tab,
        usage_modal_open,
        search_modal_open: search_open,
        onboarding_open,
        automations_open,
        capabilities_open,
        capabilities_tab,
    };

    view()
        .flex_1()
        .flex_col()
        .bg(move || {
            let base = crate::ui::surface_effects::shell_color(theme.get(), glass_opacity.get());
            if !boot.ready.get()
                && crate::ui::surface_effects::SurfaceEffectPolicy::current(theme.get()).alpha()
                    < 1.
            {
                if super::surface_effects::capture()
                    && std::env::var("PEER_NSH_CAPTURE_SUITE").as_deref()
                        == Ok("startup-glass-probe")
                {
                    base
                } else {
                    base.opacity(0.)
                }
            } else {
                base
            }
        })
        .child(when(
            move || !boot.ready.get(),
            move || {
                if super::surface_effects::capture()
                    && std::env::var("PEER_NSH_CAPTURE_SUITE").as_deref()
                        == Ok("startup-glass-texture")
                {
                    let p = theme.get().palette();
                    let tone =
                        |ink: nsh_core::color::Hsla| p.chrome_canvas.blend(ink.opacity(0.28));
                    return view()
                        .absolute()
                        .inset_0()
                        .flex_row()
                        .children((0..64).map(|i| {
                            let (from, to) = if i % 2 == 0 {
                                (p.state_success, p.state_info)
                            } else {
                                (p.state_danger, p.state_warn)
                            };
                            view()
                                .flex_1()
                                .h_full()
                                .bg_linear_to_b()
                                .gradient_from(tone(from))
                                .gradient_to(tone(to))
                        }))
                        .into_element();
                }
                view().absolute().into_element()
            },
        ))
        .child(when(
            move || boot.ready.get(),
            move || super::surface_effects::window_glass(theme).into_element(),
        ))
        .label("Peer Agent")
        .on_mouse_move(move |_: &MouseEvent| ambient.wake())
        .on_mouse_up(move |_: &MouseEvent| ambient.wake())
        .on_layout(move |b: &nsh_core::Bounds<nsh_core::Points>| {
            #[cfg(target_os = "macos")]
            if configure_main.replace(false) {
                drop(nsh_core::element::run_on_main_thread(
                    crate::platform::configure_main_color_space,
                ));
            }
            columns.window.set(b.size.width.0);
        })
        .on_key_down(move |ev: &KeyEvent| {
            ambient.wake();
            if boot.skip() || !boot.ready.get_untracked() {
                return;
            }
            // Suspend shell shortcut interception while recording custom shortcuts.
            if recording_shortcut.get_untracked() {
                return;
            }
            // The native menu owns the saved accelerators and exact modifiers.
            if ev.is_composing {
                return;
            }
            // A raw root event may also reach NSH's back dispatcher. Let the
            // top dialog consume it once, without dismissing its parent here.
            if ev.key.as_str() == "Escape"
                && !ev.default_prevented
                && !airspace.has_overlay_other_than(&[OVERLAY_FIRST_RUN_ONBOARDING, OVERLAY_SETTINGS_CENTER])
            {
                if view_mode.get_untracked() == ShellViewMode::Onboarding {
                    let (reentry, return_mode) = snapshot
                        .with_untracked(|s| (s.onboarding_reentry, s.onboarding_return_mode));
                    if reentry {
                        view_mode.set(return_mode);
                    } else {
                        view_mode.set(ShellViewMode::Main);
                        crate::state::RuntimeBridge::global()
                            .send_worker_command(AppCommand::CompleteOnboarding);
                    }
                    return;
                }
                if scrubber_lens.active() {
                    scrubber_lens.dismiss();
                } else if notice_bus.current().with_untracked(Option::is_some) {
                    notice_bus.clear();
                } else if wide.get_untracked() {
                    wide.set(false);
                } else if task_workspace.get_untracked().is_some() {
                    task_workspace.set(None);
                }
            }
        })
        .on_mouse_up(move |_: &nsh_core::MouseEvent| {
            scrubber_lens.mouse_up();
        })
        // Lifetime-persistent steady-state three-pane shell: once `boot.ready` flips
        // true, the outer three-pane skeleton, left roster glass column, center paper
        // card carrier, and right panel container mount strictly once. Bot switches,
        // background matter updates, decisions, approvals, and resizes never tear them down.
        .child(when(
            move || boot.ready.get(),
            move || nsh_core::element::untracked(|| {
                super::runtime_fields::SHELL_FRAME_MOUNT_COUNT
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                #[cfg(test)]
                if let Some(probe) = use_context::<super::runtime_fields::MountProbe>() {
                    probe
                        .shell_mounts
                        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
                let takeover = computed(move || {
                    inspector.selected.get().is_none()
                        && task_workspace.get().is_some()
                        && work_panel_open.get()
                });
                let is_main = computed(move || {
                    view_mode.get() == ShellViewMode::Main && !settings_motion.mounted.get()
                });
                let center_bridge_shell = center_bridge.clone();
                let center_link = local_link.clone();
                let panel_bridge_shell = right_bridge.clone();

                let left_pane = view()
                    .test_id("left-roster-shell")
                    .flex_row()
                    .min_h_0()
                    .style_with(move |s| {
                        if sidebar_motion.mounted.get() {
                            s
                        } else {
                            s.hidden()
                        }
                    })
                    .child(sidebar_motion.bind(workspace_roster(
                        theme,
                        fields.roster,
                        selection,
                        pin_order,
                        expanded_subtasks,
                        groups_expanded,
                        search_open,
                        roster_callbacks.clone(),
                    )))
                    .child(super::columns::handle(columns, theme, true));

                // Only an explicit topic change replaces a group editor. History
                // publication and a draft receipt for another page cannot do so.
                let topics=center_bridge_shell.clone();
                let topic_epoch=computed(move ||fields.live.with(|s|s.draft_epoch));
                let active_topic=computed(move ||{
                    let _=topic_epoch.get();
                    if let Some(RosterSelection::Group(id))=selection.get(){
                        topics.drafts.lock().ok().map(|book|book.group(&id))
                    }else{None}
                });
                let center_pane = view()
                    .test_id("center-paper-shell")
                    .relative()
                    .overflow_hidden()
                    .flex_1()
                    .min_w_0()
                    .flex_col()
                    .bg_linear_to_b()
                    .gradient_from(move || theme.get().palette().paper_sheet)
                    .gradient_to(move || super::theme::stage(theme.get()))
                    .style_with(move |s| {
                        if wide.get() || takeover.get() {
                            s.hidden()
                        } else {
                            s
                        }
                    })
                    .child(dynamic(move || {
                        if drawer_motion.mounted.get() {
                            snapshot.with_untracked(|_| {});
                        } else {
                            snapshot.with(|_| {});
                        }
                        let _ = active_topic.get();
                        let _ = selection.get();
                        center_paper_card(
                            center_link.clone(),
                            theme,
                            snapshot,
                            selection,
                            sidebar_open,
                            work_panel_open,
                            right_route,
                            task_workspace,
                            workbench_tab,
                            highlighted_matter_id,
                            show_canvas,
                            runtime_popover_open,
                            capture_popover_mode,
                            group_editor_mode,
                            airspace,
                            web_ref,
                            bot_drawer_open,
                            bot_drawer_tab,
                            capabilities_open,
                            center_bridge_shell.clone(),
                        )
                    }));

                let right_pane = view()
                    .test_id("right-panel-shell")
                    .flex_row()
                    .min_h_0()
                    .style_with(move |s| {
                        if !panel_motion.mounted.get() {
                            s.hidden()
                        } else if wide.get() || takeover.get() {
                            s.flex_1().min_w_0().w_full()
                        } else {
                            s.flex_shrink_0()
                        }
                    })
                    .child(super::columns::handle(columns, theme, false).style_with(
                        move |s| {
                            if wide.get() || takeover.get() {
                                s.hidden()
                            } else {
                                s
                            }
                        },
                    ))
                    .child(
                        panel_motion
                            .bind(view())
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .flex_row()
                            .bind_translate_x(&canvas_offset)
                            .child(dynamic(move || {
                                let snap = if drawer_motion.mounted.get() {
                                    let _ = display_locale.get();
                                    snapshot.get_untracked()
                                } else {
                                    snapshot.get()
                                };
                                let locale = Locale::from_code(&snap.locale);
                                let sel = selection.get();
                                let active_ws_id = link_workspace(&snap, &sel)
                                    .map(|b| b.workspace_id.clone())
                                    .unwrap_or_default();
                                if inspector.selected.get().is_some() {
                                    return super::conversation::quiet_rail::panel(
                                        theme,
                                        UiStrings::for_locale(locale),
                                        inspector,
                                        active_ws_id,
                                        fields.live,
                                    );
                                }
                                let active_ws_path = snap
                                    .bots
                                    .iter()
                                    .find(|b| b.workspace_id == active_ws_id)
                                    .map(|b| b.path.clone())
                                    .unwrap_or_default();
                                let active_projection = link_workspace(&snap,&sel)
                                    .and_then(|b| snap.projections.get(&b.workspace_id).cloned());
                                right_panel_host(
                                    theme,
                                    locale,
                                    &snap,
                                    &active_ws_id,
                                    &active_ws_path,
                                    active_projection,
                                    snapshot,
                                    right_route,
                                    task_workspace,
                                    workbench_tab,
                                    workbench_doc_mode,
                                    workbench_diff_mode,
                                    highlighted_matter_id,
                                    work_expansion,
                                    work_panel_open,
                                    automations_open,
                                    capabilities_open,
                                    airspace,
                                    panel_bridge_shell.clone(),
                                )
                            })),
                    );

                let root_row = view()
                    .test_id("three-pane-shell")
                    .flex_1()
                    .flex_row()
                    .min_h_0()
                    .child(left_pane)
                    .child(
                        view()
                            .flex_1()
                            .min_w_0()
                            .flex_row()
                            .child(center_pane)
                            .child(right_pane),
                    );

                // Floating `RosterPeekCard` overlay (only mounted when state machine permits & menu closed).
                let peek_overlay = when(
                    move || peek_motion.mounted.get(),
                    move || {
                        let st = peek_key.get();
                        let snap_cur = fields.roster.get();
                        let Some(key) = st.as_deref() else {
                            return view().into_element();
                        };
                        let Some(bot) = snap_cur.bots.iter().find(|b| b.roster_key() == key) else {
                            return view().into_element();
                        };
                        let strings = UiStrings::for_locale(Locale::from_code(&snap_cur.locale));
                        peek_plane(
                            peek_motion.bind(roster_peek_card(
                                theme,
                                strings,
                                bot,
                                snap_cur
                                    .custom_avatars
                                    .get(&bot.workspace_id)
                                    .map(String::as_str),
                                move || peek_state.update(RosterPeekState::on_card_enter),
                                move || {
                                    peek_state.update(|s| s.on_card_leave(now_epoch_ms()));
                                    schedule_peek_close(peek_state);
                                },
                            )),
                            peek_position,
                            columns,
                        )
                        .into_element()
                    },
                );

                // Floating `GroupEditorModal` overlay (2–6 Bot group creation & editing).
                let editor_bridge_inner = editor_bridge.clone();
                let group_editor_overlay = when(
                    move || editor_motion.mounted.get(),
                    move || {
                        let Some(mode) = retained_editor.get() else {
                            return view().into_element();
                        };
                        let snap_cur = snapshot.get();
                        let strings = UiStrings::for_locale(Locale::from_code(&snap_cur.locale));
                        let b_create = editor_bridge_inner.clone();
                        let b_update = editor_bridge_inner.clone();
                        let b_archive = editor_bridge_inner.clone();
                        group_editor_modal(
                            editor_motion,
                            theme,
                            strings,
                            mode,
                            snap_cur.bots.clone(),
                            (*snap_cur.custom_avatars).clone(),
                            GroupEditorCallbacks {
                                on_create: Rc::new(move |sub: GroupEditorSubmit| {
                                    b_create.send_worker_command(AppCommand::CreateGroupChat {
                                        operation_id: next_op_id("grp-create"),
                                        title: sub.title,
                                        description: sub.description,
                                        member_bot_ids: sub.member_bot_ids,
                                        coordinator_bot_id: sub.coordinator_bot_id,
                                    });
                                }),
                                on_update: Rc::new(
                                    move |gid: String, rev: u64, sub: GroupEditorSubmit| {
                                        b_update.send_worker_command(AppCommand::UpdateGroupChat {
                                            group_chat_id: gid,
                                            operation_id: next_op_id("grp-upd"),
                                            expected_revision: rev,
                                            title: sub.title,
                                            description: sub.description,
                                            member_bot_ids: sub.member_bot_ids,
                                            coordinator_bot_id: sub.coordinator_bot_id,
                                        });
                                    },
                                ),
                                on_archive: Rc::new(move |gid: String, rev: u64| {
                                    b_archive.send_worker_command(AppCommand::ArchiveGroupChat {
                                        group_chat_id: gid,
                                        operation_id: next_op_id("grp-arc"),
                                        expected_revision: rev,
                                    });
                                }),
                                on_close: Rc::new(move || group_editor_mode.set(None)),
                            },
                        )
                    },
                );

                // Deterministic TrayPopover visual QA overlay.
                let tray_bridge = overlays_bridge.clone();
                let tray_popover_overlay = when(
                    move || capture_popover_mode.get() == CapturePopoverMode::TrayPopover,
                    move || {
                        let snap_cur = fields.roster.get();
                        let tray_snap = project_tray_snapshot(&snap_cur);
                        let tray_mode = resolve_tray_icon_mode(
                            tray_snap.needs_you_count,
                            tray_snap.working_count,
                            false,
                            false,
                        );
                        let b_act = tray_bridge.clone();
                        overlay()
                            .w_full()
                            .h_full()
                            .child(
                                view()
                                    .absolute()
                                    .top(px(54.0))
                                    .right(px(16.0))
                                    .when(
                                        std::env::var("PEER_NSH_CAPTURE_SUITE").as_deref()
                                            == Ok("r32-tray"),
                                        |v| v.p(px(14.)).bg(theme.get().palette().state_warn),
                                    )
                                    .child(tray_popover_card(
                                        theme,
                                        &tray_snap,
                                        tray_mode,
                                        Rc::new(move |act: TrayAction| match act {
                                            TrayAction::OpenBot {
                                                workspace_id,
                                                matter_id,
                                            } => {
                                                capture_popover_mode.set(CapturePopoverMode::None);
                                                task_workspace.set(None);
                                                wide.set(false);
                                                selection
                                                    .set(Some(RosterSelection::Bot(workspace_id)));
                                                if let Some(mid) = matter_id {
                                                    right_route
                                                        .set(RightPanelRoute::MatterDetail(mid));
                                                    work_panel_open.set(true);
                                                }
                                            }
                                            TrayAction::OpenSettings => {
                                                capture_popover_mode.set(CapturePopoverMode::None);
                                                view_mode.set(ShellViewMode::SettingsCenter);
                                            }
                                            TrayAction::OpenUpdates => {
                                                capture_popover_mode.set(CapturePopoverMode::None);
                                                settings_section.set(SettingsSection::Updates);
                                                view_mode.set(ShellViewMode::SettingsCenter);
                                            }
                                            TrayAction::CheckUpdates => {
                                                b_act.send_worker_command(
                                                    AppCommand::CheckForUpdates,
                                                );
                                            }
                                            TrayAction::OpenUsage => {
                                                capture_popover_mode.set(CapturePopoverMode::None);
                                                usage_modal_open.set(true);
                                            }
                                            TrayAction::OpenAutomations => {
                                                capture_popover_mode.set(CapturePopoverMode::None);
                                                automations_open.set(true);
                                            }
                                            TrayAction::ToggleAutomations(paused) => {
                                                b_act.send_worker_command(
                                                    AppCommand::ToggleAllAutomations(paused),
                                                );
                                            }
                                            TrayAction::NewConversation => {
                                                capture_popover_mode.set(CapturePopoverMode::None);
                                                b_act.send_ui_command(
                                                    AppCommand::StartCurrentConversation,
                                                );
                                            }
                                            TrayAction::OpenMain | TrayAction::Dismiss => {
                                                capture_popover_mode.set(CapturePopoverMode::None);
                                            }
                                            TrayAction::Quit => {
                                                capture_popover_mode.set(CapturePopoverMode::None);
                                            }
                                        }),
                                    )),
                            )
                            .into_element()
                    },
                );

                let settings_bridge_layer = settings_bridge.clone();
                let onboarding_bridge_layer = settings_bridge.clone();
                let preview_bridge_layer = right_bridge.clone();
                let main_shell = view()
                    .flex_1()
                    .flex_col()
                    .min_h_0()
                    .style_with(move |s| if is_main.get() { s } else { s.hidden() })
                    .child(root_row)
                    .child(peek_overlay)
                    .child(group_editor_overlay)
                    .child(tray_popover_overlay)
                    .child(wave4_overlays_layer(
                        theme,
                        snapshot,
                        selection,
                        right_route,
                        work_panel_open,
                        wave4_signals,
                        overlays_bridge.clone(),
                    ));

                let settings_layer = when(
                    move || {
                        settings_motion.mounted.get()
                            || view_mode.get() == ShellViewMode::SettingsCenter
                    },
                    move || {
                        let settings_bridge_layer = settings_bridge_layer.clone();
                        view()
                            .absolute()
                            .inset_0()
                            .flex_col()
                            .child(dynamic(move || {
                                let _ = display_locale.get();
                                let _ = display_profile.get();
                                let cbs = build_settings_center_callbacks(
                                    theme,
                                    snapshot,
                                    view_mode,
                                    work_panel_open,
                                    work_expansion.history,
                                    settings_bridge_layer.clone(),
                                );
                                // Only a locale or profile switch may replace the editor owner.
                                // Palette reads in descendant constructors must not subscribe it.
                                nsh_core::element::untracked(||settings_motion.bind(settings_center_view(
                                    theme,
                                    glass_opacity,
                                    snapshot,
                                    settings_section,
                                    settings_locate_git,
                                    recording_shortcut,
                                    airspace,
                                    webview_available_override,
                                    cbs,
                                )))
                            }))
                            .into_element()
                    },
                );

                let alt_mode_layer = when(
                    move || {
                        matches!(
                            view_mode.get(),
                            ShellViewMode::Showcase | ShellViewMode::ResourceWindowPreview
                        )
                    },
                    move || {
                        let cur_mode = view_mode.get();
                        if cur_mode == ShellViewMode::Showcase {
                            return view()
                                .absolute()
                                .inset_0()
                                .flex_col()
                                .child(showcase_view(theme))
                                .into_element();
                        }
                        let snap = fields.live.get();
                        let locale = Locale::from_code(&snap.locale);
                        let fallback_ws_id = snap
                            .workbench_workspaces
                            .keys()
                            .next()
                            .cloned()
                            .unwrap_or_else(|| "ws-global".to_owned());
                        let instance = snap
                            .resource_windows
                            .windows
                            .first()
                            .cloned()
                            .unwrap_or_else(|| {
                                let mut mgr =
                                    crate::ui::resource_window::ResourceWindowManager::default();
                                mgr.open_window(
                                    fallback_ws_id.clone(),
                                    "Diff · diff_view.rs",
                                    ResourceWindowTab {
                                        id: "tab-preview-diff".to_owned(),
                                        title: "diff_view.rs · 对比".to_owned(),
                                        kind: WorkbenchTabId::Documents,
                                        file_path: Some(
                                            "apps/desktop-nsh/src/ui/workbench/diff_view.rs"
                                                .to_owned(),
                                        ),
                                        matter_id: None,
                                    },
                                );
                                mgr.windows
                                    .into_iter()
                                    .next()
                                    .unwrap_or(ResourceWindowInstance {
                                        window_id: "resource-window-preview".to_owned(),
                                        workspace_id: fallback_ws_id.clone(),
                                        title: "Diff".to_owned(),
                                        tabs: Vec::new(),
                                        active_tab_id: String::new(),
                                        history: Default::default(),
                                        open: true,
                                        focused: true,
                                    })
                            });
                        let ws_state = snap
                            .workbench_workspaces
                            .get(&instance.workspace_id)
                            .cloned()
                            .unwrap_or_else(|| WorkbenchWorkspaceState {
                                workspace_root: instance.workspace_id.clone(),
                                ..WorkbenchWorkspaceState::default()
                            });
                        let initial_feedback =
                            ws_state
                                .active_document
                                .as_ref()
                                .map(|doc| ActiveSelectionDraft {
                                    file_path: doc.path.clone(),
                                    start_line: 14,
                                    end_line: 21,
                                    excerpt:
                                        "const VIRTUAL_OVERSCAN_ROWS: usize = 6; // O(1) bounded windowing"
                                            .to_owned(),
                                    source_label: "对比".to_owned(),
                                });
                        let win_id = instance.window_id.clone();
                        let ws_for_cb = instance.workspace_id.clone();
                        let b_act = preview_bridge_layer.clone();
                        let b_cls = preview_bridge_layer.clone();
                        let b_new = preview_bridge_layer.clone();
                        let b_back = preview_bridge_layer.clone();
                        let b_fwd = preview_bridge_layer.clone();
                        let b_tog = preview_bridge_layer.clone();
                        let wid_a = win_id.clone();
                        let wid_c = win_id.clone();
                        let wid_n = win_id.clone();
                        let wid_b = win_id.clone();
                        let wid_f = win_id.clone();
                        let wb_cbs = build_workbench_callbacks(
                            preview_bridge_layer.clone(),
                            ws_for_cb,
                            Some(snapshot),
                        );
                        view()
                            .absolute()
                            .inset_0()
                            .flex_col()
                            .child(native_resource_window_surface(
                                theme,
                                locale,
                                &instance,
                                &ws_state,
                                DocumentViewMode::Diff,
                                default_diff.get_untracked(),
                                initial_feedback,
                                airspace,
                                ResourceWindowCallbacks {
                                    on_activate_tab: Rc::new(move |tab_id| {
                                        b_act.send_worker_command(
                                            AppCommand::ActivateResourceWindowTab {
                                                window_id: wid_a.clone(),
                                                tab_id,
                                            },
                                        );
                                    }),
                                    on_close_tab: Rc::new(move |tab_id| {
                                        b_cls.send_worker_command(
                                            AppCommand::CloseResourceWindowTab {
                                                window_id: wid_c.clone(),
                                                tab_id,
                                            },
                                        );
                                    }),
                                    on_new_tab: Rc::new(move || {
                                        b_new.send_worker_command(
                                            AppCommand::AddResourceWindowTab {
                                                window_id: wid_n.clone(),
                                                tab: ResourceWindowTab {
                                                    id: next_op_id("tab"),
                                                    title: "工作区文件".to_owned(),
                                                    kind: WorkbenchTabId::Files,
                                                    file_path: None,
                                                    matter_id: None,
                                                },
                                            },
                                        );
                                    }),
                                    on_back: Rc::new(move || {
                                        b_back.send_worker_command(
                                            AppCommand::NavigateResourceWindowBack(wid_b.clone()),
                                        );
                                    }),
                                    on_forward: Rc::new(move || {
                                        b_fwd.send_worker_command(
                                            AppCommand::NavigateResourceWindowForward(
                                                wid_f.clone(),
                                            ),
                                        );
                                    }),
                                    on_toggle_theme: Rc::new(move || {
                                        b_tog.send_ui_command(AppCommand::ToggleTheme);
                                    }),
                                    workbench: wb_cbs,
                                },
                            ))
                            .into_element()
                    },
                );

                let onboarding_layer = when(
                    move || view_mode.get() == ShellViewMode::Onboarding,
                    move || {
                        let ob_bridge = onboarding_bridge_layer.clone();
                        view()
                            .absolute()
                            .inset_0()
                            .flex_col()
                            .child(dynamic(move || {
                                let _ = display_locale.get();
                                let cbs = super::shell_wave4::build_onboarding_view_callbacks(
                                    snapshot,
                                    view_mode,
                                    settings_section,
                                    ob_bridge.clone(),
                                );
                                super::onboarding::onboarding_view(theme, snapshot, cbs)
                            }))
                            .into_element()
                    },
                );

                view()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .flex_col()
                    .child(main_shell)
                    .child(settings_layer)
                    .child(onboarding_layer)
                    .child(alt_mode_layer)
                    .into_element()
            }),
        ))
        .child(super::shell_wave4::usage_overlay(
            theme,
            snapshot,
            fields.live,
            wave4_signals,
            quota_bridge,
        ))
        .child(super::checkout::overlay(theme, fields, checkout))
        .child(super::shell_wave4::bot_drawer_layer(
            theme,
            snapshot,
            selection,
            wave4_signals,
            airspace,
            bridge.clone(),
        ))
        .child(
            capture_guide
                .absolute()
                .inset_0()
                .pointer_events(PointerEvents::BoxNone),
        )
        .child(
            view()
                .absolute()
                .top(px(56.0))
                .right(px(20.0))
                .pointer_events(PointerEvents::BoxNone)
                .child(super::controls::peer_feedback_toast(
                    theme,
                    notice_bus,
                    snapshot.with_untracked(|s| s.locale.starts_with("zh")),
                    None,
                )),
        )
        .child(boot_overlay)
}

/// Strip raw internal RPC method names or `TIMEOUT` codes if any caller still
/// passes a diagnostic string into `command_error` / `chat_error` (r45f Fix 12).
fn sanitize_center_notice_copy(raw: &str, zh: bool) -> String {
    let trimmed = raw.trim();
    let has_rpc_jargon = trimmed.contains("project.bot.")
        || trimmed.contains("project.matter.")
        || trimmed.contains("classic.")
        || trimmed.contains("TIMEOUT")
        || trimmed.contains("DISCONNECTED");
    if !has_rpc_jargon {
        return trimmed.to_owned();
    }
    if let Some((prefix, _)) = trimmed.split_once('（').or_else(|| trimmed.split_once('(')) {
        let clean = prefix.trim();
        if !clean.is_empty() {
            return if zh {
                format!("{clean}，请稍后重试。")
            } else {
                format!("{clean}. Please try again.")
            };
        }
    }
    if zh {
        "暂时无法完成同步，请稍后重试。".into()
    } else {
        "Unable to sync right now. Please try again.".into()
    }
}

#[allow(clippy::too_many_arguments)]
fn center_paper_card(
    local_link: super::action_feedback::LocalLink,
    theme: Signal<FrostTheme>,
    snapshot: Signal<RuntimeSnapshot>,
    selection: Signal<Option<RosterSelection>>,
    sidebar_open: Signal<bool>,
    work_panel_open: Signal<bool>,
    right_route: Signal<RightPanelRoute>,
    task_workspace: Signal<Option<TaskWorkspaceTarget>>,
    workbench_tab: Signal<WorkbenchTabId>,
    highlighted_matter_id: Signal<Option<String>>,
    show_canvas: Signal<bool>,
    runtime_popover_open: Signal<bool>,
    capture_popover_mode: Signal<CapturePopoverMode>,
    group_editor_mode: Signal<Option<GroupEditorMode>>,
    airspace: OverlayAirspaceCoordinator,
    web_ref: ElementRef,
    bot_drawer_open: Signal<bool>,
    bot_drawer_tab: Signal<BotDrawerTab>,
    capabilities_open: Signal<bool>,
    bridge: Arc<RuntimeBridge>,
) -> View {
    let fields = use_context::<super::runtime_fields::RuntimeFields>().unwrap();
    let snap = snapshot.get();
    let sel = selection.get();
    let locale = Locale::from_code(&snap.locale);
    let strings = UiStrings::for_locale(locale);
    let p = theme.get().palette();
    let dark = theme.get().is_dark();

    let bot_opt = active_bot(&snap, &sel);
    let group_opt = active_group(&snap, &sel);
    let proj_sig = bot_opt.map(|b| fields.projection(&b.workspace_id));
    let fallback_active_count = bot_opt.map(BotListItem::active_subtask_count).unwrap_or(0);

    let left_identity = if let Some(bot) = bot_opt {
        let badge = crate::ui::runtime_fields::RuntimeFields::badge(bot);
        let avatar_bot = bot.clone();
        let custom_avatar = snap.custom_avatars.get(&bot.workspace_id).cloned();
        view()
            .flex_row()
            .items_center()
            .gap(px(9.0))
            .min_w_0()
            .child(dynamic(move || {
                let (exec_kind, manifest_id) = badge.get();
                let bot = &avatar_bot;
                bot_avatar_view(
                    bot.avatar_spec(),
                    custom_avatar.as_deref(),
                    22.0,
                    7.0,
                    dark,
                    bot.mood(),
                    exec_kind.as_deref(),
                    manifest_id.as_deref(),
                    AvatarCornerMarker::None,
                    p.paper_sheet,
                    p,
                )
            }))
            .child(
                text(bot.display_name().to_owned())
                    .text_size(px(FONT_SIZE_TITLE))
                    .font_weight(FontWeight::SEMIBOLD)
                    .truncate()
                    .text_color(p.graphite_base),
            )
            .child(peer_icon(PeerIconName::ChevronRight, 13.0, p.graphite_mute))
    } else if let Some(group) = group_opt {
        let members: Vec<&BotListItem> = group
            .meta
            .member_bot_ids
            .iter()
            .filter_map(|id| snap.bots.iter().find(|b| b.workspace_id == *id))
            .collect();
        view()
            .flex_row()
            .items_center()
            .gap(px(9.0))
            .min_w_0()
            .child(stacked_member_avatars(
                theme,
                &members,
                &snap.custom_avatars,
            ))
            .child(
                text(group.display_title().to_owned())
                    .text_size(px(FONT_SIZE_TITLE))
                    .font_weight(FontWeight::SEMIBOLD)
                    .truncate()
                    .text_color(p.graphite_base),
            )
            .child(neutral_badge(
                theme,
                strings.member_count(group.meta.member_bot_ids.len()),
            ))
    } else {
        view().child(
            text("Peer")
                .text_size(px(FONT_SIZE_TITLE))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.graphite_base),
        )
    };

    let active_matter_count = computed(move || {
        proj_sig
            .and_then(|s| s.with(|p| p.as_ref().map(|pr| pr.active_items().len())))
            .unwrap_or(fallback_active_count)
    });
    let show_badge = computed(move || !work_panel_open.get() && active_matter_count.get() > 0);
    // Keep a single stable pressable node inside `header_island` so toggling the
    // ADR 147 active-count badge never replaces the flex child or clips sibling icons.
    let panel_width = use_context::<super::work_panel::PanelWidth>();
    let work_panel_toggle =
        super::controls::peer_pressable(theme, strings.work_panel_title, move || {
            if task_workspace.get_untracked().is_some() {
                task_workspace.set(None);
                if let Some(pw) = panel_width {
                    pw.0.set(false);
                }
                work_panel_open.set(true);
            } else {
                work_panel_open.update(|v| *v = !*v);
            }
        })
        .test_id("work-panel-toggle")
        .map(header_action)
        .h(px(28.0))
        .min_w(px(28.0))
        .flex_shrink_0()
        .flex_row()
        .items_center()
        .justify_center()
        .style_with(move |s| {
            let p = theme.get().palette();
            let wp_open = work_panel_open.get();
            let badge = show_badge.get();
            let s = s.bg(if wp_open {
                p.control_fill
            } else {
                p.paper_sheet.opacity(0.0)
            });
            if badge {
                s.px(px(8.0)).gap(px(5.0))
            } else {
                s.px(px(6.0)).gap(px(0.0))
            }
        })
        .child(dynamic(move || {
            let p = theme.get().palette();
            peer_icon(
                PeerIconName::ListPanel,
                15.0,
                if work_panel_open.get() {
                    p.graphite_base
                } else {
                    p.graphite_soft
                },
            )
        }))
        .child(when(
            move || show_badge.get(),
            move || neutral_badge(theme, active_matter_count.get().to_string()).into_element(),
        ));

    let group_edit_target = group_opt.cloned();

    // A lone identity shares the outer pill's center. Transfer 4pt of
    // padding to the button so the avatar, title and outer bounds stay put.
    let identity_only = bot_opt.is_some() && sidebar_open.get();
    let header = view()
        .test_id("conversation-header")
        .h(px(CARD_HEADER_HEIGHT))
        .px(px(16.0))
        .flex_row()
        .items_center()
        .justify_between()
        .flex_shrink_0()
        .window_drag(true)
        .child(
            super::surface_effects::header_island(theme.get(), false)
                .test_id("header-island-left")
                .when(identity_only, |v| v.px(px(4.0)))
                .when(!sidebar_open.get(), |v| {
                    v.child(header_action(icon_button(
                        theme,
                        PeerIconName::PanelLeft,
                        15.0,
                        28.0,
                        strings.expand_sidebar,
                        || false,
                        move || sidebar_open.set(true),
                    )))
                })
                .child(if bot_opt.is_some() {
                    let hover_bg = p.control_hover;
                    let active_bg = p.control_active;
                    let transparent_bg = p.paper_sheet.opacity(0.0);
                    super::controls::peer_pressable(
                        theme,
                        strings.bot_profile_settings,
                        move || {
                            bot_drawer_tab.set(BotDrawerTab::Overview);
                            bot_drawer_open.update(|v| *v = !*v);
                        },
                    )
                    .test_id("header-bot-settings-trigger")
                    .cursor_pointer()
                    .h(px(28.0))
                    .map(header_action)
                    .px(px(if identity_only { 10.0 } else { 6.0 }))
                    .flex_row()
                    .items_center()
                    .min_w_0()
                    .bg(move || {
                        if bot_drawer_open.get() {
                            active_bg
                        } else {
                            transparent_bg
                        }
                    })
                    .hover(move |s| s.bg(hover_bg))
                    .active(move |s| s.bg(active_bg))
                    .child(left_identity)
                } else {
                    left_identity
                }),
        )
        .child(
            super::surface_effects::header_island(theme.get(), true)
                .test_id("header-island-right")
                .when_some(group_edit_target, |row, g| {
                    row.child(header_action(icon_button(
                        theme,
                        PeerIconName::Pencil,
                        14.5,
                        28.0,
                        strings.group_editor_edit_title,
                        || false,
                        move || {
                            group_editor_mode.set(Some(GroupEditorMode::Edit(Box::new(g.clone()))))
                        },
                    )))
                })
                .child(header_action(icon_button(
                    theme,
                    PeerIconName::Blocks,
                    15.0,
                    28.0,
                    strings.bot_capabilities,
                    move || capabilities_open.get(),
                    move || capabilities_open.update(|v| *v = !*v),
                )))
                .child(work_panel_toggle)
                .child(header_action(icon_button(
                    theme,
                    PeerIconName::PanelRight,
                    15.0,
                    28.0,
                    strings.workspace_split,
                    || false,
                    move || {
                        task_workspace.set(None);
                        workbench_tab.set(WorkbenchTabId::Files);
                        right_route.set(RightPanelRoute::Workbench(WorkbenchTabId::Files));
                        work_panel_open.set(true);
                    },
                ))),
        );

    // Subtle degraded-connection notice (strictly absent when healthy!).
    let retry_bridge = bridge.clone();
    let degraded_notice = when(
        move || snapshot.with(|s| s.reconnecting) || fields.last_error.with(Option::is_some),
        move || {
            let s = snapshot.get();
            let pal = theme.get().palette();
            let st = UiStrings::for_locale(Locale::from_code(&s.locale));
            let msg = if s.reconnecting {
                st.core_reconnecting
            } else {
                st.core_disconnected
            };
            let retry = retry_bridge.clone();
            view()
                .mx(px(16.0))
                .mt(px(8.0))
                .px(px(12.0))
                .py(px(8.0))
                .rounded(px(RADIUS_ROW))
                .bg(pal.state_warn_soft)
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .child(status_dot(StatusTone::Warning, 7.0, None, pal))
                        .child(
                            text(msg)
                                .text_size(px(FONT_SIZE_META))
                                .text_color(pal.graphite_base),
                        ),
                )
                .child(secondary_button(
                    theme,
                    st.retry_connect,
                    Some(PeerIconName::Refresh),
                    move || retry.send_worker_command(AppCommand::Refresh),
                ))
                .into_element()
        },
    );

    let narrow_three_pane = sidebar_open.get() && work_panel_open.get_untracked();

    let dismiss_error = bridge.clone();
    use crate::state::delivery::Scope;
    let owner = group_opt
        .map(|g| Scope::Group(g.meta.id.clone()))
        .or_else(|| bot_opt.map(|b| Scope::bot(&snap, &b.workspace_id)));
    let error = owner.and_then(|o| o.visible(&snap).map(|msg| (Some(o), msg.to_owned())));
    // Menu and workbench feedback belongs to the currently mounted surface.
    // Ignore stale feedback from a previously mounted surface.
    let initial = fields.error.get_untracked();
    let fresh = signal(super::matter::fixture::suite("link-notice"));
    effect(move || {
        if fields.error.get() != initial {
            fresh.set(true);
        }
    });

    let overlay = !show_canvas.get()
        && bot_opt.is_some()
        && !snap.reconnecting
        && fields.last_error.with(Option::is_none)
        && error.is_none();
    provide_context(super::conversation::FloatingHeaderOverlay(overlay));

    let body = if show_canvas.get() {
        view().flex_1().p(px(14.0)).child(
            canvas::offline_canvas_view(dark, &web_ref, |_kind| {}, |_err| {}).unwrap_or_else(
                |err| {
                    view().p(px(14.0)).child(
                        text(if strings.locale.is_zh() {
                            format!("画布暂时无法打开，请稍后重试（{err}）")
                        } else {
                            format!("Canvas could not open right now. Try again ({err}).")
                        })
                        .text_size(px(FONT_SIZE_META))
                        .text_color(p.state_danger),
                    )
                },
            ),
        )
    } else if let Some(bot) = bot_opt {
        let ws_id = bot.workspace_id.clone();
        let current = fields
            .live
            .with_untracked(|s| s.conversations.get(&ws_id).cloned())
            .unwrap_or_default();
        let thread = &current;
        let access_level = snap
            .access_policies
            .get(&ws_id)
            .copied()
            .unwrap_or_default();
        let git_overview = snap.git_overviews.get(&ws_id).cloned();
        let prediction = snap.input_predictions.get(&ws_id).cloned();

        let b_send = bridge.clone();
        let b_stop = bridge.clone();
        let ws_stop = ws_id.clone();
        let b_older = bridge.clone();
        let ws_older = ws_id.clone();
        let b_dec = bridge.clone();
        let ws_dec = ws_id.clone();
        let b_app = bridge.clone();
        let ws_app = ws_id.clone();
        let b_ho = bridge.clone();
        let ws_ho = ws_id.clone();
        let b_check = bridge.clone();
        let ws_check = ws_id.clone();
        let b_attempt = bridge.clone();
        let ws_attempt = ws_id.clone();
        let b_delivery = bridge.clone();
        let ws_delivery = ws_id.clone();
        let b_retry = bridge.clone();
        let ws_retry = ws_id.clone();
        let b_rt = bridge.clone();
        let ws_rt = ws_id.clone();

        let b_acc = bridge.clone();
        let ws_acc = ws_id.clone();
        let revision = snap.access_revisions.get(&ws_acc).copied();
        let b_git = bridge.clone();
        let ws_git = ws_id.clone();
        let b_pred = bridge.clone();
        let b_cpred = bridge.clone();
        let b_matter = bridge.clone();
        let ws_matter = ws_id.clone();
        let b_canvas = bridge.clone();
        let ws_canvas = ws_id.clone();

        bot_conversation_view(
            theme,
            strings,
            bot,
            thread,
            fields.catalog.get_untracked(),
            access_level,
            git_overview,
            prediction,
            narrow_three_pane,
            runtime_popover_open,
            airspace,
            BotConversationCallbacks {
                on_send_message: Rc::new(move |click| {
                    let Some(point) = click.point else {
                        return false;
                    };
                    b_send.submit_editor(point, next_op_id("inp"), click.draft)
                }),
                on_stop_response: Rc::new(move |turn_id: Option<String>| {
                    b_stop.send_worker_command(AppCommand::StopBotResponse {
                        workspace_id: ws_stop.clone(),
                        turn_id,
                    });
                }),
                on_load_older: Rc::new(move |before: Option<String>| {
                    b_older.send_worker_command(AppCommand::RequestConversation {
                        workspace_id: ws_older.clone(),
                        before,
                    });
                }),
                on_open_matter: Rc::new(move |matter_id: String| {
                    task_workspace.set(None);
                    highlighted_matter_id.set(Some(matter_id.clone()));
                    right_route.set(RightPanelRoute::MatterDetail(matter_id.clone()));
                    work_panel_open.set(true);
                    b_matter.send_worker_command(AppCommand::LoadMatterDetail {
                        workspace_id: ws_matter.clone(),
                        matter_id,
                    });
                }),
                on_answer_decision: Rc::new(
                    move |matter_id: String,
                          gate_id: String,
                          question_id: String,
                          option_id: Option<String>,
                          free_text: Option<String>,
                          binding: String| {
                        b_dec.send_worker_command(AppCommand::AnswerDecisionGate {
                            workspace_id: ws_dec.clone(),
                            matter_id,
                            gate_id,
                            question_id,
                            option_id,
                            text: free_text,
                            binding,
                        });
                    },
                ),
                on_decide_approval: Rc::new(
                    move |approval_id: String, is_obligation: bool, decision: String| {
                        b_app.send_worker_command(AppCommand::DecideToolApproval {
                            workspace_id: ws_app.clone(),
                            approval_id,
                            is_obligation,
                            decision,
                        });
                    },
                ),
                on_act_handoff: Rc::new(move |handoff_id: String, action: String| {
                    b_ho.send_worker_command(AppCommand::ActHandoff {
                        workspace_id: ws_ho.clone(),
                        handoff_id,
                        action,
                    });
                }),
                on_check_status: Rc::new(move || {
                    b_check.send_worker_command(AppCommand::RequestConversation {
                        workspace_id: ws_check.clone(),
                        before: None,
                    });
                }),
                on_retry_input: Rc::new(move |id| {
                    b_attempt.send_worker_command(AppCommand::RetryInput(ws_attempt.clone(), id))
                }),
                on_retry_delivery: Rc::new(move || {
                    b_delivery.send_worker_command(AppCommand::RetryDelivery(ws_delivery.clone()))
                }),
                on_retry_turn: Rc::new(move |turn_id: String| {
                    b_retry.send_worker_command(AppCommand::RetryBotTurn {
                        workspace_id: ws_retry.clone(),
                        turn_id,
                    });
                }),
                on_switch_runtime: Rc::new(move |binding: RuntimeBinding, selection| {
                    b_rt.send_worker_command(AppCommand::SwitchConversationRuntime {
                        selection,
                        workspace_id: ws_rt.clone(),
                        conversation_id: fields
                            .live
                            .with_untracked(|s| s.main_runtime_conversation_id(&ws_rt)),
                        binding,
                    });
                }),
                on_set_access: Rc::new(move |level: WorkspaceAccessLevel| {
                    b_acc.send_worker_command(AppCommand::SetAccessLevel {
                        workspace_id: ws_acc.clone(),
                        revision,
                        level,
                    });
                }),
                on_set_git_base: Rc::new(move |repo_key: String, base_ref: String| {
                    b_git.send_worker_command(AppCommand::SetGitDefaultBase {
                        workspace_id: ws_git.clone(),
                        repo_key,
                        base_ref,
                    });
                }),
                on_request_prediction: Rc::new(move |req: InputPredictionRequest| {
                    b_pred.send_worker_command(AppCommand::RequestInputPrediction(req));
                }),
                on_cancel_prediction: Rc::new(move |cid: String| {
                    b_cpred.send_worker_command(AppCommand::CancelInputPrediction(cid));
                }),
                on_open_link: super::action_feedback::routed_link(
                    bridge.clone(),
                    Some(local_link.clone()),
                ),
                on_expand_canvas: Some(Rc::new(move |artifact| {
                    b_canvas.send_worker_command(AppCommand::ExpandCanvasInWorkbench {
                        workspace_id: ws_canvas.clone(),
                        artifact,
                    });
                    task_workspace.set(None);
                    workbench_tab.set(WorkbenchTabId::Pages);
                    right_route.set(RightPanelRoute::Workbench(WorkbenchTabId::Pages));
                    work_panel_open.set(true);
                })),
            },
        )
    } else if let Some(group) = group_opt {
        let gid = group.meta.id.clone();
        let current = fields
            .live
            .with_untracked(|s| s.group_threads.get(&gid).cloned().unwrap_or_default());
        let g_thread = &current;
        let initial_mention_open = matches!(
            capture_popover_mode.get(),
            CapturePopoverMode::MentionPicker
        );

        let b_send = bridge.clone();
        let gid_send = gid.clone();
        let b_stop = bridge.clone();
        let gid_stop = gid.clone();
        let b_older = bridge.clone();
        let gid_older = gid;

        group_thread_view(
            theme,
            strings,
            group,
            g_thread,
            &snap.bots,
            &snap.custom_avatars,
            initial_mention_open,
            airspace,
            GroupThreadCallbacks {
                on_send_message: Rc::new(
                    move |text_val: String,
                          mentions: Vec<GroupMentionSpan>,
                          attachments: Vec<crate::rpc::group::GroupImage>| {
                        let input_id = next_op_id("ginp");
                        if let Ok(mut book) = b_send.drafts.lock() {
                            let key = book.group(&gid_send);
                            if !book.begin(
                                key,
                                &input_id,
                                crate::state::drafts::Draft {
                                    text: text_val.clone(),
                                    mentions: mentions.clone(),
                                    images: attachments.clone(),
                                    ..Default::default()
                                },
                            ) {
                                return;
                            }
                        }
                        b_send.send_worker_command(AppCommand::SendGroupMessage {
                            answer_to: fields.live.with_untracked(|s| {
                                s.group_threads
                                    .get(&gid_send)
                                    .and_then(GroupThreadState::answer_target)
                            }),
                            group_chat_id: gid_send.clone(),
                            operation_id: next_op_id("grp-send"),
                            input_id,
                            attachments,
                            text: text_val,
                            mentions,
                        });
                    },
                ),
                on_stop_turn: Rc::new(move |turn_id: String| {
                    b_stop.send_worker_command(AppCommand::StopGroupTurn {
                        group_chat_id: gid_stop.clone(),
                        turn_id,
                    });
                }),
                on_load_older: Rc::new(move |before_cursor: Option<String>| {
                    b_older.send_worker_command(AppCommand::RequestGroupWindow {
                        group_chat_id: gid_older.clone(),
                        before_cursor,
                    });
                }),
                on_open_link: super::action_feedback::routed_link(
                    bridge.clone(),
                    Some(local_link.clone()),
                ),
                on_expand_canvas: None,
            },
        )
    } else {
        view()
            .flex_1()
            .items_center()
            .justify_center()
            .child(empty_state(
                theme,
                PeerIconName::AgentOrbit,
                strings.select_bot_title,
                strings.select_bot_body,
            ))
    };

    let header = header.when(overlay, |v| v.absolute().w_full().top(px(0.)));
    let mut stage = view()
        .relative()
        .overflow_hidden()
        .bg_linear_to_b()
        .gradient_from(p.paper_sheet)
        .gradient_to(super::theme::stage(theme.get()))
        .flex_1()
        .min_w_0()
        .flex_col();
    // In-flow headers precede every notice. Floating headers reserve the same height
    // only while a notice is mounted, so history still scrolls beneath the glass.
    let floating = if overlay {
        Some(header)
    } else {
        stage = stage.child(header);
        None
    };
    stage = stage.child(degraded_notice).child(dynamic(move || {
        let bridge = dismiss_error.clone();
        view().w_full().min_w_0().flex_shrink_0().when_some(
            error.clone().or_else(|| {
                fields
                    .error
                    .get()
                    .filter(|_| fresh.get())
                    .map(|msg| (None, msg))
            }),
            |v, (owner, msg)| {
                let p = theme.get().palette();
                let display_msg = if msg.contains('_') && msg.is_ascii() && !msg.contains(' ') {
                    crate::state::delivery::human(&msg, strings.locale.is_zh())
                } else {
                    sanitize_center_notice_copy(&msg, strings.locale.is_zh())
                };
                v.w_full()
                    .min_w_0()
                    .px(px(16.))
                    .pt(px(if overlay { CARD_HEADER_HEIGHT + 8. } else { 8. }))
                    .pb(px(6.))
                    .child(
                        view()
                            .test_id("center-notice")
                            .w_full()
                            .min_w_0()
                            .px(px(12.))
                            .py(px(6.))
                            .rounded(px(RADIUS_ROW))
                            .flex_row()
                            .items_center()
                            .gap(px(8.))
                            .bg(p.state_warn_soft)
                            .child(
                                text(display_msg)
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(FONT_SIZE_META))
                                    .text_color(p.graphite_base),
                            )
                            .child(
                                view().flex_shrink_0().child(
                                    icon_button(
                                        theme,
                                        PeerIconName::Close,
                                        13.,
                                        28.,
                                        if strings.locale.is_zh() {
                                            "关闭提示"
                                        } else {
                                            "Dismiss"
                                        },
                                        || false,
                                        move || {
                                            bridge.update_snapshot(|s| {
                                                if let Some(owner) = &owner {
                                                    if owner.visible(s) == Some(msg.as_str()) {
                                                        s.chat_error = None;
                                                    }
                                                } else if s.command_error.as_ref() == Some(&msg) {
                                                    s.command_error = None;
                                                }
                                            });
                                        },
                                    )
                                    .test_id("center-notice-close"),
                                ),
                            ),
                    )
            },
        )
    }));
    if let Some(header) = floating {
        // The conversation view paints the header guard directly above the
        // scrolling message list so floating search/scrubber overlays sit crisp above the fade.
        stage
            .child(view().relative().flex_1().min_h_0().child(body))
            .child(header)
    } else {
        stage.child(body)
    }
}

/// Shared Workbench callback builder used by both the inline right panel and independent
/// multi-open [`NativeResourceWindow`] surfaces (both sharing ONE in-process `RuntimeBridge`).
pub fn build_workbench_callbacks(
    bridge: Arc<RuntimeBridge>,
    workspace_id: String,
    local_snapshot: Option<Signal<RuntimeSnapshot>>,
) -> WorkbenchCallbacks {
    let b_open = bridge.clone();
    let ws_open = workspace_id.clone();
    let b_app = bridge.clone();
    let ws_app = workspace_id.clone();
    let b_can = bridge.clone();
    let ws_can = workspace_id.clone();
    let b_page = bridge.clone();
    let ws_page = workspace_id.clone();
    let b_dir = bridge.clone();
    let ws_dir = workspace_id.clone();
    let b_diff = bridge.clone();
    let ws_diff = workspace_id.clone();
    let b_edit = bridge.clone();
    let ws_edit = workspace_id.clone();
    let b_upd = bridge.clone();
    let ws_upd = workspace_id.clone();
    let b_save = bridge.clone();
    let ws_save = workspace_id.clone();
    let b_sub = bridge.clone();
    let ws_sub = workspace_id.clone();
    let b_disc = bridge.clone();
    let ws_disc = workspace_id.clone();
    let b_fb = bridge.clone();
    let ws_fb = workspace_id.clone();
    let b_clean = bridge.clone();
    let ws_clean = workspace_id.clone();
    let b_win = bridge.clone();
    let ws_win = workspace_id.clone();

    let snap_edit = local_snapshot;
    let snap_fb = local_snapshot;

    let plan_ws = workspace_id.clone();
    let plan =
        use_context::<super::runtime_fields::RuntimeFields>().map(|f| f.projection(&plan_ws));
    WorkbenchCallbacks {
        open_matters: Rc::new(move || {
            let active = |p: &crate::rpc::ProjectionSnapshot| {
                p.active_items().into_iter().cloned().collect()
            };
            if let Some(project) = plan {
                project.with(|p| p.as_ref().map(active))
            } else {
                local_snapshot
                    .and_then(|state| state.with(|s| s.projections.get(&plan_ws).map(active)))
            }
        }),
        on_open_file: Rc::new(move |path: String| {
            b_open.send_worker_command(AppCommand::OpenWorkspaceFile {
                workspace_id: ws_open.clone(),
                path,
            });
        }),
        on_approve_external_preview: Rc::new(move |canonical_path: String| {
            b_app.send_worker_command(AppCommand::ApproveExternalPreview {
                workspace_id: ws_app.clone(),
                canonical_path,
            });
        }),
        on_cancel_external_preview: Rc::new(move || {
            b_can.send_worker_command(AppCommand::CancelExternalPreview {
                workspace_id: ws_can.clone(),
            });
        }),
        on_open_file_diff: Rc::new(move |path: String| {
            b_diff.send_worker_command(AppCommand::OpenWorkspaceFile {
                workspace_id: ws_diff.clone(),
                path,
            });
        }),
        on_pre_merge_check: {
            let b = bridge.clone();
            Rc::new(move || b.send_worker_command(AppCommand::CheckChanges(workspace_id.clone())))
        },
        on_select_page: Rc::new(move |id| {
            b_page.send_worker_command(AppCommand::LoadPage(ws_page.clone(), id))
        }),
        on_load_dir: Rc::new(move |path| {
            b_dir.send_worker_command(AppCommand::LoadDirectory(ws_dir.clone(), path))
        }),
        on_start_edit_draft: Rc::new(move || {
            if let Some(sig) = snap_edit {
                sig.update(|s| crate::state::apply_local_start_edit_draft(s, &ws_edit));
            }
            b_edit.send_worker_command(AppCommand::StartResourceEditDraft {
                workspace_id: ws_edit.clone(),
            });
        }),
        on_edit_change: Rc::new(move |text: String| {
            b_upd.send_worker_command(AppCommand::UpdateResourceEditDraft {
                workspace_id: ws_upd.clone(),
                text,
            });
        }),
        on_save_draft: Rc::new(move |text: String| {
            b_save.send_worker_command(AppCommand::SaveResourceEditDraft {
                workspace_id: ws_save.clone(),
                text,
            });
        }),
        on_submit_draft: Rc::new(move || {
            b_sub.send_worker_command(AppCommand::SubmitResourceEditDraft {
                workspace_id: ws_sub.clone(),
                operation_id: next_op_id("res-submit"),
            });
        }),
        on_discard_draft: Rc::new(move || {
            b_disc.send_worker_command(AppCommand::DiscardResourceEditDraft {
                workspace_id: ws_disc.clone(),
            });
        }),
        on_inject_feedback: Rc::new(move |feedback: SelectionFeedbackItem| {
            if let Some(sig) = snap_fb {
                sig.update(|s| crate::state::apply_local_selection_feedback(s, &ws_fb, &feedback));
            }
            b_fb.send_worker_command(AppCommand::InjectSelectionFeedback {
                workspace_id: ws_fb.clone(),
                feedback,
            });
        }),
        on_cleanup_openui: Rc::new(move |result_id: String| {
            b_clean.send_worker_command(AppCommand::CleanupOpenUiResult {
                workspace_id: ws_clean.clone(),
                result_id,
            });
        }),
        on_open_in_window: Rc::new(move || {
            let Some(doc) = b_win
                .snapshot()
                .workbench_workspaces
                .get(&ws_win)
                .and_then(|w| w.active_document.clone())
            else {
                return;
            };
            b_win.send_worker_command(AppCommand::OpenResourceWindow {
                workspace_id: ws_win.clone(),
                title: doc.display_name.clone(),
                tab: ResourceWindowTab {
                    id: next_op_id("rw-tab"),
                    title: doc.display_name,
                    kind: WorkbenchTabId::Documents,
                    file_path: Some(doc.path),
                    matter_id: None,
                },
            });
        }),
        on_open_link: super::action_feedback::link(bridge.clone()),
        on_open_target: Some(super::action_feedback::open_target(bridge.clone())),
    }
}

#[allow(clippy::too_many_arguments)]
fn build_matter_detail_callbacks(
    detail: &crate::rpc::MatterDetailSnapshot,
    bridge: Arc<RuntimeBridge>,
    right_route: Signal<RightPanelRoute>,
    task_workspace: Signal<Option<TaskWorkspaceTarget>>,
    workbench_tab: Signal<WorkbenchTabId>,
    workbench_doc_mode: Signal<DocumentViewMode>,
    work_panel_open: Signal<bool>,
    strings: UiStrings,
) -> MatterDetailCallbacks {
    let mid = detail.matter_id.clone();
    let ws_id = detail.workspace_id.clone();
    let b_dec = bridge.clone();
    let expected_revision = detail.revision;
    let b_close = bridge.clone();
    let b_merge = bridge.clone();
    let b_res = bridge.clone();
    let b_retry = bridge.clone();
    let b_force = bridge.clone();
    let b_reopen = bridge.clone();
    let title = format!("#{} {}", detail.number, detail.title);
    let b_win = bridge.clone();
    let b_file = bridge.clone();

    let ws_dec = ws_id.clone();
    let mid_dec = mid.clone();
    let ws_close = ws_id.clone();
    let mid_close = mid.clone();
    let ws_merge = ws_id.clone();
    let mid_merge = mid.clone();
    let ws_res = ws_id.clone();
    let mid_res = mid.clone();
    let ws_retry = ws_id.clone();
    let mid_retry = mid.clone();
    let ws_force = ws_id.clone();
    let mid_force = mid.clone();
    let ws_reopen = ws_id.clone();
    let mid_reopen = mid.clone();
    let ws_win = ws_id.clone();
    let ws_file = ws_id.clone();
    let mid_run = mid.clone();
    MatterDetailCallbacks {
        selected_run: None,
        on_selected_trace: None,
        on_back_to_overview: Rc::new(move || {
            task_workspace.set(None);
            right_route.set(RightPanelRoute::Overview);
        }),
        on_close_panel: Rc::new(move || {
            task_workspace.set(None);
            work_panel_open.set(false);
        }),
        on_open_in_window: Rc::new(move |m_id: String| {
            b_win.send_worker_command(AppCommand::OpenResourceWindow {
                workspace_id: ws_win.clone(),
                title: title.clone(),
                tab: ResourceWindowTab {
                    id: next_op_id("rw-matter"),
                    title: title.clone(),
                    kind: WorkbenchTabId::Documents,
                    file_path: None,
                    matter_id: Some(m_id),
                },
            });
        }),
        on_export_markdown: {
            let b = bridge.clone();
            let ws = ws_id.clone();
            Rc::new(move |id| {
                let b = b.clone();
                let ws = ws.clone();
                let _job = spawn(async move {
                    if let Some(markdown) = b.export_matter(ws, id).await {
                        super::action_feedback::copy(b, markdown);
                    } else {
                        super::action_feedback::notice(
                            &b,
                            "任务书导出失败",
                            "Could not export the task",
                        );
                    }
                });
            })
        },
        on_select_run: {
            let panel_width = use_context::<super::work_panel::PanelWidth>();
            Rc::new(move |run_id: String| {
                if let Some(pw) = panel_width {
                    pw.0.set(false);
                }
                right_route.set(RightPanelRoute::MatterDetail(mid_run.clone()));
                task_workspace.set(Some(TaskWorkspaceTarget::MatterRun {
                    matter_id: mid_run.clone(),
                    route_key: run_id,
                }));
                work_panel_open.set(true);
            })
        },
        on_open_evidence_file: Rc::new(move |path: String| {
            b_file.send_worker_command(AppCommand::OpenWorkspaceFile {
                workspace_id: ws_file.clone(),
                path,
            });
            workbench_tab.set(WorkbenchTabId::Documents);
            workbench_doc_mode.set(DocumentViewMode::Preview);
            right_route.set(RightPanelRoute::Workbench(WorkbenchTabId::Documents));
        }),
        on_load_more_events: {
            let b = bridge.clone();
            let ws = ws_id.clone();
            let m = mid.clone();
            Rc::new(move || {
                b.send_worker_command(AppCommand::MoreMatterEvents(ws.clone(), m.clone()))
            })
        },
        on_open_external_url: super::action_feedback::link(bridge.clone()),
        on_expand_canvas: {
            let b = bridge.clone();
            let ws = ws_id.clone();
            Some(Rc::new(move |artifact| {
                b.send_worker_command(AppCommand::ExpandCanvasInWorkbench {
                    workspace_id: ws.clone(),
                    artifact,
                });
                workbench_tab.set(WorkbenchTabId::Pages);
                right_route.set(RightPanelRoute::Workbench(WorkbenchTabId::Pages));
            }))
        },
        focus: FocusCardCallbacks {
            on_answer_decision: Rc::new(
                move |gate_id, question_id, option_id, free_text, binding| {
                    b_dec.send_worker_command(AppCommand::AnswerDecisionGate {
                        workspace_id: ws_dec.clone(),
                        matter_id: mid_dec.clone(),
                        gate_id,
                        question_id,
                        option_id,
                        text: free_text,
                        binding,
                    });
                },
            ),
            on_draft_rerun: Rc::new(crate::ui::matter::matter_composer::draft_rerun(
                detail, None, strings,
            )),
            on_accept_delivery: Rc::new(move || {
                b_close.send_worker_command(AppCommand::CloseMatter {
                    expected_revision,
                    workspace_id: ws_close.clone(),
                    matter_id: mid_close.clone(),
                    operation_id: next_op_id("close"),
                });
            }),
            on_merge_worktree: Rc::new(move || {
                b_merge.send_worker_command(AppCommand::ResolveWorktreeHandoff {
                    workspace_id: ws_merge.clone(),
                    matter_id: mid_merge.clone(),
                    operation_id: next_op_id("merge"),
                    action: "merge".to_owned(),
                });
            }),
            on_resolve_conflicts: Rc::new(move || {
                b_res.send_worker_command(AppCommand::ResolveWorktreeHandoff {
                    workspace_id: ws_res.clone(),
                    matter_id: mid_res.clone(),
                    operation_id: next_op_id("conflict"),
                    action: "resolve_conflicts".to_owned(),
                });
            }),
            on_open_diff: {
                let matter_id = mid.clone();
                Rc::new(move |file| {
                    right_route.set(RightPanelRoute::MatterChanges {
                        matter_id: matter_id.clone(),
                        run_id: None,
                        file,
                    })
                })
            },
            on_stop_run: {
                let b = bridge.clone();
                let ws = ws_id.clone();
                let m = mid.clone();
                Rc::new(move |route| {
                    b.send_worker_command(AppCommand::StopMatterSession(
                        ws.clone(),
                        m.clone(),
                        route,
                    ))
                })
            },
            on_retry_finalization: Rc::new(move || {
                b_retry.send_worker_command(AppCommand::RetryMatterFinalization {
                    workspace_id: ws_retry.clone(),
                    matter_id: mid_retry.clone(),
                    operation_id: next_op_id("retry-fin"),
                });
            }),
            on_review_exit: {
                let b = bridge.clone();
                let ws = ws_id.clone();
                let id = mid.clone();
                Rc::new(move |sessions| {
                    b.send_worker_command(AppCommand::ReviewWorkerExit(
                        ws.clone(),
                        id.clone(),
                        sessions,
                    ))
                })
            },
            on_request_force_close: Rc::new(move |reason: String| {
                b_force.send_worker_command(AppCommand::ForceCloseMatter {
                    expected_revision,
                    workspace_id: ws_force.clone(),
                    matter_id: mid_force.clone(),
                    operation_id: next_op_id("force-close"),
                    force_reason: reason,
                });
            }),
            on_reopen: Rc::new(move || {
                b_reopen.send_worker_command(AppCommand::ReopenMatter {
                    workspace_id: ws_reopen.clone(),
                    matter_id: mid_reopen.clone(),
                    operation_id: next_op_id("reopen"),
                    reason: "用户手动重新打开任务书".to_owned(),
                });
            }),
        },
    }
}

fn matter_detail_error_body(
    theme: Signal<FrostTheme>,
    zh: bool,
    err_msg: String,
    bridge: Arc<RuntimeBridge>,
    workspace_id: String,
    matter_id: String,
) -> View {
    let pal = theme.get().palette();
    view()
        .flex_1()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(12.0))
        .px(px(12.0))
        .child(peer_icon(PeerIconName::Warning, 22.0, pal.graphite_mute))
        .child(
            text(err_msg)
                .text_size(px(crate::ui::theme::FONT_SIZE_BODY))
                .text_color(pal.graphite_base)
                .text_center(),
        )
        .child(
            crate::ui::controls::secondary_button(
                theme,
                if zh { "重新加载" } else { "Retry" },
                Some(PeerIconName::Refresh),
                move || {
                    bridge.send_worker_command(AppCommand::LoadMatterDetail {
                        workspace_id: workspace_id.clone(),
                        matter_id: matter_id.clone(),
                    });
                },
            )
            .test_id("matter-detail-retry"),
        )
}

fn offline_matter_detail_error(
    fields: Option<super::runtime_fields::RuntimeFields>,
    zh: bool,
) -> Option<String> {
    fields
        .is_some_and(|f| f.live.with(|s| s.ready && !s.connected && !s.reconnecting))
        .then(|| {
            if zh {
                "无法读取该任务书，请点击重试或返回列表。".to_owned()
            } else {
                "Could not read this matter. Retry or return to the list.".to_owned()
            }
        })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn right_panel_host(
    theme: Signal<FrostTheme>,
    locale: Locale,
    snap: &RuntimeSnapshot,
    active_ws_id: &str,
    active_ws_path: &str,
    active_projection: Option<ProjectionSnapshot>,
    snapshot: Signal<RuntimeSnapshot>,
    right_route: Signal<RightPanelRoute>,
    task_workspace: Signal<Option<TaskWorkspaceTarget>>,
    workbench_tab: Signal<WorkbenchTabId>,
    workbench_doc_mode: Signal<DocumentViewMode>,
    workbench_diff_mode: Signal<DiffDisplayMode>,
    highlighted_matter_id: Signal<Option<String>>,
    work_expansion: WorkPanelExpansion,
    work_panel_open: Signal<bool>,
    automations_open: Signal<bool>,
    capabilities_open: Signal<bool>,
    airspace: OverlayAirspaceCoordinator,
    bridge: Arc<RuntimeBridge>,
) -> View {
    let strings = UiStrings::for_locale(locale);
    let p = theme.get().palette();
    let fields = use_context::<super::runtime_fields::RuntimeFields>();
    let wide = super::work_panel::width();

    let detail_callbacks = |detail: &crate::rpc::MatterDetailSnapshot| {
        build_matter_detail_callbacks(
            detail,
            bridge.clone(),
            right_route,
            task_workspace,
            workbench_tab,
            workbench_doc_mode,
            work_panel_open,
            strings,
        )
    };
    if let Some(target) = task_workspace.get() {
        match target {
            TaskWorkspaceTarget::StandaloneWorker {
                workspace_id,
                session_id,
                follow_up_epoch,
                worker_conversation_id,
                title,
                runtime_id,
                model_id,
                status,
            } => {
                let bot_name = snap
                    .bots
                    .iter()
                    .find(|b| b.workspace_id == workspace_id)
                    .map(|b| b.display_name().to_owned())
                    .unwrap_or_else(|| "Bot".into());
                return view().flex_1().min_w_0().min_h_0().flex_row().child(
                    super::matter::task_workspace::standalone_worker_workspace_card(
                        theme,
                        locale,
                        &workspace_id,
                        &session_id,
                        follow_up_epoch,
                        worker_conversation_id.as_deref(),
                        &title,
                        &runtime_id,
                        model_id.as_deref(),
                        &status,
                        bot_name,
                        Rc::new(move || {
                            task_workspace.set(None);
                            wide.set(false);
                            right_route.set(RightPanelRoute::Overview);
                            work_panel_open.set(true);
                        }),
                    ),
                );
            }
            TaskWorkspaceTarget::MatterRun {
                matter_id,
                route_key: run_id,
            } => {
                let ws_owned = active_ws_id.to_owned();
                let ws_path_owned = active_ws_path.to_owned();
                let bots_for_name = snap.bots.clone();
                let b_task = bridge.clone();
                let detail_sig = fields.map(|f| f.matter_detail(&matter_id));
                let scoped_err_key = crate::state::reads::matter_detail_key(&ws_owned, &matter_id);
                let scoped_err_sig = fields.map(|f| f.matter_detail_error(&scoped_err_key));
                if let Some(ref sig) = detail_sig
                    && sig.with_untracked(|d| d.as_ref().is_none_or(|d| d.workspace_id != ws_owned))
                {
                    b_task.send_worker_command(AppCommand::LoadMatterDetail {
                        workspace_id: ws_owned.clone(),
                        matter_id: matter_id.clone(),
                    });
                }
                let fallback_detail = fields
                    .and_then(|f| {
                        f.live
                            .with_untracked(|s| s.matter_details.get(&matter_id).cloned())
                    })
                    .or_else(|| snap.matter_details.get(&matter_id).cloned());
                let fallback_session_run = signal(None::<crate::rpc::MatterRunItem>);
                let fallback_requested = signal(false);
                let ws_for_key = ws_owned.clone();
                let run_id_for_key = run_id.clone();
                let fallback_detail_for_key = fallback_detail.clone();
                let b_key = b_task.clone();
                // Structural mount gate (Fix 8 Layer 1): ONLY remount `task_workspace_card`
                // when `(matter_id, route_key)` availability actually changes — NEVER on
                // routine `detail_sig` step/status/timer updates!
                let mount_key = computed(move || {
                    let detail_opt = detail_sig
                        .as_ref()
                        .and_then(Signal::get)
                        .or_else(|| fallback_detail_for_key.clone())
                        .filter(|d| d.workspace_id == ws_for_key);
                    let matched = detail_opt.as_ref().and_then(|detail| {
                        detail
                            .runs
                            .iter()
                            .find(|r| {
                                r.route_key(&ws_for_key) == run_id_for_key
                                    || (b_key.is_embedded_capture()
                                        && run_id_for_key == "capture-run"
                                        && r.session_id == "r28-run")
                            })
                            .map(|r| r.route_key(&ws_for_key))
                            .or_else(|| {
                                fallback_session_run.get().map(|r| r.route_key(&ws_for_key))
                            })
                    });
                    if let Some(detail) = detail_opt.as_ref()
                        && matched.is_none()
                        && !fallback_requested.get_untracked()
                        && let Some(summary) = detail.worker_runs.iter().find(|w| {
                            crate::rpc::matter::worker_route_key(
                                &ws_for_key,
                                &w.session_id,
                                w.follow_up_epoch,
                                &w.run_id,
                            ) == run_id_for_key
                        })
                    {
                        fallback_requested.set(true);
                        fallback_session_run.set(Some(crate::rpc::MatterRunItem {
                            run_id: summary.run_id.clone(),
                            session_id: summary.session_id.clone(),
                            follow_up_epoch: summary.follow_up_epoch,
                            worker_conversation_id: summary.worker_conversation_id.clone(),
                            role_label: summary.title.clone(),
                            state: summary.status.clone(),
                            host_status: summary.host_status.clone(),
                            executor_kind: summary.runtime_id.clone(),
                            model: summary.model_id.clone(),
                            effort: summary.reasoning_effort.clone(),
                            is_read_only: summary.is_read_only,
                            ..Default::default()
                        }));
                    }
                    detail_opt
                        .zip(matched)
                        .map(|(detail, rk)| (detail.matter_id, rk))
                });
                return view()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .flex_row()
                    .child(dynamic(move || {
                        if mount_key.get().is_some() {
                            let detail_opt = detail_sig
                                .as_ref()
                                .and_then(Signal::get_untracked)
                                .or_else(|| fallback_detail.clone())
                                .filter(|d| d.workspace_id == ws_owned);
                            let matched_run = detail_opt.as_ref().and_then(|detail| {
                                detail
                                    .runs
                                    .iter()
                                    .find(|r| {
                                        r.route_key(&ws_owned) == run_id
                                            || (b_task.is_embedded_capture()
                                                && run_id == "capture-run"
                                                && r.session_id == "r28-run")
                                    })
                                    .cloned()
                                    .or_else(|| fallback_session_run.get_untracked())
                            });
                            if let Some(detail) = detail_opt
                                && let Some(run) = matched_run
                            {
                                provide_context(super::matter::MatterDetailSignal(detail_sig));
                                let back_mid = matter_id.clone();
                                let back_mid_close = matter_id.clone();
                                let diff_mid = matter_id.clone();
                                let diff_run = run_id.clone();
                                let cbs = build_matter_detail_callbacks(
                                    &detail,
                                    b_task.clone(),
                                    right_route,
                                    task_workspace,
                                    workbench_tab,
                                    workbench_doc_mode,
                                    work_panel_open,
                                    strings,
                                );
                                return task_workspace_card(
                                    theme,
                                    locale,
                                    &detail,
                                    &run,
                                    &ws_path_owned,
                                    airspace,
                                    cbs,
                                    TaskWorkspaceCallbacks {
                                        bot_name: bots_for_name
                                            .iter()
                                            .find(|b| b.workspace_id == detail.workspace_id)
                                            .map(|b| b.display_name().to_owned())
                                            .unwrap_or_else(|| "Bot".into()),
                                        on_back_to_matter: Rc::new(move || {
                                            task_workspace.set(None);
                                            wide.set(false);
                                            right_route.set(RightPanelRoute::MatterDetail(
                                                back_mid.clone(),
                                            ));
                                            work_panel_open.set(true);
                                        }),
                                        on_close_panel: Rc::new(move || {
                                            task_workspace.set(None);
                                            wide.set(false);
                                            right_route.set(RightPanelRoute::MatterDetail(
                                                back_mid_close.clone(),
                                            ));
                                            work_panel_open.set(true);
                                        }),
                                        on_open_diff_in_workbench: Rc::new(move |file| {
                                            task_workspace.set(None);
                                            right_route.set(RightPanelRoute::MatterChanges {
                                                matter_id: diff_mid.clone(),
                                                run_id: Some(diff_run.clone()),
                                                file,
                                            });
                                        }),
                                        on_open_target: Some(super::action_feedback::open_target(
                                            b_task.clone(),
                                        )),
                                    },
                                );
                            }
                        }
                        // Never fall back to a 352pt work_panel_card while MainStage takeover is active.
                        let back_mid = matter_id.clone();
                        let pal = theme.get().palette();
                        let zh = locale.is_zh();
                        let err_msg = scoped_err_sig
                            .and_then(|value| value.get())
                            .or_else(|| {
                                fields.and_then(|f| {
                                    f.live.with(|s| {
                                        crate::state::reads::matter_detail_error_for_ref(
                                            s, &ws_owned, &matter_id,
                                        )
                                    })
                                })
                            })
                            .or_else(|| offline_matter_detail_error(fields, zh));
                        let body = if let Some(err) = err_msg {
                            matter_detail_error_body(
                                theme,
                                zh,
                                err,
                                b_task.clone(),
                                ws_owned.clone(),
                                matter_id.clone(),
                            )
                        } else {
                            view()
                                .flex_1()
                                .items_center()
                                .justify_center()
                                .gap(px(8.0))
                                .child(super::controls::spinner(16., pal.graphite_soft))
                                .child(
                                    text(if zh {
                                        "正在载入线程记录…"
                                    } else {
                                        "Loading thread transcript…"
                                    })
                                    .text_size(px(FONT_SIZE_META))
                                    .text_color(pal.graphite_soft),
                                )
                        };
                        super::surface_effects::inspector(theme)
                            .test_id("task-workspace-loading")
                            .flex_1()
                            .min_w_0()
                            .w_full()
                            .flex_col()
                            .child(
                                view()
                                    .h(px(CARD_HEADER_HEIGHT))
                                    .px(px(14.0))
                                    .flex_row()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        super::controls::PeerButton::ghost(
                                            theme,
                                            if zh { "返回任务书" } else { "Back" },
                                        )
                                        .height(26.0)
                                        .padding_x(6.0)
                                        .icon_leading(PeerIconName::ChevronLeft, 13.0)
                                        .on_press(move || {
                                            task_workspace.set(None);
                                            wide.set(false);
                                            right_route.set(RightPanelRoute::MatterDetail(
                                                back_mid.clone(),
                                            ));
                                            work_panel_open.set(true);
                                        })
                                        .build()
                                        .test_id("task-workspace-loading-back"),
                                    ),
                            )
                            .child(body)
                    }));
            }
        }
    }
    let route = right_route.get();
    match route {
        RightPanelRoute::MatterDetail(ref matter_id) => {
            if let Some(fields) = fields {
                let detail_sig = fields.matter_detail(matter_id);
                let ws_owned = active_ws_id.to_owned();
                let scoped_err_key = crate::state::reads::matter_detail_key(&ws_owned, matter_id);
                let scoped_err_sig = fields.matter_detail_error(&scoped_err_key);
                let mid_owned = matter_id.clone();
                let b_owned = bridge.clone();
                let proj_fallback = active_projection.clone();
                return view()
                    .min_h_0()
                    .flex_col()
                    .style_with(move |s| {
                        if wide.get() {
                            s.flex_1().min_w_0().w_full()
                        } else {
                            s.flex_shrink_0()
                        }
                    })
                    .child(dynamic(move || {
                        if let Some(detail) = detail_sig
                            .get()
                            .filter(|d| d.workspace_id == ws_owned)
                            .or_else(|| {
                                fields.live.with(|s| {
                                    crate::state::reads::matter_detail_for_ref(
                                        s, &ws_owned, &mid_owned,
                                    )
                                })
                            })
                        {
                            let cbs = build_matter_detail_callbacks(
                                &detail,
                                b_owned.clone(),
                                right_route,
                                task_workspace,
                                workbench_tab,
                                workbench_doc_mode,
                                work_panel_open,
                                strings,
                            );
                            return matter_detail_card(theme, locale, &detail, airspace, cbs);
                        }
                        if let Some(err_msg) = scoped_err_sig
                            .get()
                            .or_else(|| {
                                fields.live.with(|s| {
                                    crate::state::reads::matter_detail_error_for_ref(
                                        s, &ws_owned, &mid_owned,
                                    )
                                })
                            })
                            .or_else(|| offline_matter_detail_error(Some(fields), locale.is_zh()))
                        {
                            let pal = theme.get().palette();
                            let zh = locale.is_zh();
                            return crate::ui::surface_effects::inspector(theme)
                                .test_id("matter-detail-inline-error")
                                .flex_1()
                                .min_h_0()
                                .flex_col()
                                .p(px(16.0))
                                .gap(px(14.0))
                                .child(
                                    view().flex_row().items_center().justify_between().child(
                                        crate::ui::controls::peer_pressable(
                                            theme,
                                            if zh {
                                                "返回工作现场"
                                            } else {
                                                "Back to workspace"
                                            },
                                            move || {
                                                right_route.set(RightPanelRoute::Overview);
                                            },
                                        )
                                        .test_id("matter-detail-error-back")
                                        .flex_row()
                                        .items_center()
                                        .gap(px(6.0))
                                        .px(px(8.0))
                                        .h(px(28.0))
                                        .rounded(px(crate::ui::theme::RADIUS_CHIP))
                                        .hover(move |s| s.bg(pal.control_hover))
                                        .child(peer_icon(
                                            PeerIconName::ChevronLeft,
                                            14.0,
                                            pal.graphite_soft,
                                        ))
                                        .child(
                                            text(if zh { "工作现场" } else { "Work panel" })
                                                .text_size(px(FONT_SIZE_META))
                                                .text_color(pal.graphite_soft),
                                        ),
                                    ),
                                )
                                .child(matter_detail_error_body(
                                    theme,
                                    zh,
                                    err_msg,
                                    b_owned.clone(),
                                    ws_owned.clone(),
                                    mid_owned.clone(),
                                ));
                        }
                        let b_open_m = b_owned.clone();
                        let ws_open_m = ws_owned.clone();
                        provide_context(super::work_panel::Workspace(ws_owned.clone()));
                        work_panel_card(
                            theme,
                            locale,
                            proj_fallback.clone(),
                            highlighted_matter_id,
                            work_expansion,
                            move || {
                                task_workspace.set(None);
                                wide.set(false);
                                work_panel_open.set(false);
                            },
                            Rc::new(move |matter_id: String| {
                                task_workspace.set(None);
                                highlighted_matter_id.set(Some(matter_id.clone()));
                                right_route.set(RightPanelRoute::MatterDetail(matter_id.clone()));
                                b_open_m.send_worker_command(AppCommand::LoadMatterDetail {
                                    workspace_id: ws_open_m.clone(),
                                    matter_id,
                                });
                            }),
                            Rc::new(move |tab: WorkbenchTabId| {
                                task_workspace.set(None);
                                workbench_tab.set(tab);
                                right_route.set(RightPanelRoute::Workbench(tab));
                            }),
                            Rc::new(move || {
                                automations_open.set(true);
                            }),
                            Rc::new(move || {
                                capabilities_open.set(true);
                            }),
                        )
                    }));
            }
            if let Some(detail) =
                crate::state::reads::matter_detail_for_ref(snap, active_ws_id, matter_id)
            {
                return matter_detail_card(
                    theme,
                    locale,
                    &detail,
                    airspace,
                    detail_callbacks(&detail),
                );
            }
        }
        RightPanelRoute::TaskWorkspace {
            ref matter_id,
            ref run_id,
        } => {
            // Normalize legacy route values into the orthogonal TaskWorkspaceSlot.
            let mid = matter_id.clone();
            let rid = run_id.clone();
            right_route.set(RightPanelRoute::MatterDetail(mid.clone()));
            task_workspace.set(Some(TaskWorkspaceTarget::MatterRun {
                matter_id: mid,
                route_key: rid,
            }));
        }
        RightPanelRoute::MatterChanges {
            matter_id,
            run_id,
            file,
        } => {
            let live_detail = fields
                .and_then(|f| f.matter_detail(&matter_id).get())
                .or_else(|| snap.matter_details.get(&matter_id).cloned())
                .filter(|d| d.workspace_id == active_ws_id);
            return super::workbench::matter_changes::panel(
                theme,
                strings,
                live_detail.as_ref(),
                (matter_id, run_id, file),
                right_route,
                task_workspace,
                workbench_diff_mode,
                bridge,
            );
        }
        RightPanelRoute::Workbench(_tab) => {
            let ws_sig = fields.map(|f| f.workbench_workspace(active_ws_id));
            let ws_state = ws_sig
                .and_then(|s| s.get())
                .or_else(|| snap.workbench_workspaces.get(active_ws_id).cloned())
                .unwrap_or_else(|| WorkbenchWorkspaceState {
                    workspace_root: active_ws_path.to_owned(),
                    ..WorkbenchWorkspaceState::default()
                });
            let wb_cbs =
                build_workbench_callbacks(bridge.clone(), active_ws_id.to_owned(), Some(snapshot));
            let win_bridge = bridge.clone();
            let win_ws = active_ws_id.to_owned();
            let doc = ws_state.active_document.clone();
            let open_win = move || {
                let kind = workbench_tab.get_untracked();
                let title = doc
                    .as_ref()
                    .filter(|_| kind == WorkbenchTabId::Documents)
                    .map(|d| d.display_name.clone())
                    .unwrap_or_else(|| kind.label(strings).into());
                win_bridge.send_worker_command(AppCommand::OpenResourceWindow {
                    workspace_id: win_ws.clone(),
                    title: title.clone(),
                    tab: ResourceWindowTab {
                        id: next_op_id("rw-tab"),
                        title,
                        kind,
                        file_path: doc.as_ref().map(|d| d.path.clone()),
                        matter_id: None,
                    },
                });
            };
            let _hover_bg = p.control_hover;

            let panel = super::columns::current();
            return crate::ui::surface_effects::inspector(theme)
                .test_id("workbench-panel")
                .style_with(move |s| {
                    if wide.get() {
                        s.flex_1().min_w_0().w_full()
                    } else {
                        s.w(px(panel.right())).flex_shrink_0()
                    }
                })
                .flex_col()
                .child(
                    view()
                        .h(px(CARD_HEADER_HEIGHT))
                        .px(px(12.0))
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(6.0))
                        .flex_shrink_0()
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap(px(5.0))
                                .min_w_0()
                                .child(
                                    super::controls::PeerButton::ghost(
                                        theme,
                                        strings.work_panel_title,
                                    )
                                    .height(26.0)
                                    .padding_x(6.0)
                                    .icon_leading(PeerIconName::ChevronLeft, 13.0)
                                    .on_press(move || {
                                        right_route.set(RightPanelRoute::Overview);
                                    })
                                    .build(),
                                )
                                .child(
                                    text("/")
                                        .text_size(px(FONT_SIZE_MICRO))
                                        .text_color(p.graphite_mute),
                                )
                                .child(
                                    text(strings.workbench_heading)
                                        .text_size(px(FONT_SIZE_META))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .truncate()
                                        .text_color(p.graphite_base),
                                ),
                        )
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap(px(4.0))
                                .child(super::work_panel::expand_button(theme, locale))
                                .child(super::native_menu::overflow(
                                    theme,
                                    airspace,
                                    "workbench".into(),
                                    strings.matter_more_actions,
                                    26.,
                                    vec![super::native_menu::Item::new(
                                        strings.matter_open_in_window,
                                        open_win,
                                    )],
                                ))
                                .child(icon_button(
                                    theme,
                                    PeerIconName::Close,
                                    14.0,
                                    26.0,
                                    strings.work_panel_close,
                                    || false,
                                    move || work_panel_open.set(false),
                                )),
                        ),
                )
                .child(workbench_surface_view(
                    theme,
                    locale,
                    &ws_state,
                    workbench_tab,
                    workbench_doc_mode,
                    workbench_diff_mode,
                    None,
                    false,
                    airspace,
                    None,
                    wb_cbs,
                ));
        }
        RightPanelRoute::Overview => {}
    }

    let b_open_m = bridge.clone();
    let ws_open_m = active_ws_id.to_owned();
    provide_context(super::work_panel::Workspace(active_ws_id.to_owned()));
    work_panel_card(
        theme,
        locale,
        active_projection,
        highlighted_matter_id,
        work_expansion,
        move || {
            task_workspace.set(None);
            wide.set(false);
            work_panel_open.set(false);
        },
        Rc::new(move |matter_id: String| {
            task_workspace.set(None);
            highlighted_matter_id.set(Some(matter_id.clone()));
            right_route.set(RightPanelRoute::MatterDetail(matter_id.clone()));
            b_open_m.send_worker_command(AppCommand::LoadMatterDetail {
                workspace_id: ws_open_m.clone(),
                matter_id,
            });
        }),
        Rc::new(move |tab: WorkbenchTabId| {
            task_workspace.set(None);
            workbench_tab.set(tab);
            right_route.set(RightPanelRoute::Workbench(tab));
        }),
        Rc::new(move || {
            automations_open.set(true);
        }),
        Rc::new(move || {
            capabilities_open.set(true);
        }),
    )
}

#[cfg(test)]
mod peek_tests {
    use super::*;

    #[test]
    fn leave_timer_closes_without_further_pointer_events() {
        #[component]
        fn Harness() -> impl IntoElement {
            let mut initial = RosterPeekState::new();
            let generation = initial.on_hover_enter("bot:a", 0);
            assert!(initial.commit_if_current(generation));
            let state = signal(initial);
            view()
                .on_press(move || {
                    state.update(|s| s.on_hover_leave(now_epoch_ms()));
                    schedule_peek_close(state);
                })
                .child(text(move || {
                    if state.get().active_key().is_some() {
                        "open"
                    } else {
                        "closed"
                    }
                }))
        }
        let root = nsh_testing::windowed_root::<Harness>();
        let mut app = nsh_testing::Headless::start(nsh_engine::EngineConfig::new(root)).unwrap();
        app.wait_for("open").unwrap();
        app.press("open").unwrap();
        app.wait_for("closed").unwrap();
    }

    #[test]
    fn open_peek_passes_outside_presses_and_keeps_card_interactive() {
        #[component]
        fn Harness() -> impl IntoElement {
            let pressed = signal("under");
            view()
                .w_full()
                .h_full()
                .child(
                    view()
                        .w(px(100.))
                        .h(px(50.))
                        .on_press(move || pressed.set("outside"))
                        .child(text(move || pressed.get())),
                )
                .child(peek_plane(
                    view()
                        .w(px(80.))
                        .h(px(40.))
                        .on_press(move || pressed.set("inside"))
                        .child(text("card")),
                    PeekPosition::new(signal(76.)),
                    crate::ui::columns::current(),
                ))
        }
        let root = nsh_testing::windowed_root::<Harness>();
        let mut app = nsh_testing::Headless::start(nsh_engine::EngineConfig::new(root)).unwrap();
        app.wait_for("card").unwrap();
        app.press("under").unwrap();
        app.wait_for("outside").unwrap();
        app.press("card").unwrap();
        app.wait_for("inside").unwrap();
    }
}

#[test]
fn project_chat_links_and_composer_share_workspace_even_without_cached_path() {
    let mut snap = RuntimeSnapshot::default();
    let bot: BotListItem = serde_json::from_value(
        serde_json::json!({"workspaceId":"repo","botId":"bot","logicalConversationId":"logical"}),
    )
    .unwrap();
    snap.bots.push(bot);
    for sel in [
        None,
        Some(RosterSelection::Bot("repo".into())),
        Some(RosterSelection::Bot("bot".into())),
    ] {
        assert_eq!(link_workspace(&snap, &sel).unwrap().workspace_id, "repo");
        assert_eq!(active_bot(&snap, &sel).unwrap().workspace_id, "repo");
    }
    assert!(link_workspace(&snap, &Some(RosterSelection::Bot("missing".into()))).is_none());
}

#[test]
fn r45f_chat_matter_link_click_opens_detail_with_zero_error_toast() {
    #[component]
    fn ShellLinkHarness() -> impl IntoElement {
        let bridge = RuntimeBridge::new_isolated();
        let mid_88 = "31a7a66a-b1e3-4a7d-b992-220bb3812f62".to_owned();
        let mid_87 = "1ecc5fe1-35db-4904-9f94-ddfad04ac7b3".to_owned();
        let mut snap = RuntimeSnapshot {
            ready: true,
            connected: true,
            locale: "zh-CN".into(),
            ..Default::default()
        };
        snap.bots.push(BotListItem {
            workspace_id: "ws-dapi".into(),
            bot_id: "bot-dapi".into(),
            name: Some("大皮".into()),
            path: "/tmp/Peer-Agent".into(),
            logical_conversation_id: "conv-dapi".into(),
            ..Default::default()
        });
        snap.conversations.insert(
            "ws-dapi".into(),
            crate::state::ConversationThreadState {
                logical_conversation_id: "conv-dapi".into(),
                messages: vec![crate::rpc::ConversationMessage {
                    id: "msg-1538".into(),
                    role: crate::rpc::ConversationRole::Assistant,
                    content: format!(
                        "[重新启动修复工作](matter:{mid_88})\n\n[#87 系统级排查](#87)"
                    ),
                    ..Default::default()
                }]
                .into(),
                ..Default::default()
            },
        );
        snap.projections.insert(
            "ws-dapi".into(),
            crate::rpc::ProjectionSnapshot {
                items: vec![
                    crate::rpc::MatterProjectionItem {
                        matter_id: mid_88.clone(),
                        number: Some(88),
                        title: "承接 #86 修复失败消息排序和移除".into(),
                        presentation: Some(crate::rpc::MatterPresentationV1 {
                            phase: crate::rpc::MatterPresentationPhase::Running,
                            badge_label: crate::rpc::LocalizedText::new("执行中", "Running"),
                            ..Default::default()
                        }),
                        ..Default::default()
                    },
                    crate::rpc::MatterProjectionItem {
                        matter_id: mid_87.clone(),
                        number: Some(87),
                        title: "追查任务列表与详情状态冲突及多次执行中断".into(),
                        presentation: Some(crate::rpc::MatterPresentationV1 {
                            phase: crate::rpc::MatterPresentationPhase::Queued,
                            badge_label: crate::rpc::LocalizedText::new("未启动", "Not started"),
                            ..Default::default()
                        }),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            },
        );
        snap.matter_details.insert(
            mid_88.clone(),
            crate::rpc::MatterDetailSnapshot {
                workspace_id: "ws-dapi".into(),
                matter_id: mid_88.clone(),
                number: 88,
                title: "承接 #86 修复失败消息排序和移除".into(),
                goal: "承接 #86 未启动的聊天时间线修复".into(),
                status: "in_progress".into(),
                ..Default::default()
            },
        );
        snap.matter_details.insert(
            mid_87.clone(),
            crate::rpc::MatterDetailSnapshot {
                workspace_id: "ws-dapi".into(),
                matter_id: mid_87.clone(),
                number: 87,
                title: "追查任务列表与详情状态冲突及多次执行中断".into(),
                goal: "排查状态冲突".into(),
                status: "pending".into(),
                ..Default::default()
            },
        );
        bridge.update_snapshot(|s| *s = snap.clone());
        let theme = signal(FrostTheme::Paper);
        provide_context(bridge.clone());
        let props = ShellProps {
            initial_snapshot: Some(snap),
            initial_work_panel_open: false,
            shared_theme: Some(theme),
            subscribe_bridge: false,
            ..Default::default()
        };
        peer_shell_with_bridge(props, bridge)
    }

    let root = nsh_testing::windowed_root::<ShellLinkHarness>();
    let mut cfg = nsh_engine::EngineConfig::new(root);
    cfg.viewport = nsh_core::geometry::size(px(1280.0), px(860.0));
    let mut app = nsh_testing::Headless::start(cfg).unwrap();
    app.set_viewport(nsh_core::geometry::size(px(1280.0), px(860.0)))
        .unwrap();
    app.wait_for("重新启动修复工作").unwrap();
    app.wait_for_gone("id:boot-overlay", std::time::Duration::from_secs(4))
        .expect("startup overlay released the controls");
    // Click `matter:<uuid>` link directly via real TextView link hit-test!
    app.press("重新启动修复工作").unwrap();
    app.wait_for("#88 承接 #86 修复失败消息排序和移除").unwrap();
    assert!(
        !app.shows("该文件不在当前助手绑定的工作区目录内，无法直接打开。"),
        "matter: link must route in-app with zero out-of-workspace error toast"
    );
    assert!(
        !app.screen().matches("id:peer-feedback-toast").unwrap(),
        "zero toast should appear on valid matter: link click"
    );
    // Also click `#87` number-ref link and assert it navigates cleanly to #87 with zero toast!
    app.press("#87 系统级排查").unwrap();
    app.wait_for("#87 追查任务列表与详情状态冲突及多次执行中断")
        .unwrap();
    assert!(!app.screen().matches("id:peer-feedback-toast").unwrap());
    // Also verify composer placeholder sits clear of x=0 caret!
    let editor_node = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|n| n.test_id.as_deref() == Some("message-editor"))
        .expect("composer editor must exist");
    let ph_node = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|n| n.test_id.as_deref() == Some("message-editor-placeholder"))
        .expect("composer placeholder overlay must exist");
    assert!(
        ph_node.bounds.origin.x.0 >= editor_node.bounds.origin.x.0 + 5.0,
        "placeholder must be offset >= 5pt right of editor x=0 caret: editor_x={}, ph_x={}",
        editor_node.bounds.origin.x.0,
        ph_node.bounds.origin.x.0
    );
}

#[test]
fn r45f_external_control_matter_dispatch_immediately_shows_in_right_work_scene() {
    let bridge = RuntimeBridge::new_isolated();
    let mut snap = RuntimeSnapshot {
        ready: true,
        connected: true,
        locale: "zh-CN".into(),
        ..Default::default()
    };
    snap.bots.push(BotListItem {
        workspace_id: "ws-dapi".into(),
        bot_id: "bot-dapi".into(),
        name: Some("大皮".into()),
        path: "/tmp/Peer-Agent".into(),
        logical_conversation_id: "conv-dapi".into(),
        ..Default::default()
    });
    snap.projections.insert(
        "ws-dapi".into(),
        crate::rpc::ProjectionSnapshot {
            items: vec![crate::rpc::MatterProjectionItem {
                matter_id: "m-86".into(),
                number: Some(86),
                title: "修复失败消息排序与移除".into(),
                presentation: Some(crate::rpc::MatterPresentationV1 {
                    phase: crate::rpc::MatterPresentationPhase::Queued,
                    badge_label: crate::rpc::LocalizedText::new("未启动", "Not started"),
                    ..Default::default()
                }),
                ..Default::default()
            }],
            ..Default::default()
        },
    );
    bridge.update_snapshot(|s| *s = snap.clone());

    static TEST_BRIDGE_10: std::sync::Mutex<Option<Arc<RuntimeBridge>>> =
        std::sync::Mutex::new(None);
    *TEST_BRIDGE_10.lock().unwrap() = Some(bridge.clone());

    #[component]
    fn RightWorkSceneHarness() -> impl IntoElement {
        let bridge = TEST_BRIDGE_10.lock().unwrap().clone().expect("bridge");
        let snap = bridge.snapshot();
        let theme = signal(FrostTheme::Paper);
        provide_context(bridge.clone());
        let props = ShellProps {
            initial_snapshot: Some(snap),
            initial_work_panel_open: true,
            shared_theme: Some(theme),
            subscribe_bridge: true,
            ..Default::default()
        };
        peer_shell_with_bridge(props, bridge)
    }

    let mut cfg =
        nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<RightWorkSceneHarness>());
    cfg.viewport = nsh_core::geometry::size(px(1280.0), px(860.0));
    let mut app = nsh_testing::Headless::start(cfg).unwrap();
    app.set_viewport(nsh_core::geometry::size(px(1280.0), px(860.0)))
        .unwrap();
    app.wait_for("#86 修复失败消息排序与移除").unwrap();
    assert!(!app.shows("#90 追踪托管提交失败与底层锁根因"));

    // Simulate external control-plane dispatch of new Matter #90 + running Codex worker
    // with ZERO manual bot switch and ZERO refresh click!
    bridge.update_snapshot(|s| {
        s.bots[0]
            .active_workers
            .push(peer_contract::common::ActiveWorkerRow {
                run_id: "run-90".into(),
                session_id: "sess-90".into(),
                follow_up_epoch: 0,
                worker_conversation_id: Some("w-90".into()),
                matter_id: Some("m-90".into()),
                matter_seq: Some(90),
                title: "追踪托管提交失败与底层锁根因".into(),
                status: "running".into(),
                runtime_id: "codex".into(),
                model_id: Some("gpt-6.3-astra".into()),
                started_at: None,
                elapsed_sec: 14,
                is_standalone: false,
            });
        if let Some(proj) = s.projections.get_mut("ws-dapi") {
            proj.wire.generation += 1;
            proj.items.insert(
                0,
                crate::rpc::MatterProjectionItem {
                    matter_id: "m-90".into(),
                    number: Some(90),
                    title: "追踪托管提交失败与底层锁根因".into(),
                    presentation: Some(crate::rpc::MatterPresentationV1 {
                        phase: crate::rpc::MatterPresentationPhase::Running,
                        tone: crate::rpc::MatterPresentationTone::Active,
                        badge_label: crate::rpc::LocalizedText::new("执行中", "Running"),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            );
        }
    });

    app.wait(std::time::Duration::from_millis(120)).unwrap();
    app.wait_for("#90 追踪托管提交失败与底层锁根因").unwrap();
    assert!(
        app.shows("执行中"),
        "newly dispatched Matter must show active running state in right Work Panel automatically"
    );
}

#[test]
fn r45f_flow_error_banner_close_button_unclipped_and_clickable() {
    let bridge = RuntimeBridge::new_isolated();
    let long_jargon_err = "暂时无法同步工作进度 (project.bot.readProjectionV1 · TIMEOUT 等待本机服务超时 — 超长附加说明用于测试窄栏容器内关闭按钮绝不被右边界裁切半边，且绝不裸露内部 RPC 方法名与英文错误码)".to_owned();
    let mut snap = RuntimeSnapshot {
        ready: true,
        connected: true,
        locale: "zh-CN".into(),
        ..Default::default()
    };
    snap.bots.push(BotListItem {
        workspace_id: "ws-dapi".into(),
        bot_id: "bot-dapi".into(),
        name: Some("大皮".into()),
        path: "/tmp/Peer-Agent".into(),
        logical_conversation_id: "conv-dapi".into(),
        ..Default::default()
    });
    bridge.update_snapshot(|s| *s = snap.clone());

    static TEST_BRIDGE_12: std::sync::Mutex<Option<Arc<RuntimeBridge>>> =
        std::sync::Mutex::new(None);
    *TEST_BRIDGE_12.lock().unwrap() = Some(bridge.clone());

    #[component]
    fn FlowErrorBannerHarness() -> impl IntoElement {
        let bridge = TEST_BRIDGE_12.lock().unwrap().clone().expect("bridge");
        let snap = bridge.snapshot();
        let theme = signal(FrostTheme::Paper);
        provide_context(bridge.clone());
        let props = ShellProps {
            initial_snapshot: Some(snap),
            initial_work_panel_open: true,
            shared_theme: Some(theme),
            subscribe_bridge: true,
            ..Default::default()
        };
        peer_shell_with_bridge(props, bridge)
    }

    let mut cfg =
        nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<FlowErrorBannerHarness>());
    cfg.viewport = nsh_core::geometry::size(px(1100.0), px(760.0));
    let mut app = nsh_testing::Headless::start(cfg).unwrap();
    app.set_viewport(nsh_core::geometry::size(px(1100.0), px(760.0)))
        .unwrap();
    app.wait_for_gone("id:boot-overlay", std::time::Duration::from_secs(4))
        .expect("startup overlay released the controls");
    app.wait(std::time::Duration::from_millis(60)).unwrap();

    // Inject raw RPC jargon error into command_error!
    bridge.update_snapshot(|s| {
        s.command_error = Some(long_jargon_err.clone());
    });
    app.wait_for("id:center-notice").unwrap();
    app.wait_for("id:center-notice-close").unwrap();

    // Assert ZERO raw RPC method name or TIMEOUT leaked into rendered UI copy!
    assert!(
        !app.shows("project.bot.readProjectionV1"),
        "raw RPC method name must never render in flow error banner"
    );
    assert!(
        !app.shows("TIMEOUT"),
        "raw TIMEOUT error code must never render in flow error banner"
    );

    // Hard geometry check: close `×` button must stay completely unclipped inside banner!
    let nodes = app.screen().layout_nodes();
    let banner = nodes
        .iter()
        .find(|n| n.test_id.as_deref() == Some("center-notice"))
        .expect("center-notice banner")
        .bounds;
    let close = nodes
        .iter()
        .find(|n| n.test_id.as_deref() == Some("center-notice-close"))
        .expect("center-notice-close button")
        .bounds;
    let banner_right = banner.origin.x.0 + banner.size.width.0;
    let close_right = close.origin.x.0 + close.size.width.0;
    assert!(
        close.size.width.0 >= 24.0,
        "close button width must be >= 24pt (got {:.1}pt)",
        close.size.width.0
    );
    assert!(
        close_right <= banner_right - 6.0,
        "close button right ({close_right:.1}) must sit at least 6pt inside banner right ({banner_right:.1})"
    );

    // Real UI click on `×` must dismiss the banner on the next frame!
    app.press("id:center-notice-close").unwrap();
    app.wait(std::time::Duration::from_millis(80)).unwrap();
    assert!(
        !app.screen().matches("id:center-notice").unwrap(),
        "clicking center-notice-close must dismiss the inline error banner immediately"
    );
}

#[test]
fn r45f_live_streaming_whole_shell_zero_remount_preserves_hover_and_context_popover() {
    use std::sync::atomic::Ordering;

    let probe = crate::ui::runtime_fields::MountProbe::default();
    let bridge = RuntimeBridge::new_isolated();
    let ws = "ws-dapi".to_owned();
    let mut snap = RuntimeSnapshot {
        ready: true,
        connected: true,
        locale: "zh-CN".into(),
        ..Default::default()
    };
    snap.bots.push(BotListItem {
        workspace_id: ws.clone(),
        bot_id: "bot-dapi".into(),
        name: Some("大皮".into()),
        path: "/tmp/Peer-Agent".into(),
        logical_conversation_id: "conv-dapi".into(),
        active_workers: vec![peer_contract::common::ActiveWorkerRow {
            run_id: "run-88".into(),
            session_id: "sess-88".into(),
            follow_up_epoch: 0,
            worker_conversation_id: Some("w-88".into()),
            matter_id: Some("m-88".into()),
            matter_seq: Some(88),
            title: "承接 #86 修复失败消息排序和移除".into(),
            status: "running".into(),
            runtime_id: "codex".into(),
            model_id: Some("gpt-6.3-astra".into()),
            started_at: None,
            elapsed_sec: 10,
            is_standalone: false,
        }],
        ..Default::default()
    });
    snap.conversations.insert(
        ws.clone(),
        crate::state::ConversationThreadState {
            logical_conversation_id: "conv-dapi".into(),
            read: crate::state::reads::Window::ready(),
            messages: vec![
                crate::rpc::ConversationMessage {
                    id: "u-1".into(),
                    role: crate::rpc::ConversationRole::User,
                    content: "开始流式稳态测试".into(),
                    ..Default::default()
                },
                crate::rpc::ConversationMessage {
                    id: "a-1".into(),
                    role: crate::rpc::ConversationRole::Assistant,
                    content: "初始回复".into(),
                    details: crate::rpc::conversation::ReplyDetails {
                        context_used: Some(3_000),
                        context_size: Some(100_000),
                        input: Some(2_000),
                        output: Some(1_000),
                        ..Default::default()
                    },
                    ..Default::default()
                },
            ]
            .into(),
            ..Default::default()
        },
    );
    snap.projections.insert(
        ws.clone(),
        crate::rpc::ProjectionSnapshot {
            items: vec![crate::rpc::MatterProjectionItem {
                matter_id: "m-88".into(),
                number: Some(88),
                title: "承接 #86 修复失败消息排序和移除".into(),
                presentation: Some(crate::rpc::MatterPresentationV1 {
                    phase: crate::rpc::MatterPresentationPhase::Running,
                    badge_label: crate::rpc::LocalizedText::new("执行中", "Running"),
                    ..Default::default()
                }),
                ..Default::default()
            }],
            ..Default::default()
        },
    );
    bridge.update_snapshot(|s| *s = snap.clone());

    static TEST_BRIDGE_15: std::sync::Mutex<Option<Arc<RuntimeBridge>>> =
        std::sync::Mutex::new(None);
    static TEST_PROBE_15: std::sync::Mutex<Option<crate::ui::runtime_fields::MountProbe>> =
        std::sync::Mutex::new(None);
    *TEST_BRIDGE_15.lock().unwrap() = Some(bridge.clone());
    *TEST_PROBE_15.lock().unwrap() = Some(probe.clone());

    #[component]
    fn WholeShellSteadyHarness() -> impl IntoElement {
        let bridge = TEST_BRIDGE_15.lock().unwrap().clone().expect("bridge");
        let probe = TEST_PROBE_15.lock().unwrap().clone().expect("probe");
        provide_context(probe);
        let snap = bridge.snapshot();
        let theme = signal(FrostTheme::Paper);
        provide_context(bridge.clone());
        let props = ShellProps {
            initial_snapshot: Some(snap),
            initial_work_panel_open: true,
            shared_theme: Some(theme),
            subscribe_bridge: true,
            ..Default::default()
        };
        peer_shell_with_bridge(props, bridge)
    }

    let mut cfg =
        nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<WholeShellSteadyHarness>());
    cfg.environment.os = nsh_core::platform::Os::MacOs;
    cfg.viewport = nsh_core::geometry::size(px(1280.0), px(860.0));
    let mut app = nsh_testing::Headless::start(cfg).unwrap();
    app.set_viewport(nsh_core::geometry::size(px(1280.0), px(860.0)))
        .unwrap();
    app.wait_for("id:context-usage").unwrap();
    app.wait_for("3%").unwrap();

    // Hover the 3% context ring and click it to open the context usage popover!
    app.hover("id:context-usage").unwrap();
    app.press("id:context-usage").unwrap();
    app.wait_for("id:context-usage-popover").unwrap();
    assert!(app.shows("3.0K / 100.0K · 3%"));

    let frame_remounts_before =
        crate::ui::runtime_fields::FRAME_REMOUNT_COUNT.load(Ordering::Relaxed);

    // Inject 30 high-frequency live events:
    //  1) turn start ("正在处理...")
    //  2..21) 20 streaming token deltas
    //  22..26) 5 tool step / context usage updates (3% -> 4% -> 5%)
    //  27..29) 3 left-sidebar worker elapsed_sec ticks (11s, 12s, 13s)
    //  30) 2 right-panel projection refreshes + turn completion
    for step in 1..=30u64 {
        let ws_c = ws.clone();
        bridge.update_snapshot(|s| {
            s.generation += 1;
            let conv = s.conversations.entry(ws_c.clone()).or_default();
            if step == 1 {
                conv.live_turn = Some(crate::rpc::LiveTurnStreamState {
                    turn_id: "turn-live-15".into(),
                    reply_text: String::new(),
                    finished: false,
                    telemetry: Some(crate::rpc::conversation::ReplyDetails {
                        context_used: Some(3_000),
                        context_size: Some(100_000),
                        input: Some(2_000),
                        output: Some(10),
                        ..Default::default()
                    }),
                    ..Default::default()
                });
                conv.messages.push(crate::rpc::ConversationMessage {
                    id: "a-live-15".into(),
                    turn_id: Some("turn-live-15".into()),
                    role: crate::rpc::ConversationRole::Assistant,
                    content: String::new(),
                    streaming: true,
                    ..Default::default()
                });
            } else if step <= 21 {
                let txt = format!("流式输出增量段 #{step}：持续验证全壳稳态零闪烁。");
                if let Some(lt) = conv.live_turn.as_mut() {
                    lt.reply_text.push_str(&txt);
                    if let Some(tel) = lt.telemetry.as_mut() {
                        tel.output = Some(10 + step * 5);
                    }
                }
                if let Some(last) = conv.messages.find_mut(|m| m.id == "a-live-15") {
                    last.content.push_str(&txt);
                }
            } else if step <= 26 {
                let ctx_used = if step <= 23 { 4_000 } else { 5_000 };
                if let Some(lt) = conv.live_turn.as_mut()
                    && let Some(tel) = lt.telemetry.as_mut()
                {
                    tel.context_used = Some(ctx_used);
                    tel.output = Some(150 + step * 10);
                }
            } else if step <= 29 {
                if let Some(bot) = s.bots.first_mut()
                    && let Some(w) = bot.active_workers.first_mut()
                {
                    w.elapsed_sec = 10 + (step - 26);
                }
                if (step == 28 || step == 29)
                    && let Some(proj) = s.projections.get_mut(&ws_c)
                {
                    proj.wire.generation += 1;
                }
            } else {
                if let Some(lt) = conv.live_turn.as_mut() {
                    lt.finished = true;
                }
                if let Some(last) = conv.messages.find_mut(|m| m.id == "a-live-15") {
                    last.streaming = false;
                    last.details = crate::rpc::conversation::ReplyDetails {
                        context_used: Some(5_000),
                        context_size: Some(100_000),
                        input: Some(3_000),
                        output: Some(500),
                        ..Default::default()
                    };
                }
            }
        });
        app.wait(std::time::Duration::from_millis(12)).unwrap();
        // Open context popover AND 3% context ring must stay visibly mounted with real
        // unclipped geometry on EVERY SINGLE STEP (zero vanish / zero remount)!
        let pop_layout = app
            .screen()
            .layout("id:context-usage-popover")
            .unwrap()
            .unwrap_or_else(|| {
                panic!("context usage popover vanished unexpectedly at live streaming step {step}!")
            });
        assert!(
            !pop_layout.hidden
                && !pop_layout.clipped
                && pop_layout.bounds.size.width.0 > 200.0
                && pop_layout.bounds.size.height.0 > 100.0,
            "context usage popover geometry degraded at step {step}: {pop_layout:?}"
        );
        let ring_layout = app
            .screen()
            .layout("id:context-usage")
            .unwrap()
            .expect("3% context ring must remain mounted during live streaming");
        assert!(!ring_layout.hidden && ring_layout.bounds.size.width.0 > 10.0);
    }

    // Hard mount-count & continuity assertions:
    assert_eq!(
        crate::ui::runtime_fields::FRAME_REMOUNT_COUNT.load(Ordering::Relaxed),
        frame_remounts_before,
        "FRAME_REMOUNT_COUNT must stay unchanged across 30 live streaming events"
    );
    assert_eq!(
        probe.center_scroll_mounts.load(Ordering::SeqCst),
        1,
        "center_scroll_mounts must remain strictly 1"
    );
    assert_eq!(
        probe.composer_mounts.load(Ordering::SeqCst),
        1,
        "composer_mounts must remain strictly 1"
    );
    assert_eq!(
        probe.context_ring_mounts.load(Ordering::SeqCst),
        1,
        "context_ring_mounts must remain strictly 1 (hover preserved!)"
    );
    assert_eq!(
        probe.runtime_capsule_mounts.load(Ordering::SeqCst),
        1,
        "runtime_capsule_mounts must remain strictly 1"
    );
    assert_eq!(
        probe.context_popover_mounts.load(Ordering::SeqCst),
        1,
        "context_popover_mounts must remain strictly 1 (zero flicker / vanish!)"
    );
    // Percentage updated live in-place from 3% -> 5% while popover stayed open!
    app.wait_for("5%").unwrap();
    assert!(
        app.screen().layout_nodes().iter().any(|n| n
            .text
            .as_ref()
            .is_some_and(|t| t.text.text == "5.0K / 100.0K · 5%")),
        "context popover must update in-place from 3% to 5%"
    );

    // Pressing Escape dismisses the open context popover cleanly on Frame-0!
    app.press_key("Escape").unwrap();
    app.wait(std::time::Duration::from_millis(160)).unwrap();
    assert!(
        app.screen()
            .layout("id:context-usage-popover")
            .unwrap()
            .is_none_or(|l| l.hidden),
        "Escape must close the context popover cleanly"
    );
}

#[test]
fn r45g_mainchat_queue_tray_anti_reordering_edit_delete_send_now_and_zero_remount() {
    use peer_contract::worker_delivery::{
        QueuedAttachmentMeta, WorkerDeliveryEngineKind, WorkerDeliveryTargetKind,
    };
    use std::sync::atomic::Ordering;

    let probe = crate::ui::runtime_fields::MountProbe::default();
    let bridge = RuntimeBridge::new_isolated();
    let ws = "ws-r45g".to_owned();
    let conv = "conv-r45g".to_owned();

    let mut snap = RuntimeSnapshot {
        ready: true,
        connected: true,
        locale: "zh-CN".into(),
        ..Default::default()
    };
    snap.bots.push(BotListItem {
        workspace_id: ws.clone(),
        bot_id: "bot-r45g".into(),
        name: Some("大皮".into()),
        path: "/tmp/Peer-Agent".into(),
        logical_conversation_id: conv.clone(),
        ..Default::default()
    });
    snap.conversations.insert(
        ws.clone(),
        crate::state::ConversationThreadState {
            logical_conversation_id: conv.clone(),
            read: crate::state::reads::Window::ready(),
            live_turn: Some(crate::rpc::LiveTurnStreamState {
                turn_id: "turn-1".into(),
                reply_text: "正在分析第一问…".into(),
                finished: false,
                ..Default::default()
            }),
            messages: vec![
                crate::rpc::ConversationMessage {
                    id: "u-1".into(),
                    role: crate::rpc::ConversationRole::User,
                    content: "问 1：请先梳理主聊防乱序链路".into(),
                    ..Default::default()
                },
                crate::rpc::ConversationMessage {
                    id: "a-1".into(),
                    role: crate::rpc::ConversationRole::Assistant,
                    content: "正在分析第一问…".into(),
                    streaming: true,
                    delivery_state: crate::rpc::DeliveryReceiptState::Responding,
                    ..Default::default()
                },
            ]
            .into(),
            ..Default::default()
        },
    );
    snap.bots[0].profile.registration_id = Some("fixture-registration".into());
    snap.access_revisions.insert(ws.clone(), 1);
    snap.access_policies
        .insert(ws.clone(), crate::rpc::WorkspaceAccessLevel::AskBeforeLocal);
    let _inbox = bridge.test_worker();
    assert!(snap.capture_input_source(&ws).is_some());
    bridge.update_snapshot(|s| *s = snap.clone());

    static TEST_BRIDGE_R45G: std::sync::Mutex<Option<Arc<RuntimeBridge>>> =
        std::sync::Mutex::new(None);
    static TEST_PROBE_R45G: std::sync::Mutex<Option<crate::ui::runtime_fields::MountProbe>> =
        std::sync::Mutex::new(None);
    *TEST_BRIDGE_R45G.lock().unwrap() = Some(bridge.clone());
    *TEST_PROBE_R45G.lock().unwrap() = Some(probe.clone());

    #[component]
    fn QueueTrayHarness() -> impl IntoElement {
        let bridge = TEST_BRIDGE_R45G.lock().unwrap().clone().expect("bridge");
        let probe = TEST_PROBE_R45G.lock().unwrap().clone().expect("probe");
        provide_context(probe);
        let snap = bridge.snapshot();
        let theme = signal(FrostTheme::Paper);
        provide_context(bridge.clone());
        let props = ShellProps {
            initial_snapshot: Some(snap),
            initial_work_panel_open: false,
            shared_theme: Some(theme),
            subscribe_bridge: true,
            ..Default::default()
        };
        peer_shell_with_bridge(props, bridge)
    }

    let mut cfg = nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<QueueTrayHarness>());
    cfg.environment.os = nsh_core::platform::Os::MacOs;
    cfg.viewport = nsh_core::geometry::Size::new(px(1200.0), px(820.0));
    let mut app = nsh_testing::Headless::start(cfg).unwrap();
    app.first_render().unwrap();
    app.wait_for_gone("id:boot-overlay", std::time::Duration::from_secs(4))
        .expect("startup overlay released the controls");
    app.wait_for("问 1：请先梳理主聊防乱序链路").unwrap();

    let has_id = |app: &nsh_testing::Headless, id: &str| {
        app.screen().layout(id).unwrap().is_some_and(|l| !l.hidden)
    };

    // While running with empty draft: `[⏹]` stop is shown, `[↑]` send is NOT shown.
    assert!(has_id(&app, "id:composer-stop"));
    assert!(!has_id(&app, "id:composer-send"));

    let qkey = crate::state::worker_queue::QueueTargetKey::main_chat(ws.clone(), conv.clone());
    let sample_png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+X2dIAAAAASUVORK5CYII=";
    // Enqueue message 1 with an image attachment.
    bridge.worker_queues.optimistic_enqueue(
        &qkey,
        "op-q-1".into(),
        "第一条带图追问".into(),
        vec![QueuedAttachmentMeta {
            id: "att-img-1".into(),
            kind: "image".into(),
            name: "screen.png".into(),
            mime_type: Some("image/png".into()),
            path: None,
            data_url: Some(sample_png.into()),
            size_bytes: Some(68),
        }],
        WorkerDeliveryEngineKind::Peer,
        true,
        1_700_000_001_000,
    );

    // Type message 2 in real composer input while generating -> BOTH `[⏹]` AND `[↑]` must appear side-by-side!
    app.type_text("id:message-editor", "第二条准备编辑")
        .unwrap();
    app.wait(std::time::Duration::from_millis(60)).unwrap();
    assert!(has_id(&app, "id:composer-stop"));
    assert!(has_id(&app, "id:composer-send"));

    // Click `[↑]` -> Frame-0 clears input, NEVER appends into upper chat stream, lands in tray!
    app.press("id:composer-send").unwrap();
    app.wait_for("第二条准备编辑").unwrap();
    assert_eq!(
        app.screen().input_text("id:message-editor").unwrap(),
        Some("")
    );

    // Send message 3 via composer too -> tray count becomes 3!
    app.type_text("id:message-editor", "第三条准备删除")
        .unwrap();
    app.press("id:composer-send").unwrap();
    app.wait_for("第三条准备删除").unwrap();

    // Hard anti-reordering check: upper conversation messages MUST NOT contain any of the 3 queued messages!
    let msgs_in_stream = bridge.snapshot().conversations[&ws].messages.clone();
    for queued_text in ["第一条带图追问", "第二条准备编辑", "第三条准备删除"] {
        assert!(
            !msgs_in_stream
                .iter()
                .any(|m| m.content.contains(queued_text)),
            "anti-reordering violation: `{queued_text}` appeared prematurely in display_rows!"
        );
    }

    // Verify 1:1 tray header + count 3 + subtitle + 28x28 thumbnail!
    assert!(app.shows("排队消息"));
    assert!(app.shows("智能体完成工作后发送"));
    assert!(has_id(&app, "id:queued-messages-count"));
    assert!(has_id(&app, "id:queued-row-thumb"));
    assert!(has_id(&app, "id:queued-row-0"));
    assert!(has_id(&app, "id:queued-row-1"));
    assert!(has_id(&app, "id:queued-row-2"));

    // Stream 30 live deltas while tray is open -> zero remount of ScrollView and Composer!
    for step in 1..=30u32 {
        bridge.update_snapshot(|s| {
            if let Some(c) = s.conversations.get_mut(&ws) {
                let text = format!("正在分析第一问… 增量片段 #{step}");
                if let Some(lt) = c.live_turn.as_mut() {
                    lt.reply_text = text.clone();
                }
                if let Some(last) = c.messages.find_mut(|m| m.id == "a-1") {
                    last.content = text;
                }
            }
        });
        app.wait(std::time::Duration::from_millis(12)).unwrap();
    }
    assert_eq!(probe.center_scroll_mounts.load(Ordering::SeqCst), 1);
    assert_eq!(probe.composer_mounts.load(Ordering::SeqCst), 1);

    // Keep the old three-row setup as a prerequisite. No append or local
    // delete of an unproven optimistic entry, even without a reader.
    app.type_text("id:message-editor", "草稿不丢").unwrap();
    let before = bridge.worker_queues.get(&qkey);
    assert_eq!(before.items.len(), 3);
    assert_eq!(before.items[1].full_text, "第二条准备编辑");
    assert_eq!(before.items[2].full_text, "第三条准备删除");
    assert!(!has_id(&app, "id:queue-draft-blocked"));
    app.press("id:queued-row-1-edit").unwrap();
    app.wait_for("id:queue-draft-blocked").unwrap();
    assert_eq!(bridge.worker_queues.get(&qkey), before);
    assert_eq!(
        app.screen().input_text("id:message-editor").unwrap(),
        Some("草稿不丢")
    );
    app.press("id:queued-row-2-delete").unwrap();
    assert_eq!(bridge.worker_queues.get(&qkey), before);
    assert_eq!(
        app.screen().input_text("id:message-editor").unwrap(),
        Some("草稿不丢")
    );

    // Send Now must not synthesize an ordinary send or acceptance before a receipt.
    app.press("id:queued-row-0-send-now").unwrap();
    app.wait(std::time::Duration::from_millis(80)).unwrap();
    assert!(has_id(&app, "id:queued-messages-tray"));
    bridge
        .worker_queues
        .apply_delta(peer_contract::worker_delivery::QueueDeltaNotification {
            workspace_id: ws.clone(),
            target_kind: WorkerDeliveryTargetKind::MainChat,
            target_id: conv.clone(),
            revision: 80,
            items: vec![],
            ..Default::default()
        });

    // Verify ClaudeCode row `→` never kills turn silently and reveals explicit interrupt confirmation chip!
    bridge.worker_queues.optimistic_enqueue(
        &qkey,
        "op-q-claude".into(),
        "Claude 队列优先项".into(),
        Vec::new(),
        WorkerDeliveryEngineKind::ClaudeCode,
        false,
        1_700_000_002_000,
    );
    app.wait_for("Claude 队列优先项").unwrap();
    app.press("id:queued-row-0-send-now").unwrap();
    app.wait_for("中断当前并立即发").unwrap();
    assert!(has_id(&app, "id:queued-row-0-interrupt-now"));

    // Simulate turn completion -> FIFO dequeue lands strictly BELOW finished assistant reply (问1 → 答1 → 问2)!
    bridge
        .worker_queues
        .apply_delta(peer_contract::worker_delivery::QueueDeltaNotification {
            workspace_id: ws.clone(),
            target_kind: WorkerDeliveryTargetKind::MainChat,
            target_id: conv.clone(),
            current_epoch: 1,
            head_state: "settled".into(),
            items: Vec::new(),
            engine_kind: WorkerDeliveryEngineKind::Peer,
            supports_mid_turn_steer: true,
            can_steer_live: false,
            revision: 99,
            ..Default::default()
        });
    bridge.update_snapshot(|s| {
        if let Some(c) = s.conversations.get_mut(&ws) {
            c.live_turn = None;
            if let Some(last) = c.messages.find_mut(|m| m.id == "a-1") {
                last.content = "答 1：第一问已完成".into();
                last.streaming = false;
                last.delivery_state = crate::rpc::DeliveryReceiptState::default();
            }
            c.messages.push(crate::rpc::ConversationMessage {
                id: "u-2".into(),
                role: crate::rpc::ConversationRole::User,
                content: "Claude 队列优先项".into(),
                ..Default::default()
            });
        }
    });
    app.wait_for("答 1：第一问已完成").unwrap();
    assert!(!has_id(&app, "id:queued-messages-tray"));
    let final_msgs: Vec<String> = bridge.snapshot().conversations[&ws]
        .messages
        .iter()
        .map(|m| m.content.clone())
        .collect();
    assert_eq!(
        final_msgs,
        vec![
            "问 1：请先梳理主聊防乱序链路".to_owned(),
            "答 1：第一问已完成".to_owned(),
            "Claude 队列优先项".to_owned(),
        ]
    );
    assert_eq!(probe.center_scroll_mounts.load(Ordering::SeqCst), 1);
    assert_eq!(probe.composer_mounts.load(Ordering::SeqCst), 1);
}

#[test]
fn r45h_multi_step_tool_turn_strictly_single_processing_indicator() {
    use std::sync::atomic::Ordering;

    let probe = crate::ui::runtime_fields::MountProbe::default();
    let bridge = RuntimeBridge::new_isolated();
    let ws = "ws-r45h-dedup".to_owned();
    let conv = "conv-r45h-dedup".to_owned();

    let mut snap = RuntimeSnapshot {
        ready: true,
        connected: true,
        locale: "zh-CN".into(),
        ..Default::default()
    };
    snap.bots.push(BotListItem {
        workspace_id: ws.clone(),
        bot_id: "bot-r45h".into(),
        name: Some("大皮".into()),
        path: "/tmp/Peer-Agent".into(),
        logical_conversation_id: conv.clone(),
        active_runtime_binding: Some(crate::rpc::RuntimeBinding {
            kind: "acp".into(),
            acp_product_id: Some("antigravity-acp".into()),
            instance_id: Some("antigravity-acp-default".into()),
            model: Some("gemini-4-neon".into()),
            effort: Some("xhigh".into()),
            ..Default::default()
        }),
        ..Default::default()
    });
    snap.conversations.insert(
        ws.clone(),
        crate::state::ConversationThreadState {
            logical_conversation_id: conv.clone(),
            read: crate::state::reads::Window::ready(),
            active_runtime: Some(crate::rpc::RuntimeBinding {
                kind: "acp".into(),
                acp_product_id: Some("antigravity-acp".into()),
                instance_id: Some("antigravity-acp-default".into()),
                model: Some("gemini-4-neon".into()),
                effort: Some("xhigh".into()),
                ..Default::default()
            }),
            messages: vec![crate::rpc::ConversationMessage {
                id: "inp-r45h-1".into(),
                input_id: Some("inp-r45h-1".into()),
                role: crate::rpc::ConversationRole::User,
                content: "继续清理一下任务书".into(),
                delivery_state: crate::rpc::DeliveryReceiptState::Sending,
                ..Default::default()
            }]
            .into(),
            ..Default::default()
        },
    );
    bridge.update_snapshot(|s| *s = snap.clone());

    static TEST_BRIDGE_R45H_DEDUP: std::sync::Mutex<Option<Arc<RuntimeBridge>>> =
        std::sync::Mutex::new(None);
    static TEST_PROBE_R45H_DEDUP: std::sync::Mutex<Option<crate::ui::runtime_fields::MountProbe>> =
        std::sync::Mutex::new(None);
    *TEST_BRIDGE_R45H_DEDUP.lock().unwrap() = Some(bridge.clone());
    *TEST_PROBE_R45H_DEDUP.lock().unwrap() = Some(probe.clone());

    #[component]
    fn DedupProcessingHarness() -> impl IntoElement {
        let bridge = TEST_BRIDGE_R45H_DEDUP
            .lock()
            .unwrap()
            .clone()
            .expect("bridge");
        let probe = TEST_PROBE_R45H_DEDUP
            .lock()
            .unwrap()
            .clone()
            .expect("probe");
        provide_context(probe);
        let snap = bridge.snapshot();
        let theme = signal(FrostTheme::Paper);
        provide_context(bridge.clone());
        let props = ShellProps {
            initial_snapshot: Some(snap),
            initial_work_panel_open: false,
            shared_theme: Some(theme),
            subscribe_bridge: true,
            ..Default::default()
        };
        peer_shell_with_bridge(props, bridge)
    }

    let mut cfg =
        nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<DedupProcessingHarness>());
    cfg.environment.os = nsh_core::platform::Os::MacOs;
    cfg.viewport = nsh_core::geometry::Size::new(px(1200.0), px(820.0));
    let mut app = nsh_testing::Headless::start(cfg).unwrap();
    app.first_render().unwrap();
    app.wait_for("继续清理一下任务书").unwrap();

    let count_processing_nodes = |app: &nsh_testing::Headless| -> usize {
        app.screen()
            .layout_nodes()
            .iter()
            .filter(|n| {
                !n.hidden
                    && n.text
                        .as_ref()
                        .is_some_and(|t| t.text.text.contains("正在处理"))
            })
            .count()
    };

    // Step 0: Projection switches to `Preparing` (creates `processing:inp-r45h-1` row).
    bridge.update_snapshot(|s| {
        if let Some(c) = s.conversations.get_mut(&ws) {
            c.messages.push(crate::rpc::ConversationMessage {
                id: "processing:inp-r45h-1".into(),
                role: crate::rpc::ConversationRole::Assistant,
                content: String::new(),
                streaming: true,
                delivery_state: crate::rpc::DeliveryReceiptState::Responding,
                ..Default::default()
            });
            if let Some(u) = c.messages.find_mut(|m| m.id == "inp-r45h-1") {
                u.delivery_state = crate::rpc::DeliveryReceiptState::Responding;
            }
        }
    });
    app.wait_for("正在处理…").unwrap();
    assert_eq!(
        count_processing_nodes(&app),
        1,
        "Step 0 (optimistic Preparing) must show strictly 1 正在处理 indicator"
    );

    // Steps 1..=12: ACP multi-step tool loop with thought chunks, empty intermediate rows,
    // and interleaved `merge_conversation_page` (`ordered::load`) refreshes.
    let mut segments: Vec<serde_json::Value> = Vec::new();
    for step in 1..=12u32 {
        segments.push(serde_json::json!({
            "kind": "tool",
            "id": format!("call-{step}"),
            "name": format!("peer matter read {} --json", 80 + step),
            "status": if step == 12 { "running" } else { "completed" },
            "durationMs": 120 + step * 35,
            "trace": {
                "verb": "bash",
                "commandPreview": format!("peer matter read {} --json", 80 + step),
            }
        }));
        let act = crate::rpc::BotActivityNotification::from_params(&serde_json::json!({
            "workspaceId": ws,
            "status": "active",
            "activity": {
                "turnId": "turn-r45h-1",
                "conversationId": conv,
                "phase": "thinking",
                "revision": step,
                "elapsedMs": step * 900,
                "replyText": "",
                "replyTo": ["inp-r45h-1"],
                "segments": segments,
            }
        }))
        .unwrap();
        bridge.update_snapshot(|s| {
            crate::state::merge_bot_activity(s, act.clone());
            // Simulate pathological duplicate empty streaming rows & `ordered::load` snapshots.
            if step % 3 == 0 {
                let page = crate::rpc::decode_read_conversation(
                    serde_json::from_value(serde_json::json!({
                        "ok": true,
                        "messages": [
                            {
                                "id": "inp-r45h-1",
                                "inputId": "inp-r45h-1",
                                "kind": "user_input",
                                "content": "继续清理一下任务书"
                            }
                        ]
                    }))
                    .unwrap(),
                );
                if let Some(c) = s.conversations.get_mut(&ws) {
                    crate::state::merge_conversation_page(c, page, false);
                    c.messages.push(crate::rpc::ConversationMessage {
                        id: "processing:inp-r45h-1".into(),
                        role: crate::rpc::ConversationRole::Assistant,
                        content: String::new(),
                        streaming: true,
                        delivery_state: crate::rpc::DeliveryReceiptState::Responding,
                        ..Default::default()
                    });
                }
            }
        });
        app.wait(std::time::Duration::from_millis(30)).unwrap();
        assert_eq!(
            count_processing_nodes(&app),
            1,
            "Step {step} (multi-step tool loop with empty replyText) must render strictly 1 正在处理 indicator"
        );
    }

    // Step 13: First visible reply text streams -> `正在处理` MUST immediately disappear (`count == 0`).
    let text_act = crate::rpc::BotActivityNotification::from_params(&serde_json::json!({
        "workspaceId": ws,
        "status": "active",
        "activity": {
            "turnId": "turn-r45h-1",
            "conversationId": conv,
            "phase": "responding",
            "revision": 13,
            "elapsedMs": 12400,
            "replyText": "已完成 12 份任务书核对与清理。",
            "replyTo": ["inp-r45h-1"],
            "segments": segments,
        }
    }))
    .unwrap();
    bridge.update_snapshot(|s| crate::state::merge_bot_activity(s, text_act));
    app.wait_for("已完成 12 份任务书核对与清理。").unwrap();
    assert_eq!(
        count_processing_nodes(&app),
        0,
        "Step 13 (visible reply text streaming) must render 0 正在处理 indicators"
    );

    // Turn settled -> strictly 0 `正在处理` indicators and zero remounts!
    let done_act = crate::rpc::BotActivityNotification::from_params(&serde_json::json!({
        "workspaceId": ws,
        "status": "idle",
        "activity": {
            "turnId": "turn-r45h-1",
            "conversationId": conv,
            "phase": "completed",
            "revision": 14,
            "elapsedMs": 13200,
            "replyText": "已完成 12 份任务书核对与清理。",
            "replyTo": ["inp-r45h-1"],
            "finishedAt": "2026-12-26T00:40:15Z",
            "segments": segments,
        }
    }))
    .unwrap();
    bridge.update_snapshot(|s| crate::state::merge_bot_activity(s, done_act));
    app.wait(std::time::Duration::from_millis(40)).unwrap();
    assert_eq!(
        count_processing_nodes(&app),
        0,
        "Settled turn must render 0 正在处理 indicators"
    );
    assert_eq!(probe.center_scroll_mounts.load(Ordering::SeqCst), 1);
    assert_eq!(probe.composer_mounts.load(Ordering::SeqCst), 1);
}

#[test]
fn r45h_queue_tray_edit_with_image_attachment_and_resend_during_tool_steps_stays_in_tray() {
    use peer_contract::worker_delivery::WorkerDeliveryEngineKind;
    use std::sync::atomic::Ordering;

    let probe = crate::ui::runtime_fields::MountProbe::default();
    let bridge = RuntimeBridge::new_isolated();
    let ws = "ws-r45h-queue-edit".to_owned();
    let conv = "conv-r45h-queue-edit".to_owned();

    #[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
    let owner = crate::ui::queue_fixture::owner::QueueOwner::new(&ws, &conv);
    #[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
    let conv = owner.logical.clone();
    let mut snap = RuntimeSnapshot {
        generation: 1,
        ready: true,
        connected: true,
        locale: "zh-CN".into(),
        ..Default::default()
    };
    snap.bots.push(BotListItem {
        workspace_id: ws.clone(),
        bot_id: "bot-r45h-q".into(),
        name: Some("大皮".into()),
        path: "/tmp/Peer-Agent".into(),
        logical_conversation_id: conv.clone(),
        active_runtime_binding: Some(crate::rpc::RuntimeBinding {
            kind: "acp".into(),
            acp_product_id: Some("antigravity-acp".into()),
            instance_id: Some("antigravity-acp-default".into()),
            model: Some("gemini-4-neon".into()),
            effort: Some("xhigh".into()),
            ..Default::default()
        }),
        ..Default::default()
    });
    let sample_png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+X2dIAAAAASUVORK5CYII=";
    snap.conversations.insert(
        ws.clone(),
        crate::state::ConversationThreadState {
            logical_conversation_id: conv.clone(),
            read: crate::state::reads::Window::ready(),
            active_runtime: Some(crate::rpc::RuntimeBinding {
                kind: "acp".into(),
                acp_product_id: Some("antigravity-acp".into()),
                instance_id: Some("antigravity-acp-default".into()),
                model: Some("gemini-4-neon".into()),
                effort: Some("xhigh".into()),
                ..Default::default()
            }),
            live_turn: Some(crate::rpc::LiveTurnStreamState {
                turn_id: "turn-step-54".into(),
                reply_text: String::new(),
                finished: false,
                ..Default::default()
            }),
            draft_attachments: vec![crate::rpc::ComposerAttachmentPayload {
                id: "shot-0041".into(),
                name: "screenshot-0041.png".into(),
                mime_type: "image/png".into(),
                size_bytes: peer_contract::AttachmentByteSize(Some(68)),
                kind: crate::rpc::AttachmentKind::Image,
                local_path: Some("/tmp/untrusted-pasted-screenshot.png".into()),
                data_url: Some(sample_png.into()),
                ..Default::default()
            }],
            messages: vec![
                crate::rpc::ConversationMessage {
                    id: "u-54".into(),
                    role: crate::rpc::ConversationRole::User,
                    content: "继续清理一下任务书".into(),
                    delivery_state: crate::rpc::DeliveryReceiptState::Responding,
                    ..Default::default()
                },
                crate::rpc::ConversationMessage {
                    id: "live:turn-step-54".into(),
                    turn_id: Some("turn-step-54".into()),
                    role: crate::rpc::ConversationRole::Assistant,
                    content: String::new(),
                    streaming: true,
                    delivery_state: crate::rpc::DeliveryReceiptState::Responding,
                    quiet_steps: (1..=54)
                        .map(|i| crate::rpc::QuietStepItem {
                            id: format!("step-{i}"),
                            tool_name: format!("peer matter read {i} --json"),
                            status: if i == 54 {
                                crate::rpc::QuietStepStatus::Running
                            } else {
                                crate::rpc::QuietStepStatus::Done
                            },
                            ..Default::default()
                        })
                        .collect(),
                    ..Default::default()
                },
            ]
            .into(),
            ..Default::default()
        },
    );
    snap.bots[0].profile.registration_id = Some("fixture-registration".into());
    snap.access_revisions.insert(ws.clone(), 1);
    snap.access_policies
        .insert(ws.clone(), crate::rpc::WorkspaceAccessLevel::AskBeforeLocal);
    #[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
    owner.mount(&mut snap);
    assert!(snap.capture_input_source(&ws).is_some());
    bridge.update_snapshot(|s| *s = snap.clone());
    #[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
    owner.attach_view(&bridge);
    #[cfg(not(any(feature = "local-acceptance", feature = "local-daily")))]
    let _inbox = bridge.test_worker();
    #[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
    let mut project = {
        let mut inbox = bridge.test_worker();
        let b = bridge.clone();
        move || {
            let mut sends = 0;
            while let Ok(cmd) = inbox.try_recv() {
                match &cmd {
                    crate::state::AppCommand::SendBotMessage { .. } => {
                        sends += 1;
                        owner.project_command(
                            &b,
                            &cmd,
                            peer_store::matter::v11::DeliveryEngineKind::Acp,
                        );
                    }
                    crate::state::AppCommand::StopBotResponse { .. } => {
                        panic!("follow-up stopped current reply")
                    }
                    _ => {}
                }
            }
            assert_eq!(sends, 1);
        }
    };

    static TEST_BRIDGE_R45H_Q: std::sync::Mutex<Option<Arc<RuntimeBridge>>> =
        std::sync::Mutex::new(None);
    static TEST_PROBE_R45H_Q: std::sync::Mutex<Option<crate::ui::runtime_fields::MountProbe>> =
        std::sync::Mutex::new(None);
    *TEST_BRIDGE_R45H_Q.lock().unwrap() = Some(bridge.clone());
    *TEST_PROBE_R45H_Q.lock().unwrap() = Some(probe.clone());

    #[component]
    fn QueueEditResendHarness() -> impl IntoElement {
        let bridge = TEST_BRIDGE_R45H_Q.lock().unwrap().clone().expect("bridge");
        let probe = TEST_PROBE_R45H_Q.lock().unwrap().clone().expect("probe");
        provide_context(probe);
        let snap = bridge.snapshot();
        let theme = signal(FrostTheme::Paper);
        provide_context(bridge.clone());
        let props = ShellProps {
            initial_snapshot: Some(snap),
            initial_work_panel_open: false,
            shared_theme: Some(theme),
            subscribe_bridge: true,
            ..Default::default()
        };
        peer_shell_with_bridge(props, bridge)
    }

    let mut cfg =
        nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<QueueEditResendHarness>());
    cfg.environment.os = nsh_core::platform::Os::MacOs;
    cfg.viewport = nsh_core::geometry::Size::new(px(1200.0), px(820.0));
    let mut app = nsh_testing::Headless::start(cfg).unwrap();
    app.first_render().unwrap();
    app.wait_for_gone("id:boot-overlay", std::time::Duration::from_secs(4))
        .expect("startup overlay released the controls");
    app.wait_for("继续清理一下任务书").unwrap();

    let has_id = |app: &nsh_testing::Headless, id: &str| {
        app.screen().layout(id).unwrap().is_some_and(|l| !l.hidden)
    };
    let qkey = crate::state::worker_queue::QueueTargetKey::main_chat(ws.clone(), conv.clone());

    // Step 1: Stop CTA `[⏹]` is active during step 54; type follow-up with the pasted screenshot & send.
    assert!(has_id(&app, "id:composer-stop"));
    app.type_text(
        "id:message-editor",
        "这个隐藏吧，或者合并到左侧的机器人的名称那里",
    )
    .unwrap();
    app.wait(std::time::Duration::from_millis(40)).unwrap();
    app.press("id:composer-send").unwrap();
    // The queue and editor are separate subscribers. Require the original
    // draft before every handoff and both projections after its receipt.
    #[cfg(not(any(feature = "local-acceptance", feature = "local-daily")))]
    let mut project = || {};
    let check_handoff = |app: &mut nsh_testing::Headless, project: &mut dyn FnMut()| {
        #[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
        assert_eq!(
            app.screen().input_text("id:message-editor").unwrap(),
            Some("这个隐藏吧，或者合并到左侧的机器人的名称那里")
        );
        project();
        app.wait_for("排队消息").unwrap();
        app.wait_until(
            "verified custody clears this draft",
            std::time::Duration::from_secs(1),
            |screen| matches!(screen.input_text("id:message-editor"), Ok(Some(""))),
        )
        .unwrap();
        assert_eq!(
            app.screen().input_text("id:message-editor").unwrap(),
            Some("")
        );
    };
    check_handoff(&mut app, &mut project);

    // Assert landed in tray with thumbnail intact, local_path stripped (inline data_url kept), and 0 bubbles in display_rows!
    assert!(has_id(&app, "id:queued-messages-tray"));
    assert!(has_id(&app, "id:queued-row-thumb"));
    let first_state = bridge.worker_queues.get(&qkey);
    assert_eq!(first_state.items.len(), 1);
    assert_eq!(
        first_state.items[0].engine_kind,
        WorkerDeliveryEngineKind::Acp
    );
    assert_eq!(first_state.items[0].attachments.len(), 1);
    assert!(first_state.items[0].attachments[0].data_url.is_some());
    assert!(first_state.items[0].attachments[0].path.is_none());
    assert!(
        !bridge.snapshot().conversations[&ws]
            .display_rows()
            .iter()
            .any(|m| m.content.contains("这个隐藏吧"))
    );

    // Step 2: Repeat `✎` Edit -> advance ACP tool step (54 -> 55 -> 56 -> 57, zero replyText) -> re-send 3 consecutive times!
    for round in 1..=3u32 {
        app.wait_for("id:queued-row-0-edit").unwrap();
        app.press("id:queued-row-0-edit").unwrap();
        app.wait_for_gone("id:queued-messages-tray", std::time::Duration::from_secs(1))
            .unwrap();
        assert!(
            !has_id(&app, "id:queued-messages-tray"),
            "round {round}: tray must clear after clicking ✎"
        );
        // A queue notification can retire the row before the editor's
        // withdraw callback runs. Assert both effects, in either order.
        app.wait_until(
            "withdrawal restores the message to its original editor",
            std::time::Duration::from_secs(1),
            |screen| {
                matches!(screen.input_text("id:message-editor"), Ok(Some(text)) if !text.is_empty())
            },
        )
        .unwrap();
        let restored = app
            .screen()
            .input_text("id:message-editor")
            .unwrap()
            .unwrap_or_default()
            .to_owned();
        assert!(
            restored == "这个隐藏吧，或者合并到左侧的机器人的名称那里",
            "round {round}: draft must restore text, got {restored:?}"
        );

        // Advance ACP tool step gap with empty replyText (54 -> 55 -> 56 -> 57).
        bridge.update_snapshot(|s| {
            if let Some(c) = s.conversations.get_mut(&ws)
                && let Some(live) = c.messages.find_mut(|m| m.id == "live:turn-step-54")
            {
                live.quiet_steps.push(crate::rpc::QuietStepItem {
                    id: format!("step-{}", 54 + round),
                    tool_name: format!("peer worktree list --json #{round}"),
                    status: crate::rpc::QuietStepStatus::Running,
                    ..Default::default()
                });
            }
        });
        app.wait(std::time::Duration::from_millis(40)).unwrap();
        assert!(has_id(&app, "id:composer-stop"));

        // Re-send alternating `[↑]` button and `Enter` key!
        if round % 2 == 1 {
            app.press("id:composer-send").unwrap();
        } else {
            app.press_key("Enter").unwrap();
        }
        check_handoff(&mut app, &mut project);

        assert!(
            has_id(&app, "id:queued-messages-tray"),
            "round {round}: resent message MUST return to 排队消息 tray!"
        );
        assert!(
            has_id(&app, "id:queued-row-thumb"),
            "round {round}: image thumbnail MUST remain intact!"
        );
        let qstate = bridge.worker_queues.get(&qkey);
        assert_eq!(
            qstate.items.len(),
            1,
            "round {round}: queue count must be 1"
        );
        assert_eq!(
            qstate.items[0].attachments.len(),
            1,
            "round {round}: image attachment must stay attached"
        );
        assert!(qstate.items[0].attachments[0].data_url.is_some());
        let stream_rows = bridge.snapshot().conversations[&ws].display_rows();
        assert!(
            !stream_rows.iter().any(|m| m.content.contains("这个隐藏吧")
                || m.delivery_state == crate::rpc::DeliveryReceiptState::Queued),
            "round {round}: ZERO premature 排队中 bubbles allowed in display_rows!"
        );
    }

    assert_eq!(probe.center_scroll_mounts.load(Ordering::SeqCst), 1);
    assert_eq!(probe.composer_mounts.load(Ordering::SeqCst), 1);
}

#[test]
fn r46_paused_queue_after_stop_renders_resume_button_and_dispatches_resume_queue() {
    use peer_contract::worker_delivery::{
        ExecutionSlotPhaseWire, QueueDeltaNotification, QueueDrainPolicyWire, QueuedMessageItem,
        WorkerDeliveryEngineKind, WorkerDeliveryTargetKind,
    };
    use std::sync::atomic::Ordering;

    let probe = crate::ui::runtime_fields::MountProbe::default();
    let bridge = RuntimeBridge::new_isolated();
    let ws = "ws-r46-paused".to_owned();
    let mut core = crate::ui::queue_fixture::QueueCore::new(&ws, "conv-r46-paused");
    crate::ui::queue_fixture::prepare_list(&core, &ws);
    let conv = core.logical.clone();
    let qkey = crate::state::worker_queue::QueueTargetKey::main_chat(ws.clone(), conv.clone());

    let mut snap = RuntimeSnapshot {
        generation: 1,
        ready: true,
        connected: true,
        locale: "zh-CN".into(),
        ..Default::default()
    };
    snap.bots.push(BotListItem {
        workspace_id: ws.clone(),
        bot_id: "bot-r46".into(),
        name: Some("大皮".into()),
        path: "/tmp/Peer-Agent".into(),
        logical_conversation_id: conv.clone(),
        ..Default::default()
    });
    snap.edits.source.attachment = 1;
    snap.bots[0].profile.registration_id = Some(core.registration.clone());
    let (access, revision) = core.read_policy_before_mount(&ws);
    assert_eq!(access, crate::rpc::WorkspaceAccessLevel::AskBeforeLocal);
    snap.access_policies.insert(ws.clone(), access);
    snap.access_revisions.insert(ws.clone(), revision);
    assert!(snap.capture_input_source(&ws).is_some());
    snap.conversations.insert(
        ws.clone(),
        crate::state::ConversationThreadState {
            logical_conversation_id: conv.clone(),
            read: crate::state::reads::Window::ready(),
            messages: vec![crate::rpc::ConversationMessage {
                id: "u-1".into(),
                role: crate::rpc::ConversationRole::User,
                content: "第一轮任务".into(),
                ..Default::default()
            }]
            .into(),
            ..Default::default()
        },
    );
    bridge.update_snapshot(|s| *s = snap.clone());

    bridge.worker_queues.apply_delta(QueueDeltaNotification {
        workspace_id: ws.clone(),
        target_kind: WorkerDeliveryTargetKind::MainChat,
        target_id: conv.clone(),
        engine_kind: WorkerDeliveryEngineKind::Acp,
        supports_mid_turn_steer: false,
        can_steer_live: false,
        head_state: "idle".into(),
        current_epoch: 1,
        revision: 1,
        items: vec![QueuedMessageItem {
            queue_id: "q-paused-1".into(),
            target_kind: WorkerDeliveryTargetKind::MainChat,
            target_id: conv.clone(),
            seq: 1,
            priority_rank: 0,
            preview_text: "等我确认后再发的追问".into(),
            full_text: "等我确认后再发的追问".into(),
            attachment_count: 0,
            attachments: Vec::new(),
            created_at_ms: 1_700_000_000_000,
            can_steer_live: false,
            supports_mid_turn_steer: false,
            engine_kind: WorkerDeliveryEngineKind::Acp,
            status: "queued".into(),
            version: 1,
        }],
        slot_phase: Some(ExecutionSlotPhaseWire::Idle),
        active_turn_id: None,
        has_visible_text: Some(false),
        drain_policy: Some(QueueDrainPolicyWire::PausedAfterStop),
        drain_pause_reason: Some("user_stop".into()),
        state_revision: Some(10),
        background: Some(Default::default()),
    });

    static TEST_BRIDGE_R46_PAUSED: std::sync::Mutex<Option<Arc<RuntimeBridge>>> =
        std::sync::Mutex::new(None);
    static TEST_PROBE_R46_PAUSED: std::sync::Mutex<Option<crate::ui::runtime_fields::MountProbe>> =
        std::sync::Mutex::new(None);
    *TEST_BRIDGE_R46_PAUSED.lock().unwrap() = Some(bridge.clone());
    *TEST_PROBE_R46_PAUSED.lock().unwrap() = Some(probe.clone());

    #[component]
    fn PausedQueueHarness() -> impl IntoElement {
        let bridge = TEST_BRIDGE_R46_PAUSED.lock().unwrap().clone().unwrap();
        let probe = TEST_PROBE_R46_PAUSED.lock().unwrap().clone().unwrap();
        provide_context(probe);
        let snap = bridge.snapshot();
        let theme = signal(FrostTheme::Paper);
        provide_context(bridge.clone());
        let props = ShellProps {
            initial_snapshot: Some(snap),
            initial_work_panel_open: false,
            shared_theme: Some(theme),
            subscribe_bridge: true,
            ..Default::default()
        };
        peer_shell_with_bridge(props, bridge)
    }

    let mut cfg = nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<PausedQueueHarness>());
    cfg.environment.os = nsh_core::platform::Os::MacOs;
    cfg.viewport = nsh_core::geometry::Size::new(px(1200.0), px(820.0));
    let mut app = nsh_testing::Headless::start(cfg).unwrap();
    app.first_render().unwrap();
    app.wait_for_gone("id:boot-overlay", std::time::Duration::from_secs(4))
        .expect("startup must release the resume control before the first press");
    let has_id =
        |app: &nsh_testing::Headless, sel: &str| app.screen().layout(sel).ok().flatten().is_some();
    app.wait_for("已停止 · 排队消息已暂停").unwrap();
    app.wait_for("继续发送").unwrap();
    assert!(has_id(&app, "id:queued-messages-resume"));
    assert!(has_id(&app, "id:composer-send"));
    assert!(!has_id(&app, "id:composer-stop"));

    app.press("id:queued-messages-resume").unwrap();
    app.wait(std::time::Duration::from_millis(40)).unwrap();
    let stopped = bridge.worker_queues.get(&qkey);
    assert_eq!(stopped.state_revision, 10);
    assert!(stopped.is_paused() && stopped.has_authoritative_projection());
    let items = stopped.items;
    // Attach after the offline click. Mount hydration must not mask a lost gap read.
    #[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
    let reader = core.attach_list_view(&bridge);
    #[cfg(not(any(feature = "local-acceptance", feature = "local-daily")))]
    let reader = {
        core.attach(&bridge);
        core.rpc.clone()
    };
    let project = |core: &crate::ui::queue_fixture::QueueCore, rev, policy, items| {
        let delta = QueueDeltaNotification {
            workspace_id: ws.clone(),
            target_kind: WorkerDeliveryTargetKind::MainChat,
            target_id: conv.clone(),
            engine_kind: WorkerDeliveryEngineKind::Acp,
            head_state: "idle".into(),
            current_epoch: 1,
            revision: rev,
            items,
            slot_phase: Some(ExecutionSlotPhaseWire::Idle),
            has_visible_text: Some(false),
            drain_policy: Some(policy),
            background: Some(Default::default()),
            state_revision: Some(rev),
            ..Default::default()
        };
        core.rt
            .block_on(crate::state::dispatch_test_notification(
                &reader,
                &bridge,
                peer_contract::registry::WORKER_QUEUE_DELTA,
                serde_json::to_value(delta).unwrap(),
            ))
            .unwrap();
    };
    // A click, lost response, legacy snapshot or conflicting same revision cannot grant resume.
    for rev in [0, 9, 10] {
        project(&core, rev, QueueDrainPolicyWire::Auto, vec![]);
        assert_eq!(
            bridge.worker_queues.get(&qkey).drain_policy,
            QueueDrainPolicyWire::PausedAfterStop
        );
        assert_eq!(bridge.worker_queues.get(&qkey).items, items);
    }
    project(&core, 11, QueueDrainPolicyWire::Auto, items.clone());
    let pending = bridge.worker_queues.get(&qkey);
    assert!(pending.needs_refresh);
    assert_eq!(pending.refresh_floor, 11);
    assert_eq!(pending.state_revision, 10);
    assert_eq!(pending.queued_count(), None);
    assert_eq!(pending.drain_policy, QueueDrainPolicyWire::PausedAfterStop);
    assert_eq!(pending.items, items);
    app.wait_for("正在等待完整队列").unwrap();
    assert!(app.shows("数量待核对"));

    core.forward(Some(&qkey));
    app.wait_for("现在 1 条").unwrap();
    let refreshed = bridge.worker_queues.get(&qkey);
    assert!(refreshed.has_authoritative_projection());
    assert_eq!(refreshed.state_revision, 11);
    assert_eq!(refreshed.queued_count(), Some(1));
    assert_eq!(refreshed.drain_policy, QueueDrainPolicyWire::Auto);
    assert_eq!(refreshed.items, items);
    eprintln!("complete queue restored at revision 11 with the original item");
    app.wait_for("智能体完成工作后发送").unwrap();
    assert!(!has_id(&app, "id:queued-messages-resume"));
    #[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
    core.stage_failure(&ws);
    project(
        &core,
        12,
        QueueDrainPolicyWire::PausedAfterFailure,
        items.clone(),
    );
    app.wait_for("已暂停，消息已保留").unwrap();
    assert!(has_id(&app, "id:queued-messages-resume"));
    app.press("id:queued-row-0-delete").unwrap();
    app.wait(std::time::Duration::from_millis(40)).unwrap();
    assert_eq!(bridge.worker_queues.get(&qkey).items, items);
    #[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
    core.stage_empty_list(&ws);
    project(&core, 13, QueueDrainPolicyWire::Auto, vec![]);
    app.wait_for_gone("id:queued-messages-tray", std::time::Duration::from_secs(1))
        .unwrap();
    let after_del = bridge.worker_queues.get(&qkey);
    assert!(after_del.items.is_empty());
    assert_eq!(after_del.drain_policy, QueueDrainPolicyWire::Auto);

    assert_eq!(probe.center_scroll_mounts.load(Ordering::SeqCst), 1);
    assert_eq!(probe.composer_mounts.load(Ordering::SeqCst), 1);
}

#[test]
fn r46_background_empty_matter_changed_never_sets_global_command_error_and_user_open_shows_inline_retry()
 {
    let bridge = RuntimeBridge::new_isolated();
    let ws = "ws-r46-matter-err".to_owned();
    let conv = "conv-r46-matter-err".to_owned();
    let missing_mid = "matter-missing-999".to_owned();

    let mut snap = RuntimeSnapshot {
        ready: true,
        connected: true,
        locale: "zh-CN".into(),
        ..Default::default()
    };
    snap.bots.push(BotListItem {
        workspace_id: ws.clone(),
        bot_id: "bot-r46-m".into(),
        name: Some("大皮".into()),
        path: "/tmp/Peer-Agent".into(),
        logical_conversation_id: conv.clone(),
        ..Default::default()
    });
    snap.conversations.insert(
        ws.clone(),
        crate::state::ConversationThreadState {
            logical_conversation_id: conv.clone(),
            read: crate::state::reads::Window::ready(),
            messages: vec![crate::rpc::ConversationMessage {
                id: "u-m1".into(),
                role: crate::rpc::ConversationRole::User,
                content: "打开任务书测试".into(),
                ..Default::default()
            }]
            .into(),
            ..Default::default()
        },
    );
    snap.matter_detail_errors.insert(
        crate::state::reads::matter_detail_key(&ws, &missing_mid),
        "无法读取该任务书，请点击重试或返回列表。".into(),
    );
    bridge.update_snapshot(|s| *s = snap.clone());

    static TEST_BRIDGE_R46_MERR: std::sync::Mutex<Option<Arc<RuntimeBridge>>> =
        std::sync::Mutex::new(None);
    *TEST_BRIDGE_R46_MERR.lock().unwrap() = Some(bridge.clone());

    #[component]
    fn MatterInlineErrorHarness() -> impl IntoElement {
        let bridge = TEST_BRIDGE_R46_MERR.lock().unwrap().clone().unwrap();
        let snap = bridge.snapshot();
        let theme = signal(FrostTheme::Paper);
        provide_context(bridge.clone());
        let props = ShellProps {
            initial_snapshot: Some(snap),
            initial_work_panel_open: true,
            initial_right_route: RightPanelRoute::MatterDetail("matter-missing-999".into()),
            shared_theme: Some(theme),
            subscribe_bridge: true,
            ..Default::default()
        };
        peer_shell_with_bridge(props, bridge)
    }

    let mut cfg =
        nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<MatterInlineErrorHarness>());
    cfg.environment.os = nsh_core::platform::Os::MacOs;
    cfg.viewport = nsh_core::geometry::Size::new(px(1280.0), px(820.0));
    let mut app = nsh_testing::Headless::start(cfg).unwrap();
    app.first_render().unwrap();
    let has_id =
        |app: &nsh_testing::Headless, sel: &str| app.screen().layout(sel).ok().flatten().is_some();
    app.wait_for("无法读取该任务书，请点击重试或返回列表。")
        .unwrap();
    assert!(has_id(&app, "id:matter-detail-inline-error"));
    assert!(has_id(&app, "id:matter-detail-retry"));
    assert!(
        bridge.snapshot().command_error.is_none(),
        "MainChat global command_error must remain None"
    );
    assert!(!app.shows("无法读取任务书，请重新打开。"));
}

#[test]
fn r46_monotonic_state_revision_drops_stale_deltas_and_single_processing_slot() {
    use peer_contract::worker_delivery::{
        ExecutionSlotPhaseWire, QueueDeltaNotification, QueueDrainPolicyWire,
        WorkerDeliveryEngineKind, WorkerDeliveryTargetKind,
    };
    use std::sync::atomic::Ordering;

    let probe = crate::ui::runtime_fields::MountProbe::default();
    let bridge = RuntimeBridge::new_isolated();
    let ws = "ws-r46-rev".to_owned();
    let conv = "conv-r46-rev".to_owned();
    let qkey = crate::state::worker_queue::QueueTargetKey::main_chat(ws.clone(), conv.clone());

    let mut snap = RuntimeSnapshot {
        ready: true,
        connected: true,
        locale: "zh-CN".into(),
        ..Default::default()
    };
    snap.bots.push(BotListItem {
        workspace_id: ws.clone(),
        bot_id: "bot-r46-rev".into(),
        name: Some("大皮".into()),
        path: "/tmp/Peer-Agent".into(),
        logical_conversation_id: conv.clone(),
        ..Default::default()
    });
    snap.conversations.insert(
        ws.clone(),
        crate::state::ConversationThreadState {
            logical_conversation_id: conv.clone(),
            read: crate::state::reads::Window::ready(),
            messages: vec![crate::rpc::ConversationMessage {
                id: "u-rev-1".into(),
                role: crate::rpc::ConversationRole::User,
                content: "校验版本号单调性与唯一处理中插槽".into(),
                ..Default::default()
            }]
            .into(),
            ..Default::default()
        },
    );
    bridge.update_snapshot(|s| *s = snap.clone());

    static TEST_BRIDGE_R46_REV: std::sync::Mutex<Option<Arc<RuntimeBridge>>> =
        std::sync::Mutex::new(None);
    static TEST_PROBE_R46_REV: std::sync::Mutex<Option<crate::ui::runtime_fields::MountProbe>> =
        std::sync::Mutex::new(None);
    *TEST_BRIDGE_R46_REV.lock().unwrap() = Some(bridge.clone());
    *TEST_PROBE_R46_REV.lock().unwrap() = Some(probe.clone());

    #[component]
    fn RevisionProjectionHarness() -> impl IntoElement {
        let bridge = TEST_BRIDGE_R46_REV.lock().unwrap().clone().unwrap();
        let probe = TEST_PROBE_R46_REV.lock().unwrap().clone().unwrap();
        provide_context(probe);
        let snap = bridge.snapshot();
        let theme = signal(FrostTheme::Paper);
        provide_context(bridge.clone());
        let props = ShellProps {
            initial_snapshot: Some(snap),
            initial_work_panel_open: false,
            shared_theme: Some(theme),
            subscribe_bridge: true,
            ..Default::default()
        };
        peer_shell_with_bridge(props, bridge)
    }

    let mut cfg =
        nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<RevisionProjectionHarness>());
    cfg.environment.os = nsh_core::platform::Os::MacOs;
    cfg.viewport = nsh_core::geometry::Size::new(px(1200.0), px(820.0));
    let mut app = nsh_testing::Headless::start(cfg).unwrap();
    app.first_render().unwrap();
    let has_id =
        |app: &nsh_testing::Headless, sel: &str| app.screen().layout(sel).ok().flatten().is_some();
    app.wait_for("校验版本号单调性与唯一处理中插槽").unwrap();

    let count_processing = |app: &nsh_testing::Headless| -> usize {
        app.screen()
            .layout_nodes()
            .iter()
            .filter(|n| {
                !n.hidden
                    && n.text
                        .as_ref()
                        .is_some_and(|t| t.text.text.contains("正在处理"))
            })
            .count()
    };

    bridge.worker_queues.apply_delta(QueueDeltaNotification {
        workspace_id: ws.clone(),
        target_kind: WorkerDeliveryTargetKind::MainChat,
        target_id: conv.clone(),
        engine_kind: WorkerDeliveryEngineKind::Acp,
        head_state: "running".into(),
        revision: 5,
        slot_phase: Some(ExecutionSlotPhaseWire::StreamingOrTools),
        active_turn_id: Some("turn-rev-5".into()),
        has_visible_text: Some(false),
        drain_policy: Some(QueueDrainPolicyWire::Auto),
        background: Some(Default::default()),
        state_revision: Some(5),
        ..Default::default()
    });
    app.wait_for("正在处理…").unwrap();
    assert_eq!(count_processing(&app), 1);
    assert!(has_id(&app, "id:conversation-processing-slot"));
    assert!(has_id(&app, "id:composer-stop"));

    bridge.worker_queues.apply_delta(QueueDeltaNotification {
        workspace_id: ws.clone(),
        target_kind: WorkerDeliveryTargetKind::MainChat,
        target_id: conv.clone(),
        engine_kind: WorkerDeliveryEngineKind::Acp,
        head_state: "idle".into(),
        revision: 3,
        slot_phase: Some(ExecutionSlotPhaseWire::Idle),
        active_turn_id: None,
        has_visible_text: Some(false),
        drain_policy: Some(QueueDrainPolicyWire::Auto),
        background: Some(Default::default()),
        state_revision: Some(3),
        ..Default::default()
    });
    app.wait(std::time::Duration::from_millis(40)).unwrap();
    assert_eq!(bridge.worker_queues.get(&qkey).state_revision, 5);
    assert_eq!(count_processing(&app), 1);
    assert!(has_id(&app, "id:composer-stop"));

    bridge.worker_queues.apply_delta(QueueDeltaNotification {
        workspace_id: ws.clone(),
        target_kind: WorkerDeliveryTargetKind::MainChat,
        target_id: conv.clone(),
        engine_kind: WorkerDeliveryEngineKind::Acp,
        head_state: "running".into(),
        revision: 6,
        slot_phase: Some(ExecutionSlotPhaseWire::StreamingOrTools),
        active_turn_id: Some("turn-rev-5".into()),
        has_visible_text: Some(true),
        drain_policy: Some(QueueDrainPolicyWire::Auto),
        background: Some(Default::default()),
        state_revision: Some(6),
        ..Default::default()
    });
    app.wait_for_gone("正在处理…", std::time::Duration::from_secs(1))
        .unwrap();
    assert_eq!(count_processing(&app), 0);
    assert!(has_id(&app, "id:composer-stop"));

    bridge.worker_queues.apply_delta(QueueDeltaNotification {
        workspace_id: ws.clone(),
        target_kind: WorkerDeliveryTargetKind::MainChat,
        target_id: conv.clone(),
        engine_kind: WorkerDeliveryEngineKind::Acp,
        head_state: "idle".into(),
        revision: 7,
        slot_phase: Some(ExecutionSlotPhaseWire::Idle),
        active_turn_id: None,
        has_visible_text: Some(false),
        drain_policy: Some(QueueDrainPolicyWire::Auto),
        background: Some(Default::default()),
        state_revision: Some(7),
        ..Default::default()
    });
    app.wait_for("id:composer-send").unwrap();
    assert!(!has_id(&app, "id:composer-stop"));
    assert_eq!(count_processing(&app), 0);
    assert_eq!(probe.center_scroll_mounts.load(Ordering::SeqCst), 1);
    assert_eq!(probe.composer_mounts.load(Ordering::SeqCst), 1);
}

#[test]
fn r46_g1_g3_runtime_picker_open_zero_composer_shrink_and_6pt_above_trigger() {
    let bridge = RuntimeBridge::new_isolated();
    let ws = "ws-r46-g13".to_owned();
    let conv = "conv-r46-g13".to_owned();

    let mut snap = RuntimeSnapshot {
        ready: true,
        connected: true,
        locale: "zh-CN".into(),
        ..Default::default()
    };
    snap.runtime_catalog = crate::rpc::RuntimeCatalogState {
        engines: vec![crate::rpc::RuntimeEngineOption {
            id: "antigravity-acp-default".into(),
            kind: "acp".into(),
            instance_id: Some("antigravity-acp-default".into()),
            acp_product_id: Some("antigravity-acp".into()),
            display_name: "Google Antigravity".into(),
            models: vec![crate::rpc::RuntimeModelOption {
                id: "gemini-4-neon".into(),
                label: "Gemini Neon".into(),
                is_default: true,
                supported_efforts: vec![
                    "low".into(),
                    "medium".into(),
                    "high".into(),
                    "xhigh".into(),
                ],
                ..Default::default()
            }],
            ..Default::default()
        }],
        ..Default::default()
    };
    snap.bots.push(BotListItem {
        workspace_id: ws.clone(),
        bot_id: "bot-r46-g13".into(),
        name: Some("大皮".into()),
        path: "/tmp/Peer-Agent".into(),
        logical_conversation_id: conv.clone(),
        active_runtime_binding: Some(crate::rpc::RuntimeBinding {
            kind: "acp".into(),
            acp_product_id: Some("antigravity-acp".into()),
            instance_id: Some("antigravity-acp-default".into()),
            model: Some("gemini-4-neon".into()),
            effort: Some("xhigh".into()),
            ..Default::default()
        }),
        ..Default::default()
    });
    snap.conversations.insert(
        ws.clone(),
        crate::state::ConversationThreadState {
            logical_conversation_id: conv.clone(),
            read: crate::state::reads::Window::ready(),
            messages: vec![crate::rpc::ConversationMessage {
                id: "u-g13".into(),
                role: crate::rpc::ConversationRole::User,
                content: "检验打开模型浮层时输入卡不塌缩且浮层不遮挡输入文字".into(),
                ..Default::default()
            }]
            .into(),
            ..Default::default()
        },
    );
    bridge.update_snapshot(|s| *s = snap.clone());

    static TEST_BRIDGE_G13: std::sync::Mutex<Option<Arc<RuntimeBridge>>> =
        std::sync::Mutex::new(None);
    *TEST_BRIDGE_G13.lock().unwrap() = Some(bridge.clone());

    #[component]
    fn G1G3Harness() -> impl IntoElement {
        let bridge = TEST_BRIDGE_G13.lock().unwrap().clone().unwrap();
        let snap = bridge.snapshot();
        let theme = signal(FrostTheme::Paper);
        provide_context(bridge.clone());
        let props = ShellProps {
            initial_snapshot: Some(snap),
            initial_work_panel_open: false,
            shared_theme: Some(theme),
            subscribe_bridge: true,
            ..Default::default()
        };
        peer_shell_with_bridge(props, bridge)
    }

    let mut cfg = nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<G1G3Harness>());
    cfg.environment.os = nsh_core::platform::Os::MacOs;
    cfg.viewport = nsh_core::geometry::Size::new(px(1200.0), px(820.0));
    let mut app = nsh_testing::Headless::start(cfg).unwrap();
    app.first_render().unwrap();
    app.wait_for("id:composer-card").unwrap();
    app.wait(std::time::Duration::from_millis(60)).unwrap();

    let draft = "保留原稿与光标";
    app.type_text("id:message-editor", draft).unwrap();
    app.press_key("mod+a").unwrap();
    app.wait(std::time::Duration::from_millis(60)).unwrap();
    let before = app
        .screen()
        .layout("id:composer-card")
        .unwrap()
        .expect("composer-card before open")
        .bounds;

    app.press_at(
        "id:runtime-capsule",
        nsh_core::geometry::point(px(12.), px(12.)),
    )
    .unwrap();
    app.wait_for("id:runtime-picker-popover").unwrap();
    app.wait(std::time::Duration::from_millis(120)).unwrap();

    let after = app
        .screen()
        .layout("id:composer-card")
        .unwrap()
        .expect("composer-card after open")
        .bounds;
    let pop = app
        .screen()
        .layout("id:runtime-picker-popover")
        .unwrap()
        .expect("runtime-picker-popover bounds")
        .bounds;

    assert!(
        (after.size.width.0 - before.size.width.0).abs() < 0.5,
        "G1 width invariant violated: before={before:?} after={after:?}"
    );
    assert!(
        (after.size.height.0 - before.size.height.0).abs() < 0.5,
        "G1 height invariant violated (composer collapsed on popover open): before={before:?} after={after:?}"
    );
    let button = app
        .screen()
        .layout("id:runtime-capsule")
        .unwrap()
        .unwrap()
        .bounds;
    let gap = button.origin.y.0 - pop.origin.y.0 - pop.size.height.0;
    let right = button.origin.x.0 + button.size.width.0 - pop.origin.x.0 - pop.size.width.0;
    assert!(
        (gap - 6.).abs() <= 0.5 && right.abs() <= 0.5,
        "G3 button={button:?}, pop={pop:?}, gap={gap}, right={right}"
    );
    eprintln!("G3 initial button={button:?}, pop={pop:?}, gap={gap}, right={right}");
    app.wait_for("id:message-editor-occluded-mirror").unwrap();
    app.set_viewport(nsh_core::geometry::size(px(940.), px(600.)))
        .unwrap();
    app.wait(std::time::Duration::from_millis(220)).unwrap();
    let bounds = |key| app.screen().layout(key).unwrap().unwrap().bounds;
    let button = bounds("id:runtime-capsule");
    let pop = bounds("id:runtime-picker-popover");
    let gap = button.origin.y.0 - pop.origin.y.0 - pop.size.height.0;
    let right = button.origin.x.0 + button.size.width.0 - pop.origin.x.0 - pop.size.width.0;
    eprintln!("G3 resized button={button:?}, pop={pop:?}, gap={gap}, right={right}");
    assert!((gap - 6.).abs() <= 0.5 && right.abs() <= 0.5);
    assert!(pop.origin.x.0 >= 9.5 && pop.origin.y.0 >= 9.5);
    app.press_key("Escape").unwrap();
    app.wait_for_gone(
        "id:runtime-picker-popover",
        std::time::Duration::from_secs(2),
    )
    .unwrap();
    assert!(
        !app.screen()
            .matches("id:message-editor-occluded-mirror")
            .unwrap()
    );
    assert_eq!(
        app.screen().input_text("id:message-editor").unwrap(),
        Some(draft)
    );
    app.press_key("shift+x").unwrap();
    assert_eq!(
        app.screen().input_text("id:message-editor").unwrap(),
        Some("X")
    );
}

#[test]
fn r46_g2_queue_tray_expand_0_to_3_zero_composer_shrink() {
    use peer_contract::worker_delivery::WorkerDeliveryEngineKind;

    let bridge = RuntimeBridge::new_isolated();
    let ws = "ws-r46-g2".to_owned();
    let conv = "conv-r46-g2".to_owned();
    let qkey = crate::state::worker_queue::QueueTargetKey::main_chat(ws.clone(), conv.clone());

    let mut snap = RuntimeSnapshot {
        ready: true,
        connected: true,
        locale: "zh-CN".into(),
        ..Default::default()
    };
    snap.bots.push(BotListItem {
        workspace_id: ws.clone(),
        bot_id: "bot-r46-g2".into(),
        name: Some("大皮".into()),
        path: "/tmp/Peer-Agent".into(),
        logical_conversation_id: conv.clone(),
        ..Default::default()
    });
    snap.conversations.insert(
        ws.clone(),
        crate::state::ConversationThreadState {
            logical_conversation_id: conv.clone(),
            read: crate::state::reads::Window::ready(),
            messages: vec![crate::rpc::ConversationMessage {
                id: "u-g2".into(),
                role: crate::rpc::ConversationRole::User,
                content: "检验排队托盘展开 0 -> 3 条时输入卡零塌缩".into(),
                ..Default::default()
            }]
            .into(),
            ..Default::default()
        },
    );
    bridge.update_snapshot(|s| *s = snap.clone());

    static TEST_BRIDGE_G2: std::sync::Mutex<Option<Arc<RuntimeBridge>>> =
        std::sync::Mutex::new(None);
    *TEST_BRIDGE_G2.lock().unwrap() = Some(bridge.clone());

    #[component]
    fn G2Harness() -> impl IntoElement {
        let bridge = TEST_BRIDGE_G2.lock().unwrap().clone().unwrap();
        let snap = bridge.snapshot();
        let theme = signal(FrostTheme::Paper);
        provide_context(bridge.clone());
        let props = ShellProps {
            initial_snapshot: Some(snap),
            initial_work_panel_open: false,
            shared_theme: Some(theme),
            subscribe_bridge: true,
            ..Default::default()
        };
        peer_shell_with_bridge(props, bridge)
    }

    let mut cfg = nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<G2Harness>());
    cfg.environment.os = nsh_core::platform::Os::MacOs;
    cfg.viewport = nsh_core::geometry::Size::new(px(1200.0), px(820.0));
    let mut app = nsh_testing::Headless::start(cfg).unwrap();
    app.first_render().unwrap();
    app.wait_for("id:composer-card").unwrap();
    app.wait(std::time::Duration::from_millis(60)).unwrap();

    let before = app
        .screen()
        .layout("id:composer-card")
        .unwrap()
        .expect("composer-card at 0 queued")
        .bounds;

    for idx in 1..=3u64 {
        bridge.worker_queues.optimistic_enqueue(
            &qkey,
            format!("q-g2-{idx}"),
            format!("第 {idx} 条排队测试消息"),
            Vec::new(),
            WorkerDeliveryEngineKind::Acp,
            false,
            1_700_000_000_000 + idx as i64 * 1000,
        );
    }
    app.wait_for("第 3 条排队测试消息").unwrap();
    app.wait(std::time::Duration::from_millis(60)).unwrap();

    let after = app
        .screen()
        .layout("id:composer-card")
        .unwrap()
        .expect("composer-card at 3 queued")
        .bounds;
    let tray = app
        .screen()
        .layout("id:queued-messages-tray")
        .unwrap()
        .expect("queued-messages-tray")
        .bounds;

    assert!(
        (after.size.width.0 - before.size.width.0).abs() < 0.5,
        "G2 composer width drifted: before={before:?} after={after:?}"
    );
    assert!(
        (after.size.height.0 - before.size.height.0).abs() < 0.5,
        "G2 composer height shrank when tray expanded: before={before:?} after={after:?}"
    );
    assert!(
        (tray.size.width.0 - after.size.width.0).abs() < 1.0,
        "G2 tray width must match composer-card width: tray={tray:?} card={after:?}"
    );
}

#[test]
fn r46_g4_header_bot_settings_merged_into_left_capsule_and_deduped_from_right() {
    let bridge = RuntimeBridge::new_isolated();
    let ws = "ws-r46-g4".to_owned();
    let conv = "conv-r46-g4".to_owned();

    let mut snap = RuntimeSnapshot {
        ready: true,
        connected: true,
        locale: "zh-CN".into(),
        ..Default::default()
    };
    snap.bots.push(BotListItem {
        workspace_id: ws.clone(),
        bot_id: "bot-r46-g4".into(),
        name: Some("大皮".into()),
        path: "/tmp/Peer-Agent".into(),
        logical_conversation_id: conv.clone(),
        ..Default::default()
    });
    snap.conversations.insert(
        ws.clone(),
        crate::state::ConversationThreadState {
            logical_conversation_id: conv.clone(),
            read: crate::state::reads::Window::ready(),
            messages: vec![crate::rpc::ConversationMessage {
                id: "u-g4".into(),
                role: crate::rpc::ConversationRole::User,
                content: "检验顶栏左侧身份胶囊合并机器人设置且右侧去重".into(),
                ..Default::default()
            }]
            .into(),
            ..Default::default()
        },
    );
    bridge.update_snapshot(|s| *s = snap.clone());

    static TEST_BRIDGE_G4: std::sync::Mutex<Option<Arc<RuntimeBridge>>> =
        std::sync::Mutex::new(None);
    *TEST_BRIDGE_G4.lock().unwrap() = Some(bridge.clone());

    #[component]
    fn G4Harness() -> impl IntoElement {
        let bridge = TEST_BRIDGE_G4.lock().unwrap().clone().unwrap();
        let snap = bridge.snapshot();
        let theme = signal(FrostTheme::Paper);
        provide_context(bridge.clone());
        let props = ShellProps {
            initial_snapshot: Some(snap),
            initial_work_panel_open: false,
            shared_theme: Some(theme),
            subscribe_bridge: true,
            ..Default::default()
        };
        peer_shell_with_bridge(props, bridge)
    }

    let mut cfg = nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<G4Harness>());
    cfg.environment.os = nsh_core::platform::Os::MacOs;
    cfg.viewport = nsh_core::geometry::Size::new(px(1200.0), px(820.0));
    let mut app = nsh_testing::Headless::start(cfg).unwrap();
    app.first_render().unwrap();
    app.wait_for("id:header-bot-settings-trigger").unwrap();

    let left_island = app
        .screen()
        .layout("id:header-island-left")
        .unwrap()
        .expect("header-island-left")
        .bounds;
    let right_island = app
        .screen()
        .layout("id:header-island-right")
        .unwrap()
        .expect("header-island-right")
        .bounds;
    let trigger = app
        .screen()
        .layout("id:header-bot-settings-trigger")
        .unwrap()
        .expect("header-bot-settings-trigger")
        .bounds;

    assert!(
        trigger.origin.x.0 >= left_island.origin.x.0 - 0.5
            && trigger.origin.x.0 + trigger.size.width.0
                <= left_island.origin.x.0 + left_island.size.width.0 + 0.5,
        "G4 bot settings trigger must live inside header-island-left: trigger={trigger:?} left={left_island:?}"
    );
    // Ensure the single header "机器人设置" control is the left merged trigger (NOT inside header-island-right).
    let settings_node = app
        .screen()
        .layout("label:机器人设置")
        .unwrap()
        .expect("single header '机器人设置' trigger");
    assert!(
        (settings_node.bounds.origin.x.0 - trigger.origin.x.0).abs() < 0.5
            && (settings_node.bounds.size.width.0 - trigger.size.width.0).abs() < 0.5,
        "G4 '机器人设置' label must resolve to the merged left capsule trigger: label={:?} trigger={trigger:?}",
        settings_node.bounds
    );
    assert!(
        settings_node.bounds.origin.x.0 < right_island.origin.x.0,
        "G4 '机器人设置' trigger must NOT be inside header-island-right"
    );
    // Count children inside header-island-right: 1 glass surface + strictly 3 controls (Blocks, WorkPanel, PanelRight; 0 Settings).
    let all_nodes = app.screen().layout_nodes();
    let right_island_id = all_nodes
        .iter()
        .find(|n| n.test_id.as_deref() == Some("header-island-right"))
        .expect("header-island-right node")
        .id;
    let right_children = all_nodes
        .iter()
        .filter(|n| !n.hidden && n.parent == right_island_id)
        .count();
    assert_eq!(
        right_children, 4,
        "G4 header-island-right must have 1 glass backdrop + 3 controls (Blocks, WorkPanel, PanelRight), no duplicate Settings"
    );

    // Test the painted state too. Fitting inside a pill does not prove
    // that the pointer highlight follows its ends.
    let inset = (left_island.size.height.0 - trigger.size.height.0) / 2.;
    assert!((trigger.origin.x.0 - left_island.origin.x.0 - inset).abs() < 0.5);
    assert!((left_island.size.width.0 - trigger.size.width.0 - 2. * inset).abs() < 0.5);
    for selector in [
        "id:header-bot-settings-trigger",
        "label:能力与工具",
        "id:work-panel-toggle",
        "label:资源与文件",
    ] {
        let bounds = app.screen().layout(selector).unwrap().unwrap().bounds;
        let rest = app.screen().view_style(selector).unwrap().unwrap();
        app.hover(selector).unwrap();
        app.wait(Duration::from_millis(160)).unwrap();
        let hover = app.screen().view_style(selector).unwrap().unwrap();
        assert_ne!(rest.background_color, hover.background_color, "{selector}");
        assert_eq!(
            app.screen().layout(selector).unwrap().unwrap().bounds,
            bounds
        );
        assert!(
            hover
                .corner_radii
                .iter()
                .all(|r| r.0 >= bounds.size.height.0 / 2.),
            "{selector} needs circular ends at height {:?}, got radii {:?}",
            bounds.size.height,
            hover.corner_radii,
        );
    }

    // Clicking `[🐱 大皮 >]` opens the Bot Settings drawer!
    app.press("id:header-bot-settings-trigger").unwrap();
    app.wait_for("身份与工作目录").unwrap();
}

#[cfg(test)]
mod first_read_tests;
