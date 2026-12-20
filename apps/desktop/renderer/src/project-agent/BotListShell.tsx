import { ComputerUseEmergencyStop } from '../components/computer-use/ComputerUseEmergencyStop';
import { HostLeasePill } from './bot-bus/HostLeasePill';
import { getAutomationCopy } from '../automations/automationI18n';
import { useWorkspaceDirectory } from './workspace/workspaceDirectory';
import { useRosterCommands } from './workspace/useRosterCommands';
import { botPreview } from './state/botPreview';
import { WorkspaceWorkDirectory, type WorkDirectory } from './workspace/WorkspaceWorkDirectory';
import { GroupEditor } from './workspace/GroupEditor';
import { GroupThread } from './workspace/GroupThread';
import { OpenVault } from './workspace/VaultApproval';
import { MatterSplit } from './workspace/MatterSplit';
import { useMatterSplit } from './state/useMatterSplit';
import type { GroupChatView, LlmProviderConfigView } from '@peer-agent/protocol';
import './styles/persistent-workspace.css';
import { useCallback, useEffect, useId, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type PointerEvent as ReactPointerEvent } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import { isGlobalBotProfile, type BotListItem, type InputDraftTaskRef, type MatterRun } from '@peer-agent/protocol';
import { readBotDetails } from './state/botDetails';
import { clientApi } from '../clientApi';
import { PeerIcon } from '../ui/icons';
import { usePointerResize } from '../app/hooks/usePointerResize';
import { AutomationCenter, CapabilitiesPanel } from '../app/components/deferredPanels';
import { VersionBadge } from '../app/components/VersionBadge';
import { UsageQuotaModal } from './usage/UsageQuotaModal';
import { MobileRemoteEntry } from './MobileRemotePopover';
import { AttentionSheet } from './AttentionSheet';
import { BotAvatar } from './BotAvatar';
import { botAvatarRuntimeProps, type BotAvatarRuntimeProps } from './botChannelBadge';
import { useRuntimeDirectory } from '../settings/useRuntimeDirectory';
import { BotChannelProvider } from './botChannelCatalog';
import { ExecutorIcon, executorKindFromRuntime } from './ExecutorIcon';
import { botAvatarMood, type BotAvatarMood } from './state/botAvatarState';
import { BotList } from './BotList';
import {
  resolveAttentionBadgeCount,
  subscribeProjectionAttention,
} from './state/projectionAttentionStore';
import { NewBotSheet } from './NewBotSheet';
import { useBotWorkSessions } from './state/useBotWorkSessions';
import { TaskCancellationProvider } from './state/TaskCancellation';
import { useBotModels } from './state/useBotModels';
import { BotSwitchScope, useSelectedBotSwitchView } from './state/useBotSwitchView';
import { botSwitchViewCache } from './state/botSwitchViewCache';
import { useBotCapabilities } from './state/useBotCapabilities';
import { BotCapabilitiesButton } from './BotCapabilitiesPopover';
import { BotConversation } from './conversation/BotConversation';
import type { CiteTaskRequest } from './conversation/BotConversationComposer';
import { BotDocumentPreview } from './conversation/BotDocumentPreview';
import { BotResourceButton, ResourceWorkspaceOpenMirror, useResourceDetailsVisible, useResourceNavigationCollapsed, useResourceWorkspaceActions, useBotResourceOwner, type BotResourceOwner } from '../workbench/ResourceWorkspaceContext';
import { BotAccessPolicyScope } from './BotAccessControl';
import type { DrawerRoute, DrawerSettingsTab } from './state/drawerState';
import { BotProfileDrawer } from './drawer/BotProfileDrawer';
import type { BotInspect } from './drawer/agentProcess';
import type { TaskConversationContext, TaskConversationRequest } from './state/taskConversationState';
import { MatterBreadcrumb } from './matter/MatterBreadcrumb';
import { runSession } from './matter/MatterPrimitives';
import { MatterDetailView } from './matter/MatterDetailView';
import { MatterReadOnlyRun } from './matter/MatterReadOnlyRun';
import { matterRunKey, useMatterDetail } from './matter/matterState';
import { TaskWorkspaceView } from './task-workspace/TaskWorkspaceView';
import type { InspectorTab } from './task-workspace/TaskEvidenceInspector';
import { TaskExecutionDuration } from './TaskExecutionDuration';
import { verdictStrip } from './task-workspace/verdictStrip';
import { useTaskReport } from './state/useTaskReport';
import { taskWorkspaceSession } from './state/taskDetailState';
import type { WorkPanelFocusRequest } from './state/botWorkPanelState';
import {
  canGoBack,
  canGoForward,
  currentNavigationView,
  historyTotalOf,
  initialNavigationState,
  navigateBack,
  navigateForward,
  navigateTo,
  pruneDeletedWorkspace,
  sidebarActiveSessionsOf,
  toggleBotExpanded,
  toggleBotMoreTasks,
  toggleSidebarCollapsed,
  type NavigationState,
  type MatterTarget,
} from './state/botNavigationState';
import {
  BOT_LIST_WIDTH_DEFAULT,
  BOT_LIST_WIDTH_MAX,
  BOT_LIST_WIDTH_MIN,
  clampBotListWidth,
  enterBotSelection,
  formatBotListTime,
  moveBotSelection,
  resolveBotMessageFocus,
  validateManagedBotName,
} from './state/botListState';
import {
  closeDrawer,
  isActivelyVerifying,
  openDrawer,
  readDrawerMemory,
  writeDrawerMemory,
  type DrawerMemory,
} from './state/drawerState';
import { BotOnboarding } from './onboarding/BotOnboarding';
import { botOnboardingStep } from './onboarding/onboardingStep';
import { displayShortcut, useDesktopShortcuts, useDesktopShortcutHandler } from '../app/state/desktopShortcuts';
import { FIXED_SHORTCUTS } from '../../../electron/shared/desktop-shortcuts.mjs';
import { isImeKey } from '../chat/state/compositionGuard';
import { interactionLayers } from '../app/components/interactionLayers';
import { BotSidebarTools } from './BotSidebarTools';
import { useBotList } from './state/useBotList';
import './styles/bot-list.css';
import './styles/bot-matter.css';

type BotPage = 'chat' | 'home' | 'automations' | 'tools' | 'settings';

export interface BotListShellProps {
  readonly onResourceOwnerChange?: (owner: BotResourceOwner | null) => void;
  readonly i18n: I18nRuntime;
  readonly isZh: boolean;
  readonly activePage: BotPage;
  readonly workspacePath: string;
  readonly automationRunTarget: { automationId: string; runId: string } | null;
  readonly usageProviders?: readonly LlmProviderConfigView[];
  readonly onOpenUsageSettings: (trigger?: HTMLButtonElement) => void;
  readonly onOpenRemoteSettings: (trigger?: HTMLButtonElement) => void;
  readonly onOpenSettings: (trigger?: HTMLButtonElement) => void;
  readonly onOpenRules: (ruleId?: string) => void;
  readonly onOpenProviders?: () => void;
  readonly onOpenRuntimes?: (trigger?: HTMLElement) => void;
  readonly onOpenSearch?: () => void;
  readonly hasModel?: boolean;
  readonly onModelConnected?: () => Promise<void>;
  readonly onOpenCapabilities: () => void;
  readonly onOpenConversation: (conversationId: string | number) => void;
  readonly onClosePage: () => void;
  readonly notificationFocus?: {
    readonly workspaceId: string;
    readonly messageId: string | null;
    readonly sessionId?: string | null;
    readonly drawerTab?: DrawerRoute | 'tasks' | null;
    readonly requestId: number;
  } | null;
}

function typingTarget(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  const tag = target.tagName;
  if (tag === 'TEXTAREA' || target.isContentEditable) return true;
  if (tag !== 'INPUT') return false;
  return target.getAttribute('type') !== 'search';
}

const ignoreResourceOwner = (_owner: BotResourceOwner | null) => {};

export function BotListShell({
  onResourceOwnerChange = ignoreResourceOwner,
  i18n,
  isZh,
  activePage,
  workspacePath,
  automationRunTarget,
  onOpenSettings,
  onOpenUsageSettings,
  onOpenRemoteSettings,
  usageProviders,
  onOpenRules,
  onOpenProviders,
  onOpenRuntimes,
  onOpenSearch,
  hasModel = false,
  onModelConnected,
  onOpenCapabilities,
  onOpenConversation,
  onClosePage,
  notificationFocus = null,
}: BotListShellProps) {
  const list = useBotList(activePage !== 'settings', activePage === 'chat');
  const actions = useResourceWorkspaceActions();
  const navigationCollapsed = useResourceNavigationCollapsed();
  const resourceDetailsVisible = useResourceDetailsVisible();
  const resourceOpenRef = useRef(false);
  const revealPrimary = actions?.revealPrimary;
  const resizeGesture = usePointerResize();
  const createTrigger = useRef<HTMLButtonElement>(null);
  const sidebarToggle = useRef<HTMLButtonElement>(null);
  const focusSidebarToggle = useRef(false);
  const { bindings } = useDesktopShortcuts();
  const jumpReturn = useRef<{ from: string; to: string; toolCallId: string } | null>(null);
  const [jumpFocus, setJumpFocus] = useState<string | null>(null);
  const searchRef = useRef<HTMLInputElement | null>(null);
  const searchTriggerRef = useRef<HTMLButtonElement | null>(null);
  const focusSearchPending = useRef(false);
  const [searchOpen, setSearchOpen] = useState(false);
  const showSearchInput = searchOpen || list.query.length > 0;
  const inspectorButtonRef = useRef<HTMLButtonElement | null>(null);
  const taskTitleRef = useRef<HTMLHeadingElement | null>(null);
  const taskTitleId = useId();
  const taskInspectorId = useId();
  const drawerTriggerRef = useRef<HTMLElement | null>(null);
  const drawerIdentityRef = useRef<HTMLButtonElement | null>(null);
  const drawerSettingsRef = useRef<HTMLButtonElement | null>(null);
  const attachDrawerIdentity = useCallback((button: HTMLButtonElement | null) => {
    if (!button) return;
    // Global settings can detach and recreate the conversation header while its drawer is open.
    if (drawerIdentityRef.current && drawerTriggerRef.current === drawerIdentityRef.current) {
      drawerTriggerRef.current = button;
    }
    drawerIdentityRef.current = button;
  }, []);
  const attachDrawerSettings = useCallback((button: HTMLButtonElement | null) => {
    if (!button) return;
    if (drawerSettingsRef.current && drawerTriggerRef.current === drawerSettingsRef.current) {
      drawerTriggerRef.current = button;
    }
    drawerSettingsRef.current = button;
  }, []);
  const [replyDetailsTarget, setReplyDetailsTarget] = useState<HTMLDivElement | null>(null);
  const [replyThreadTarget, setReplyThreadTarget] = useState<HTMLDivElement | null>(null);
  const [replyThreadCount, setReplyThreadCount] = useState<number | undefined>(undefined);
  const [newConversationTarget, setNewConversationTarget] = useState<HTMLSpanElement | null>(null);
  const directory = useWorkspaceDirectory();
  const [utility, setUtility] = useState<{ view: WorkDirectory; workspaceId: string; automationId?: string; pageId?: string } | null>(null);
  const [projectMaterialsTarget, setProjectMaterialsTarget] = useState<HTMLDivElement | null>(null);
  const directoryTrigger = useRef<HTMLElement | null>(null);
  const [groupId, setGroupId] = useState<string | null>(null);
  const [originMessage, setOriginMessage] = useState<string>();
  const [groupEditor, setGroupEditor] = useState<GroupChatView | 'new' | null>(null);
  const [conversationRequest, setConversationRequest] = useState<{ workspaceId: string; conversationId: string; token: number } | null>(null);
  const [nav, setNav] = useState<NavigationState>(() => initialNavigationState(list.openedId));
  const activeNavView = currentNavigationView(nav);
  const { split, full, setFull, splitRun, setSplitRun, showMatter, showChatMatter, resetSplit, dismissSplit,
    returnToSplit, closeMatter } = useMatterSplit(nav, setNav);
  const group = directory.chats.data?.find(g => g.meta.id === groupId);
  const selectGroup = (id: string) => { onClosePage(); setGroupId(id); setUtility(null); dismissSplit(); setOriginMessage(undefined); };
  const [wideWorkPanelPreference, setWideWorkPanelPreference] = useState<boolean | 'docked'>();
  const closeMatterPanel = () => {
    setWideWorkPanelPreference(false);
    closeMatter();
  };
  const [workPanelTarget, setWorkPanelTarget] = useState<HTMLSpanElement | null>(null);
  const pendingWatch = useRef<{workspaceId: string; objectiveId: string} | undefined>(undefined);
  const pendingDrawer = useRef<{ workspaceId: string; tab: 'general' | 'brain' } | undefined>(undefined);
  const seenConversationToken = useRef<number | undefined>(undefined);
  const conversationToken = useRef(0);
  const [drawerLoadedFor, setDrawerLoadedFor] = useState<string | null>(null);
  const [name, setName] = useState('');
  const [errorCode, setErrorCode] = useState('');
  const [inspect, setInspect] = useState<BotInspect | null>(null);
  const [taskContext, setTaskContext] = useState<TaskConversationContext | null>(null);
  const [taskRequest, setTaskRequest] = useState<(TaskConversationRequest & { readonly viewIdentity: string }) | null>(null);
  const [citeRequest, setCiteRequest] = useState<(CiteTaskRequest & { readonly workspaceId: string; readonly viewIdentity?: string }) | null>(null);
  const [inspectorTab, setInspectorTab] = useState<InspectorTab | null>(null);
  const inspectorOpen = inspectorTab !== null;
  const closeInspector = useCallback(() => setInspectorTab(null), []);
  const [replyFlash, setReplyFlash] = useState<string | null>(null);
  const [replyPresence, setReplyPresence] = useState<{ workspaceId: string; mood: BotAvatarMood | null } | null>(null);
  const updateReplyPresence = useCallback((workspaceId: string, mood: BotAvatarMood | null) => {
    setReplyPresence(current => current?.workspaceId === workspaceId && current.mood === mood ? current : { workspaceId, mood });
  }, []);
  const replyTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const [attention, setAttention] = useState<{ workspaceId?: string } | null>(null);
  const openBotAttention = useCallback((workspaceId: string) => { setAttention({ workspaceId }); }, []);
  const attentionRequestRef = useRef(0);
  const handledNotificationRef = useRef<number | null>(null);
  const [attentionFocus, setAttentionFocus] = useState<{
    workspaceId: string; messageId: string; requestId: number; notificationRequestId: number | null; viewIdentity?: string;
  } | null>(null);
  const settingsButton = useRef<HTMLButtonElement>(null);
  const usageButton = useRef<HTMLButtonElement>(null);
  const [usageModalOpen, setUsageModalOpen] = useState(false);
  const onOpenSettingsRef = useRef(onOpenSettings);
  const onClosePageRef = useRef(onClosePage);
  onOpenSettingsRef.current = onOpenSettings;
  onClosePageRef.current = onClosePage;
  useEffect(() => clientApi.onTrayNavigate((payload) => {
    if (payload?.kind === 'settings') onOpenSettingsRef.current();
    else if (payload?.kind === 'quota') {
      onClosePageRef.current();
      setUsageModalOpen(true);
    }
  }), []);
  const [usageAlert, setUsageAlert] = useState(false);
  const [busTimelineReveal, setBusTimelineReveal] = useState(0);
  const botNames = useMemo(() => new Map(list.catalog.map(bot => [bot.workspaceId, bot.profile.displayName])), [list.catalog]);
  const [drawerMemory, setDrawerMemory] = useState<DrawerMemory>({ open: false, tab: 'general', sessionId: null });
  // A split unmounts the drawer portal. Release both the resource heading and
  // the inspection that would otherwise republish it when the drawer remounts.
  useLayoutEffect(() => {
    if (!split) return;
    actions?.close();
    actions?.clearDetail();
    revealPrimary?.();
    setInspect(null);
    setDrawerMemory(closeDrawer);
    closeInspector();
  }, [split, actions, revealPrimary, closeInspector]);
  const wasShowingDetail = useRef(resourceDetailsVisible);
  useLayoutEffect(() => {
    const closed = wasShowingDetail.current && !resourceDetailsVisible && !resourceOpenRef.current;
    wasShowingDetail.current = resourceDetailsVisible;
    if (closed && inspect) {
      setInspect(null);
      setDrawerMemory(closeDrawer);
      actions?.clearDetail();
    }
  }, [resourceDetailsVisible, inspect, actions]);
  const drawerEntered = useRef(false);
  const replayDrawerEntrance = drawerMemory.open && !drawerEntered.current;
  useEffect(() => { drawerEntered.current = drawerMemory.open; }, [drawerMemory.open]);
  const pageOverride = activePage === 'automations' || activePage === 'tools';
  const opened = list.catalog.find((item) => item.workspaceId === list.openedId)
    ?? list.visible.find((item) => item.workspaceId === list.openedId)
    ?? null;
  const visibleUtility = !splitRun && utility?.workspaceId === opened?.workspaceId ? utility : null;
  const openDirectory = (view: WorkDirectory, trigger?: HTMLElement, automationId?: string, pageId?: string) => {
    if (!opened) return;
    directoryTrigger.current = trigger ?? (document.activeElement instanceof HTMLElement ? document.activeElement : null);
    revealPrimary?.();
    setUtility({ view, workspaceId: opened.workspaceId, automationId, ...(pageId ? { pageId } : {}) });
  };
  const closeDirectory = () => {
    setUtility(null);
    const trigger = directoryTrigger.current;
    directoryTrigger.current = null;
    requestAnimationFrame(() => {
      if (document.activeElement !== document.body) return;
      const destination = trigger?.isConnected && trigger.getClientRects().length
        ? trigger : workPanelTarget?.querySelector<HTMLButtonElement>('button');
      destination?.focus({ preventScroll: true });
    });
  };
  const { slot: switchView, generation: switchGeneration } = useSelectedBotSwitchView(opened?.workspaceId ?? null, opened?.profile.agentConversationId);
  const switchKey = switchView?.readingIdentity();
  const requestedFocus = resolveBotMessageFocus(notificationFocus, attentionFocus);
  // A scope reset starts a fresh view without replaying navigation from its old generation.
  const focusTarget = requestedFocus === attentionFocus && attentionFocus?.viewIdentity && attentionFocus.viewIdentity !== switchKey
    ? null : requestedFocus;
  const warmThread = useMemo(() => Boolean(switchView?.read('timeline')?.value), [switchView, switchGeneration]);
  const work = useBotWorkSessions(switchView, switchGeneration, activePage === 'chat');
  const modelControls = useBotModels(opened?.workspaceId ?? null, opened?.profile ?? null, list.updateProfile, switchView, switchGeneration);
  const publishResourceOwner = useBotResourceOwner(opened?.workspaceId ?? null, onResourceOwnerChange, opened?.profile.agentConversationId, modelControls.path);
  function openBusTimeline(trigger: HTMLButtonElement) {
    drawerTriggerRef.current = trigger;
    setInspect(null);
    revealPrimary?.();
    dismissSplit();
    setDrawerMemory(current => ({ ...openDrawer(current, 'timeline'), sessionId: null }));
    setBusTimelineReveal(current => current + 1);
  }
  const currentDrawerMemory = drawerLoadedFor === opened?.workspaceId ? drawerMemory : closeDrawer(drawerMemory);
  const settingsOpen = currentDrawerMemory.open && !inspect && !split
    && currentDrawerMemory.tab !== 'watch' && currentDrawerMemory.tab !== 'timeline';
  const detailsVisible = inspect && resourceDetailsVisible !== null ? resourceDetailsVisible : currentDrawerMemory.open;
  function openBotSettingsDrawer(
    tab: DrawerSettingsTab,
    trigger?: HTMLElement | null,
    options?: { readonly toggle?: boolean },
  ) {
    if (trigger) drawerTriggerRef.current = trigger;
    if (options?.toggle && settingsOpen && detailsVisible) {
      setInspect(null);
      setDrawerMemory(closeDrawer);
      return;
    }
    setInspect(null);
    dismissSplit();
    revealPrimary?.();
    setDrawerMemory((current) => openDrawer(current, tab));
  }
  const closeInspect = () => {
    if (!inspect?.evidence || (!inspect.replyId && !inspect.replyThreadId)) revealPrimary?.();
    setInspect(current => current?.evidence && current.replyId
      ? { replyId: current.replyId, evidence: null, rounds: null }
      : current?.evidence && current.replyThreadId
        ? { replyThreadId: current.replyThreadId, evidence: null, rounds: null }
        : null);
  };
  const inspectRef = useRef(inspect);
  const closeInspectRef = useRef(closeInspect);
  inspectRef.current = inspect;
  closeInspectRef.current = closeInspect;
  const onCloseReplyDetails = useCallback(() => {
    if (resourceOpenRef.current && !inspectRef.current?.evidence) actions?.close();
    else closeInspectRef.current();
  }, [actions]);
  const onCloseReplyThread = useCallback(() => {
    if (resourceOpenRef.current && !inspectRef.current?.evidence) actions?.close();
    else {
      setInspect(null);
      setDrawerMemory(closeDrawer);
    }
  }, [actions]);

  const activeTaskSessionId = activeNavView?.kind === 'task' && activeNavView.workspaceId === opened?.workspaceId
    ? activeNavView.sessionId
    : null;

  const scopedView = activeNavView?.workspaceId === opened?.workspaceId ? activeNavView : null;
  const activeMatter = scopedView?.kind === 'matter' ? scopedView.matter
    : scopedView?.kind === 'task' ? scopedView.matterRun?.matter ?? null : null;
  const selectedRun = scopedView?.kind === 'task' ? scopedView.matterRun?.run : undefined;
  const matterRead = useMatterDetail(opened?.workspaceId ?? null, activeMatter?.matterId ?? null, Boolean(opened?.logicalConversationId));
  const [replyTarget, setReplyTarget] = useState<{ matterId: string; id: string }>();
  const matterTarget = matterRead.value?.matter ?? activeMatter;
  const currentRun = selectedRun ? matterRead.value?.runs.find(run => matterRunKey(run) === matterRunKey(selectedRun)) ?? selectedRun : undefined;

  const openBotView = useCallback((workspaceId: string) => {
    setUtility(null); setGroupId(null); dismissSplit();
    if (workspaceId !== opened?.workspaceId) {
      const conversationId = list.catalog.find(item => item.workspaceId === workspaceId)?.profile.agentConversationId;
      const view = botSwitchViewCache.lookup({ workspaceId, conversationId });
      publishResourceOwner?.(workspaceId, conversationId, view?.read('detail')?.value?.path);
    }
    closeInspector();
    list.openBot(workspaceId);
    setNav((current) => navigateTo(current, { kind: 'bot', workspaceId }));
  }, [list, closeInspector, opened?.workspaceId, publishResourceOwner, dismissSplit]);

  const openMatterView = (workspaceId: string, matter: MatterTarget) => {
    revealPrimary?.();
    setInspect(null);
    closeInspector();
    setDrawerMemory(current => closeDrawer(current));
    setNav(current => {
      const previous = current.stack[current.index - 1];
      return previous?.kind === 'matter' && previous.workspaceId === workspaceId && previous.matter.matterId === matter.matterId
        ? navigateBack(current) : navigateTo(current, { kind: 'matter', workspaceId, matter });
    });
  };

  const openTaskView = useCallback((workspaceId: string, sessionId: string,
    context?: { matter: MatterTarget; run: MatterRun }) => {
    revealPrimary?.();
    setInspect(null);
    closeInspector();
    setDrawerMemory((current) => closeDrawer(current));
    list.openBot(workspaceId);
    setNav((current) => navigateTo(current, { kind: 'task', workspaceId, sessionId,
      ...(context ? { matterRun: context } : {}) }));
  }, [list, revealPrimary, closeInspector]);

  const goBack = useCallback(() => {
    resetSplit();
    setNav((current) => {
      if (!canGoBack(current)) return current;
      const next = navigateBack(current);
      const target = currentNavigationView(next);
      if (target) {
        const returnTarget = jumpReturn.current;
        if (returnTarget?.from === target.workspaceId && returnTarget.to === list.openedId) {
          setJumpFocus(returnTarget.toolCallId);
          jumpReturn.current = null;
        }
        list.openBot(target.workspaceId);
      }
      closeInspector();
      return next;
    });
  }, [list, closeInspector, resetSplit]);

  const goForward = useCallback(() => {
    resetSplit();
    setNav((current) => {
      if (!canGoForward(current)) return current;
      const next = navigateForward(current);
      const target = currentNavigationView(next);
      if (target) list.openBot(target.workspaceId);
      closeInspector();
      return next;
    });
  }, [list, closeInspector, resetSplit]);

  // Keep NavigationState synchronized when list.openedId changes externally (e.g. startup or creation)
  useEffect(() => {
    if (!list.openedId) return;
    setNav((current) => {
      const active = currentNavigationView(current);
      if (active?.workspaceId === list.openedId) return current;
      return navigateTo(current, { kind: 'bot', workspaceId: list.openedId! });
    });
  }, [list.openedId]);

  useEffect(() => {
    if (!jumpFocus) return;
    const focus = () => {
      const chip = document.querySelector<HTMLButtonElement>(`.bot-concierge-jump[data-concierge-call="${CSS.escape(jumpFocus)}"]`);
      if (!chip) return;
      chip.focus({ preventScroll: true });
      setJumpFocus(null);
    };
    const observer = new MutationObserver(focus);
    observer.observe(document.querySelector('.bot-main') ?? document.body, { subtree: true, childList: true });
    focus();
    const timeout = window.setTimeout(() => setJumpFocus(null), 1000);
    return () => { observer.disconnect(); window.clearTimeout(timeout); };
  }, [jumpFocus, list.openedId]);

  const avatarMoods = useMemo(() => new Map(list.catalog.map(item => {
    const mood = botAvatarMood(item.state, replyFlash === item.workspaceId);
    return [item.workspaceId, replyFlash !== item.workspaceId && mood !== 'needs_you' && (mood !== 'error' || replyPresence?.mood !== 'idle') && item.workspaceId === opened?.workspaceId
      && replyPresence?.workspaceId === item.workspaceId && replyPresence.mood ? replyPresence.mood : mood] as const;
  })), [list.catalog, replyFlash, opened?.workspaceId, replyPresence]);
  const openedAvatarMood = opened ? avatarMoods.get(opened.workspaceId) ?? botAvatarMood(opened.state) : 'idle';
  const capabilities = useBotCapabilities(modelControls.path ? opened?.workspaceId ?? null : null, modelControls.path ?? '', opened?.profile ?? null, list.updateProfile);
  const openedIdRef = useRef(list.openedId);
  const firstVisibleIdRef = useRef(list.visible[0]?.workspaceId ?? '');
  openedIdRef.current = list.openedId;
  firstVisibleIdRef.current = list.visible[0]?.workspaceId ?? '';
  const onboarding = botOnboardingStep({
    hasModel,
    botCount: list.catalog.length,
    ready: list.status === 'ready',
  });
  const computeNeedsYouCount = () => list.catalog.reduce(
    (total, entry) => total + resolveAttentionBadgeCount(entry.workspaceId, entry.state.needsYou),
    0,
  );
  const needsYouCount = useSyncExternalStore(
    subscribeProjectionAttention,
    computeNeedsYouCount,
    computeNeedsYouCount,
  );

  const openedActive = useMemo(
    () => (opened ? sidebarActiveSessionsOf(opened, work.available ? work.sessions : null) : { items: [], total: 0 }),
    [opened, work.available, work.sessions],
  );
  const openedHistoryTotal = useMemo(
    () => historyTotalOf(opened, work.available ? work.sessions : null),
    [opened, work.available, work.sessions],
  );
  const [workFocus, setWorkFocus] = useState<WorkPanelFocusRequest | null>(null);
  const revealWork = (workspaceId: string, sessionId: string) => {
    if (!opened || workspaceId !== opened.workspaceId) return;
    const matterId = work.sessions.find(session => session.sessionId === sessionId)?.matterId || undefined;
    setWorkFocus(current => ({ token: (current?.token ?? 0) + 1, sessionId, ...(matterId ? { matterId } : {}) }));
  };
  const liveTaskSession = useMemo(
    () => (activeTaskSessionId ? work.sessions.find((s) => s.sessionId === activeTaskSessionId) ?? null : null),
    [activeTaskSessionId, work.sessions],
  );
  const taskReport = useTaskReport(opened?.workspaceId ?? '', activeTaskSessionId, Boolean(activeTaskSessionId && !pageOverride),
    liveTaskSession?.status, work.available || !liveTaskSession,
    `${liveTaskSession?.sourceRevision ?? ''}:${liveTaskSession?.observationRevision ?? ''}`,
    liveTaskSession?.status === 'running' ? 3_600 : undefined);
  const activeTaskSession = taskWorkspaceSession(liveTaskSession, taskReport, work.available, i18n);
  const currentRunSession = currentRun ? runSession(currentRun, work.index)
    ?? (activeTaskSession && (activeTaskSession.followUpEpoch ?? 0) === currentRun.followUpEpoch ? activeTaskSession : undefined) : undefined;
  const historicalRun = Boolean(currentRun && (!currentRunSession || currentRunSession.status === 'unavailable'));
  const openMatterEvidence = (evidenceRef: string) => {
    const trigger = document.activeElement;
    if (trigger instanceof HTMLElement) drawerTriggerRef.current = trigger;
    setInspect({ evidence: { ok: false, evidenceRef, kind: 'observation', summary: '', truncated: false, code: '' }, rounds: null });
    setDrawerMemory(current => openDrawer(current));
  };
  const taskTitle = activeTaskSession?.title && activeTaskSession.title !== activeTaskSessionId
    ? activeTaskSession.title : openedActive.items.find(t => t.sessionId === activeTaskSessionId)?.title;
  const activeTaskTitle = taskTitle && taskTitle !== activeTaskSessionId ? taskTitle : i18n.t('projectAgent.chat.work.related');
  const verification = activeTaskSession?.verification;
  const verdict = activeTaskSession && verification && !isActivelyVerifying(activeTaskSession)
    ? verdictStrip(verification, isZh, activeTaskSession.presentation)
    : null;

  useLayoutEffect(() => {
    const title = taskTitleRef.current;
    if (!title) return;
    const { activeElement, body } = title.ownerDocument;
    if (activeElement === body || activeElement?.closest('[hidden], [inert]')) title.focus({ preventScroll: true });
  }, [activeTaskSessionId, activePage]);

  const openInspectorTab = useCallback((tab: InspectorTab) => {
    if (resourceOpenRef.current) actions?.close();
    setInspectorTab(tab);
  }, [actions]);
  const toggleInspector = useCallback(() => {
    if (inspectorOpen) closeInspector();
    else openInspectorTab('brief');
  }, [inspectorOpen, closeInspector, openInspectorTab]);

  useEffect(() => {
    setInspect(null);
    setReplyThreadCount(undefined);
    setTaskContext(null);
    setTaskRequest(null);
    setReplyFlash(null);
    setDrawerLoadedFor(null);
    closeInspector();
  }, [opened?.workspaceId, closeInspector]);

  const previousPageRef = useRef(activePage);
  useEffect(() => {
    if (previousPageRef.current === 'tools' && activePage !== 'tools') {
      void capabilities.refresh();
    }
    previousPageRef.current = activePage;
  }, [activePage, capabilities.refresh]);

  useEffect(() => () => {
    if (replyTimerRef.current) clearTimeout(replyTimerRef.current);
  }, []);

  const announceReply = useCallback((workspaceId: string) => {
    if (replyTimerRef.current) clearTimeout(replyTimerRef.current);
    setReplyFlash(workspaceId);
    replyTimerRef.current = setTimeout(() => setReplyFlash(null), 850);
  }, []);

  useEffect(() => {
    const workspaceId = opened?.workspaceId;
    if (!workspaceId) return;
    const memory = readDrawerMemory(workspaceId, {
      get: (key) => localStorage.getItem(key),
      set: (key, value) => localStorage.setItem(key, value),
    });
    const watchTarget = pendingWatch.current;
    const drawerRequest = pendingDrawer.current;
    pendingWatch.current = undefined;
    pendingDrawer.current = undefined;
    setDrawerMemory(watchTarget && watchTarget.workspaceId === workspaceId
      ? { ...openDrawer(memory, 'watch'), objectiveId: watchTarget.objectiveId }
      : drawerRequest && drawerRequest.workspaceId === workspaceId
        ? openDrawer(memory, drawerRequest.tab)
        : memory);
    setDrawerLoadedFor(workspaceId);
  }, [opened?.workspaceId]);

  useEffect(() => {
    const workspaceId = opened?.workspaceId;
    if (!workspaceId || drawerLoadedFor !== workspaceId) return;
    writeDrawerMemory(workspaceId, drawerMemory, {
      get: (key) => localStorage.getItem(key),
      set: (key, value) => localStorage.setItem(key, value),
    });
  }, [drawerMemory, drawerLoadedFor, opened?.workspaceId]);

  useEffect(() => {
    if (!notificationFocus || handledNotificationRef.current === notificationFocus.requestId) return;
    const workspaceId = notificationFocus.workspaceId
      || (notificationFocus.drawerTab === 'memory' ? (openedIdRef.current || firstVisibleIdRef.current) : '');
    if (!workspaceId) return;
    handledNotificationRef.current = notificationFocus.requestId;
    setInspect(null);
    if (notificationFocus.sessionId) {
      openTaskView(workspaceId, notificationFocus.sessionId);
      return;
    }
    openBotView(workspaceId);
    if (notificationFocus.drawerTab) {
      const tab = notificationFocus.drawerTab === 'tasks' ? 'general' : notificationFocus.drawerTab;
      setDrawerMemory((current) => openDrawer(current, tab));
    }
  }, [openBotView, openTaskView, notificationFocus]);

  useEffect(() => window.peerAgent?.onResourceWindowReturn?.(request => {
    if (!request?.context || !Number.isFinite(request.expiresAt) || request.expiresAt <= Date.now()) return;
    const { context } = request;
    setInspect(null);
    openBotView(context.owner.workspaceId);
    onClosePage();
  }), [openBotView, onClosePage]);

  useEffect(() => window.peerAgent?.onBrowserWindowReturn?.(request => {
    if (!request?.workspaceId || !Number.isFinite(request.expiresAt) || request.expiresAt <= Date.now()) return;
    setInspect(null);
    openBotView(request.workspaceId);
    onClosePage();
  }), [openBotView, onClosePage]);

  const lookingAtBot = Boolean(opened?.workspaceId) && (!visibleUtility && !group || splitRun) && !pageOverride && activePage !== 'settings';
  useEffect(() => {
    const workspaceId = lookingAtBot ? opened?.workspaceId : '';
    if (!workspaceId) {
      void clientApi.projectAgentMarkRead({ workspaceId: opened?.workspaceId || '_', viewing: false }).catch(() => {});
      return;
    }
    void clientApi.projectAgentMarkRead({ workspaceId }).catch(() => {});
  }, [lookingAtBot, opened?.workspaceId]);

  const sidebarHidden = nav.sidebarCollapsed || navigationCollapsed;
  const toggleSidebar = () => {
    focusSidebarToggle.current = document.activeElement === sidebarToggle.current
      || (!sidebarHidden && Boolean(document.activeElement?.closest('.bot-column')));
    if (navigationCollapsed) actions?.close();
    setNav(current => toggleSidebarCollapsed(current, !sidebarHidden));
  };
  useLayoutEffect(() => {
    if (!focusSidebarToggle.current) return;
    focusSidebarToggle.current = false;
    sidebarToggle.current?.focus({ preventScroll: true });
  }, [sidebarHidden]);

  const openListSearch = () => {
    setSearchOpen(true);
    if (navigationCollapsed) actions?.close();
    if (nav.sidebarCollapsed) setNav(current => toggleSidebarCollapsed(current, false));
    if (searchRef.current && !sidebarHidden) {
      searchRef.current.focus();
      searchRef.current.select();
    } else {
      focusSearchPending.current = true;
    }
  };

  useEffect(() => {
    if (!showSearchInput || sidebarHidden || !focusSearchPending.current) return;
    focusSearchPending.current = false;
    searchRef.current?.focus();
    searchRef.current?.select();
  }, [showSearchInput, sidebarHidden]);

  const openNewBot = () => {
    setErrorCode('');
    list.setSheetOpen(true);
  };
  useDesktopShortcutHandler((action, target) => {
    if (list.sheetOpen || interactionLayers.modal()) return;
    switch (action) {
      case 'back':
      case 'forward':
        if (typingTarget(target)) return;
        if (action === 'back') goBack();
        else goForward();
        return true;
      case 'toggleSidebar': toggleSidebar(); return true;
      case 'filterBots': openListSearch(); return true;
      case 'newBot': openNewBot(); return true;
      case 'toggleDrawer': {
        if (!lookingAtBot || splitRun || visibleUtility) return;
        const toggle = workPanelTarget?.querySelector<HTMLButtonElement>('.bot-work-panel-toggle');
        if (!toggle) return;
        revealPrimary?.();
        toggle.click();
        return true;
      }
      case 'globalSearch':
        if (!onOpenSearch) { openListSearch(); return true; }
        return;
      case 'escape':
        if (target === searchRef.current && !list.query) {
          setSearchOpen(false);
          searchTriggerRef.current?.focus();
          return true;
        }
        return;
    }
    if (action.startsWith('switchBot:')) {
      const next = list.visible[Number(action.slice('switchBot:'.length))];
      if (next) { openBotView(next.workspaceId); return true; }
    }
  }, activePage !== 'settings');

  useEffect(() => {
    if (list.sheetOpen || pageOverride) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.target !== searchRef.current || event.defaultPrevented || isImeKey(event)) return;
      if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
        event.preventDefault();
        list.setHighlightedId(moveBotSelection(list.visible, list.highlightedId, event.key === 'ArrowDown' ? 1 : -1));
      } else if (event.key === 'Enter' && !event.metaKey && !event.ctrlKey) {
        const next = enterBotSelection(list.visible, list.highlightedId);
        if (next) { event.preventDefault(); openBotView(next); }
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [list, pageOverride, openBotView]);

  const emptyLabel = list.status === 'loading'
    ? i18n.t('projectAgent.list.loading')
    : list.status === 'disabled'
      ? i18n.t('projectAgent.list.unavailable')
      : list.status === 'error'
        ? i18n.t('projectAgent.list.loadFailed')
        : list.searching
          ? i18n.t('projectAgent.list.emptySearch')
          : list.needsYouOnly
            ? i18n.t('projectAgent.list.emptyNeedsYou')
            : i18n.t('projectAgent.list.empty');

  const onResizeStart = (event: ReactPointerEvent<HTMLDivElement>) => {
    const handle = event.currentTarget;
    const shell = handle.closest<HTMLElement>('.bot-shell');
    const startX = event.clientX;
    const startWidth = list.width;
    let liveWidth = startWidth;
    if (resizeGesture.start(event, {
      onMove: x => {
        liveWidth = clampBotListWidth(startWidth + x - startX);
        // Update CSS custom property directly on the shell DOM node during drag
        // to avoid re-rendering BotListShell + BotConversation and writing localStorage every frame.
        handle.setAttribute('aria-valuenow', String(liveWidth));
        if (shell) shell.style.setProperty('--peer-bot-list-width', `${liveWidth}px`);
        else list.setWidth(liveWidth);
      },
      onEnd: committed => {
        handle.removeAttribute('data-active');
        handle.setAttribute('aria-valuenow', String(committed ? liveWidth : startWidth));
        if (committed) list.setWidth(liveWidth);
        else {
          if (shell) shell.style.setProperty('--peer-bot-list-width', `${startWidth}px`);
          list.setWidth(startWidth);
        }
      },
    })) handle.setAttribute('data-active', 'true');
  };

  const handleCiteToBot = useCallback((ref: InputDraftTaskRef, prefillText?: string) => {
    if (!opened || !switchKey) return;
    setCiteRequest((current) => ({
      workspaceId: opened.workspaceId,
      viewIdentity: switchKey,
      ref,
      prefillText,
      id: (current?.id ?? 0) + 1,
    }));
    openBotView(opened.workspaceId);
  }, [opened, openBotView, switchKey]);

  const handleCiteWorkspaceToBot = useCallback((targetWorkspaceId: string, ref: InputDraftTaskRef, prefillText?: string) => {
    setCiteRequest((current) => ({
      workspaceId: targetWorkspaceId,
      viewIdentity: targetWorkspaceId === opened?.workspaceId ? switchKey : undefined,
      ref,
      prefillText,
      id: (current?.id ?? 0) + 1,
    }));
    openBotView(targetWorkspaceId);
  }, [opened?.workspaceId, openBotView, switchKey]);

  const handleBackToBotFromTask = useCallback((focusMessageId?: string) => {
    if (!opened || !switchKey) return;
    openBotView(opened.workspaceId);
    if (focusMessageId) {
      setAttentionFocus({
        workspaceId: opened.workspaceId,
        messageId: focusMessageId,
        requestId: --attentionRequestRef.current,
        notificationRequestId: notificationFocus?.requestId ?? null,
        viewIdentity: switchKey,
      });
    }
  }, [opened, openBotView, notificationFocus?.requestId, switchKey]);

  const openTaskConversation = useCallback((request: Omit<TaskConversationRequest, 'id'>) => {
    if (!opened || !switchKey) return;
    revealPrimary?.();
    setInspect(null);
    setDrawerMemory(current => closeDrawer(current));
    openBotView(opened.workspaceId);
    setTaskRequest(current => ({ ...request, viewIdentity: switchKey, id: (current?.id ?? 0) + 1 }));
  }, [opened, openBotView, revealPrimary, switchKey]);

  const openedWorkspaceId = opened?.workspaceId;
  useEffect(() => {
    const onOpenPermissions = (event: Event) => {
      const detail = (event as CustomEvent<{ workspaceId?: string }>).detail;
      if (!detail?.workspaceId || detail.workspaceId === openedWorkspaceId) {
        setDrawerMemory(current => openDrawer(current, 'permissions'));
      }
    };
    window.addEventListener('peer:open-bot-permissions', onOpenPermissions);
    return () => window.removeEventListener('peer:open-bot-permissions', onOpenPermissions);
  }, [openedWorkspaceId]);
  const handleBotDeleted = useCallback((workspaceId?: string) => {
    const id = workspaceId ?? openedWorkspaceId;
    if (!id) return;
    botSwitchViewCache.evict(id);
    readBotDetails.invalidate(id);
    if (!workspaceId || workspaceId === openedWorkspaceId) setDrawerMemory(current => closeDrawer(current));
    setNav(current => pruneDeletedWorkspace(current, id));
    void list.reload();
  }, [list.reload, openedWorkspaceId]);
  const requestConversation = useCallback((workspaceId: string, conversationId: string) => {
    conversationToken.current += 1;
    setConversationRequest({ workspaceId, conversationId, token: conversationToken.current });
  }, []);
  const openRosterDrawer = useCallback((workspaceId: string, tab: 'general' | 'brain') => {
    setInspect(null);
    if (opened?.workspaceId !== workspaceId) pendingDrawer.current = { workspaceId, tab };
    openBotView(workspaceId);
    if (opened?.workspaceId === workspaceId) setDrawerMemory(current => openDrawer(current, tab));
  }, [openBotView, opened?.workspaceId]);
  const rosterCommands = useRosterCommands({
    zh: isZh,
    directory,
    openBot: openBotView,
    openGroup: selectGroup,
    reloadBots: () => { void list.reload(); },
    requestConversation,
    openDrawer: openRosterDrawer,
    editGroup: setGroupEditor,
    onDeleted: handleBotDeleted,
    clearGroup: (id) => { if (groupId === id) setGroupId(null); },
  });

  const matterHosted = Boolean(
    split && opened && !group && !visibleUtility && !pageOverride && !splitRun
    && opened.workspaceId === split.workspaceId,
  );
  const sidebarTools = <BotSidebarTools i18n={i18n} collapsed={sidebarHidden}
    toggleRef={sidebarToggle} searchRef={searchTriggerRef} createRef={createTrigger}
    canGoBack={canGoBack(nav)} canGoForward={canGoForward(nav)}
    searchExpanded={onOpenSearch ? undefined : showSearchInput}
    onToggle={toggleSidebar} onSearch={onOpenSearch ?? openListSearch} onBack={goBack} onForward={goForward} onCreate={openNewBot} />;

  const runtimeDirectory = useRuntimeDirectory();
  const [liveAvatar, setLiveAvatar] = useState<{ workspaceId: string } & BotAvatarRuntimeProps | null>(null);
  const onAvatarRuntime = useCallback((next: BotAvatarRuntimeProps) => {
    const workspaceId = openedWorkspaceId;
    if (!workspaceId) return;
    setLiveAvatar(current => current?.workspaceId === workspaceId
      && current.executorKind === next.executorKind
      && current.runtimeManifestId === next.runtimeManifestId ? current : { workspaceId, ...next });
  }, [openedWorkspaceId]);
  const catalogRuntime = (item: {
    profile: Parameters<typeof botAvatarRuntimeProps>[0];
    activeRuntimeBinding?: BotListItem['activeRuntimeBinding'];
  }) => botAvatarRuntimeProps(item.profile, {
    activeRuntimeBinding: item.activeRuntimeBinding,
    entries: runtimeDirectory.entries,
  });
  const headerRuntime = opened && liveAvatar?.workspaceId === opened.workspaceId
    ? liveAvatar
    : catalogRuntime(opened ?? { profile: { kind: 'global' } });
  if (list.bindingInvalid) return <main className="projection-card" role="alert">
    <strong>{isZh ? '无法验证应用与本地服务的签名绑定' : 'Could not verify the signed app and local service'}</strong>
    <p>{isZh ? '已阻止凭据访问。请退出应用，确认安装的是同一版本，再重启并更新绑定。' :
      'Credential access is blocked. Quit the app, check that both versions match, then restart and update the binding.'}</p>
  </main>;
  if (list.cutover !== undefined) return <main className="projection-card" role="status">
    <strong>{isZh ? '需要离线升级本地数据' : 'Offline data upgrade required'}</strong>
    <p>{isZh ? '检测到旧版本地数据。请先退出应用，完成离线迁移后重新打开。原文件已保留。' :
      'Older local data detected. Quit and complete the offline migration before reopening. Original files have been preserved.'}</p>
    <small>{isZh ? '数据版本' : 'Data version'} {list.cutover}</small>
  </main>;
  if (!list.catalog.length && list.status === 'error') return <main className="bot-main-empty bot-catalog-error">
    <div className="bot-main-empty-drag" aria-hidden="true" />
    <div className="projection-card" role="alert">
      <strong>{i18n.t('projectAgent.list.loadFailed')}</strong>
      <button type="button" className="ui-button" onClick={() => void list.reload()}>{i18n.t('resources.retryRead')}</button>
    </div>
  </main>;
  return (
    <BotChannelProvider entries={runtimeDirectory.entries}><ResourceWorkspaceOpenMirror openRef={resourceOpenRef} onOpen={closeInspector} /><OpenVault.Provider value={onOpenRules}><BotSwitchScope.Provider value={switchView}><BotAccessPolicyScope workspaceId={opened?.workspaceId}><TaskCancellationProvider workspaceId={opened?.workspaceId ?? null} onRefresh={work.reload}>
    <div
      className={`bot-shell${sidebarHidden ? ' is-sidebar-collapsed' : ''}`}
      data-bot-shell="open"
      style={{ ['--peer-bot-list-width' as string]: `${list.width}px` }}
    >
      {sidebarHidden ? <div className="bot-collapsed-chrome-bar motion-enter-rise">{sidebarTools}</div> : null}
      <aside
        className={`bot-column${nav.sidebarCollapsed ? ' is-collapsed' : ''}`}
        aria-label={i18n.t('projectAgent.list.brand')}
        aria-hidden={sidebarHidden}
        inert={sidebarHidden || undefined}
      >
        <div className="bot-sidebar-utilbar">{!sidebarHidden ? sidebarTools : null}</div>

        {showSearchInput ? <div className="bot-search-frame">
          <PeerIcon name="search" size={13} className="bot-search-icon" />
          <input
            ref={searchRef}
            aria-controls="bot-list"
            className="bot-search"
            type="search"
            value={list.query}
            placeholder={i18n.t('projectAgent.list.searchPlaceholder')}
            aria-label={i18n.t('projectAgent.list.searchPlaceholder')}
            onChange={(event) => list.setQuery(event.target.value)}
            onBlur={() => setSearchOpen(false)}
          />
        </div> : null}
        <BotList
          roster={{ directory, catalog: list.available, groupId, onGroup: selectGroup, onCreateGroup: () => setGroupEditor('new'), commands: rosterCommands }}
          items={list.visible}
          pinnedId={list.pinnedId}
          createTrigger={createTrigger}
          onCreate={list.globalReady && list.projectCount === 0 && !list.searching && !list.needsYouOnly ? () => {
            setErrorCode('');
            list.setSheetOpen(true);
          } : undefined}
          avatarMoods={avatarMoods}
          highlightedId={list.highlightedId}
          openedId={list.openedId}
          activeSessionId={activeTaskSessionId}
          openedLiveSessions={work.available ? work.sessions : null}
          expandedBots={nav.expandedBots}
          expandedMoreBots={nav.expandedMoreBots}
          emptyLabel={list.catalog.length === 0 && list.status === 'ready' && !list.searching && !list.needsYouOnly
            ? i18n.t('projectAgent.list.empty')
            : emptyLabel}
          i18n={i18n}
          onHighlight={list.setHighlightedId}
          onOpen={openBotView}
          onAttention={openBotAttention}
          onToggleExpand={(workspaceId) => setNav((current) => toggleBotExpanded(current, workspaceId))}
          onToggleMoreTasks={(workspaceId) => setNav((current) => toggleBotMoreTasks(current, workspaceId))}
          onOpenTask={(workspaceId, sessionId) => { revealWork(workspaceId, sessionId); openTaskView(workspaceId, sessionId); }}
        />
        {list.catalog.length === 0 && list.status === 'ready' && !list.searching ? (
          <p className="bot-list-hint">{i18n.t('projectAgent.list.emptyHint')}</p>
        ) : null}
        {needsYouCount > 0 || list.needsYouOnly ? (
          <button
            type="button"
            className="bot-sidebar-attention"
            aria-expanded={attention !== null}
            aria-haspopup="dialog"
            onClick={() => setAttention({})}
          >
            <PeerIcon name="warning" size={13} />
            <span>{i18n.t('projectAgent.list.needsYou', { count: needsYouCount })}</span>
          </button>
        ) : null}
        <footer className="bot-column-footer">
          <button
            ref={settingsButton}
            type="button"
            className="bot-settings-button"
            aria-label={i18n.t('app.settings')}
            aria-haspopup="dialog"
            onClick={(event) => onOpenSettings(event.currentTarget)}
          >
            <PeerIcon className="bot-settings-icon" name="settings" size={14} />
            <span>{i18n.t('app.settings')}</span>
          </button>
          <button
            ref={usageButton}
            type="button"
            className={`bot-usage-button${usageModalOpen ? ' is-active' : ''}`}
            title={i18n.t('projectAgent.usageQuota.title')}
            aria-label={i18n.t('projectAgent.usageQuota.title')}
            aria-haspopup="dialog"
            aria-expanded={usageModalOpen}
            onClick={() => setUsageModalOpen(true)}
          >
            <PeerIcon name="usageChart" size={15} strokeWidth={1.45} />
            {usageAlert && <span className="bot-usage-alert" aria-hidden="true" />}
          </button>
          <MobileRemoteEntry i18n={i18n} usageOpen={usageModalOpen} onOpen={() => setUsageModalOpen(false)}
            onOpenRemoteSettings={onOpenRemoteSettings} />
          <span className="bot-footer-spacer" aria-hidden="true" />
          <div className="ws-footer-version">
            <VersionBadge i18n={i18n} variant="bot-subtitle" />
            <VersionBadge i18n={i18n} variant="bot-upgrade" />
          </div>
        </footer>
        <div
          className="bot-column-resizer"
          role="separator"
          aria-orientation="vertical"
          aria-label={i18n.t('projectAgent.list.columnResize')}
          aria-valuemin={BOT_LIST_WIDTH_MIN}
          aria-valuemax={BOT_LIST_WIDTH_MAX}
          aria-valuenow={list.width}
          tabIndex={0}
          onPointerDown={onResizeStart}
          onDoubleClick={() => list.setWidth(BOT_LIST_WIDTH_DEFAULT)}
          onKeyDown={(event) => {
            if (event.key === 'ArrowLeft') list.setWidth(clampBotListWidth(list.width - 8));
            if (event.key === 'ArrowRight') list.setWidth(clampBotListWidth(list.width + 8));
            if (event.key === 'Home') list.setWidth(BOT_LIST_WIDTH_MIN);
            if (event.key === 'End') list.setWidth(BOT_LIST_WIDTH_MAX);
          }}
        />
      </aside>
      <section hidden={!!split && full && !splitRun && !pageOverride && !matterHosted} data-matter-phase={matterHosted ? (full ? 'full' : 'detail') : 'overview'} className="bot-main" tabIndex={-1} aria-label={opened?.profile.displayName ?? i18n.t('projectAgent.list.mainEmptyTitle')}>
        {pageOverride ? (
          <div className="bot-main-page">
            <button type="button" className="bot-back" onClick={onClosePage}>
              {i18n.t('projectAgent.list.backToBots')}
            </button>
            {activePage === 'automations' ? (
              <AutomationCenter
                isZh={isZh}
                defaultWorkspace={workspacePath}
                initialRunTarget={automationRunTarget}
                onOpenConversation={onOpenConversation}
              />
            ) : (
              <CapabilitiesPanel />
            )}
          </div>
        ) : group && !splitRun ? (
          <GroupThread key={group.meta.id} group={group} bots={list.catalog} directory={directory} i18n={i18n} onEdit={setGroupEditor} onMatter={showMatter} initialMessage={originMessage}/>
        ) : opened ? (
          <div className={warmThread ? 'bot-main-thread' : 'bot-main-thread motion-enter-fade'} key={warmThread ? 'warm' : switchKey}
            data-directory-covered={visibleUtility ? '' : undefined} inert={Boolean(visibleUtility)} aria-hidden={visibleUtility ? true : undefined}>
            <header className={`bot-main-head${matterTarget ? ' is-matter' : activeTaskSessionId ? ' is-task' : ''}`}>
              {matterTarget ? <MatterBreadcrumb key={matterTarget.matterId} workspaceId={opened.workspaceId}
                botName={opened.profile.displayName} matter={matterTarget} run={currentRun} session={currentRunSession}
                isZh={isZh} titleId={taskTitleId} onBot={() => openBotView(opened.workspaceId)}
                onMatter={() => splitRun ? returnToSplit() : openMatterView(opened.workspaceId, matterTarget)}
                onEvidence={currentRun && !historicalRun ? toggleInspector : undefined}
                inspectorOpen={inspectorOpen}
                inspectorId={taskInspectorId}
                detailsButtonRef={inspectorButtonRef} />
              : activeTaskSessionId ? (
                <>
                  <nav className="bot-main-crumbs" aria-label={isZh ? '当前位置' : 'Breadcrumb'}>
                    <button
                      type="button"
                      className="bot-crumb-parent"
                      aria-label={isZh ? `返回机器人对话 · ${opened.profile.displayName}` : `Return to bot chat · ${opened.profile.displayName}`}
                      title={isZh ? '返回机器人对话' : 'Return to bot chat'}
                      onClick={() => openBotView(opened.workspaceId)}
                    >
                      <BotAvatar
                        {...headerRuntime}
                        avatar={opened.profile.avatar}
                        label={opened.profile.displayName}
                        workspaceId={opened.workspaceId}
                        mood={openedAvatarMood}
                      />
                      <span>{opened.profile.displayName}</span>
                    </button>
                    <PeerIcon name="chevronRight" size={14} className="bot-crumb-sep" />
                    <ExecutorIcon kind={executorKindFromRuntime(activeTaskSession?.runtimeIdentity?.runRuntimeKind)} className="bot-crumb-cli" />
                    <h1 ref={taskTitleRef} id={taskTitleId} tabIndex={-1} className="bot-crumb-current" title={activeTaskTitle}>{activeTaskTitle}</h1>
                    {activeTaskSession ? <TaskExecutionDuration surface="header" timing={activeTaskSession} i18n={i18n} /> : null}
                    {verdict?.tone ? (
                      <button type="button" className="bot-task-verdict" data-tone={verdict.tone}
                        aria-label={verdict.label} title={verdict.label}
                        aria-controls={inspectorOpen ? taskInspectorId : undefined}
                        onClick={() => openInspectorTab('verdict')}>
                        <PeerIcon name={verdict.tone === 'good' ? 'check' : 'warning'} size={13} />
                        <span>{verdict.label}</span>
                      </button>
                    ) : null}
                  </nav>
                  <HostLeasePill i18n={i18n} names={botNames} onOpenTimeline={openBusTimeline} />
                  <BotCapabilitiesButton
                    mode="inherited"
                    botName={opened.profile.displayName}
                    capabilities={capabilities}
                    i18n={i18n}
                    onAdjustOnBot={() => {
                      openBotView(opened.workspaceId);
                      openBotSettingsDrawer('brain', undefined, { toggle: false });
                    }}
                  />
                </>
              ) : (
                <>
                  <div className="bot-main-identification">
                    <button ref={attachDrawerIdentity} type="button" className="bot-main-identity"
                      aria-label={`${opened.profile.displayName} · ${i18n.t('projectAgent.list.profile')}`}
                      title={i18n.t('projectAgent.list.profile')} aria-expanded={settingsOpen && detailsVisible}
                      onClick={(event) => openBotSettingsDrawer('general', event.currentTarget, { toggle: true })}>
                      <BotAvatar {...headerRuntime} avatar={opened.profile.avatar} label={opened.profile.displayName} workspaceId={opened.workspaceId}
                        animate mood={openedAvatarMood} />
                      <span className="bot-main-title">{opened.profile.displayName}</span>
                      <PeerIcon name="chevronRight" size={12} className="bot-main-identity-chevron" />
                    </button>
                    <HostLeasePill i18n={i18n} names={botNames} onOpenTimeline={openBusTimeline} />
                    {isGlobalBotProfile(opened.profile) ? <span ref={setNewConversationTarget} /> : null}
                  </div>
                  <BotCapabilitiesButton
                    mode="bot"
                    botName={opened.profile.displayName}
                    capabilities={capabilities}
                    i18n={i18n}
                    onOpenDrawerCapabilities={(trigger) => openBotSettingsDrawer('brain', trigger, { toggle: false })}
                    onOpenGlobalPlugins={onOpenCapabilities}
                  />
                </>
              )}
              <span className="bot-work-panel-header-slot" ref={setWorkPanelTarget} />
              {!matterTarget && (
                <>
                  <BotResourceButton isZh={isZh} />
                  {activeTaskSessionId ? (
                    <button
                      ref={inspectorButtonRef}
                      type="button"
                      className={`bot-profile is-icon bot-inspector-toggle${inspectorOpen ? ' is-active' : ''}`}
                      aria-expanded={inspectorOpen}
                      aria-controls={inspectorOpen ? taskInspectorId : undefined}
                      aria-label={isZh ? '任务详情' : 'Task details'}
                      title={isZh ? '任务详情' : 'Task details'}
                      onClick={toggleInspector}
                    >
                      <PeerIcon name="info" size={16} />
                    </button>
                  ) : (
                    <button
                      ref={attachDrawerSettings}
                      type="button"
                      className={`bot-profile is-icon bot-drawer-settings-toggle${settingsOpen && detailsVisible ? ' is-active' : ''}`}
                      aria-label={i18n.t('projectAgent.list.profile')}
                      title={i18n.t('projectAgent.list.profile')}
                      aria-expanded={settingsOpen && detailsVisible}
                      onClick={(event) => openBotSettingsDrawer('general', event.currentTarget, { toggle: true })}
                    >
                      <PeerIcon name="settings" size={16} />
                    </button>
                  )}
                </>
              )}
            </header>
            {!matterTarget && !activeTaskSessionId && <ComputerUseEmergencyStop i18n={i18n}
              conversationId={opened.profile.agentConversationId ?? null} />}
            <BotDocumentPreview key={switchKey} workspaceId={opened.workspaceId} i18n={i18n}>
              <div className="bot-main-stage-convo">
                <BotConversation botId={opened.botId} logicalConversationId={opened.logicalConversationId}
                  activeRuntimeBinding={opened.activeRuntimeBinding}
                  onAvatarRuntime={onAvatarRuntime}
                  workIndex={work.index}
                  onRefreshWork={work.reload}
                  suppressWorkPanel={!!split && !matterHosted}
                  matterDetail={matterHosted && split ? <MatterSplit embedded target={split} full={full} hidden={false} onBack={() => {
                    dismissSplit();
                    setWideWorkPanelPreference('docked');
                  }} botName={opened.profile.displayName} onFull={() => setFull(!full)} onClose={closeMatterPanel} i18n={i18n}
                    work={work.index} onOrigin={(messageId, groupId) => {
                      if (groupId) { selectGroup(groupId); setOriginMessage(messageId); return; }
                      openBotView(split.workspaceId);
                      setAttentionFocus({ workspaceId: split.workspaceId, messageId, requestId: --attentionRequestRef.current,
                        notificationRequestId: notificationFocus?.requestId ?? null });
                    }} onRun={(matter, run) => { setSplitRun(true); openTaskView(split.workspaceId, run.sessionId, { matter, run }); }} /> : undefined}
                  matterDetailFull={matterHosted && full}
                  coverWorkPanel={currentDrawerMemory.open && (!inspect || !!resourceDetailsVisible)}
                  onRevealWorkPanel={() => {
                    if (!currentDrawerMemory.open) return;
                    if (inspect) {
                      if (resourceDetailsVisible) {
                        actions?.close();
                        actions?.clearDetail();
                        revealPrimary?.();
                        setInspect(null);
                        setDrawerMemory(closeDrawer);
                      }
                    } else {
                      setDrawerMemory(closeDrawer);
                    }
                  }}
                  onCloseMatterPane={split && !splitRun ? closeMatterPanel : undefined}
                  workPanelTarget={workPanelTarget}
                  projectMaterialsTarget={projectMaterialsTarget}
                  newConversationTarget={newConversationTarget}
                  selectedMatterId={split?.matterId ?? matterTarget?.matterId ?? null}
                  onOpenMatter={matter => showChatMatter(opened.workspaceId, matter)}
                  matterPane={matterTarget ? <MatterDetailView key={matterTarget.matterId} workspaceId={opened.workspaceId}
                    replyTarget={replyTarget?.matterId === matterTarget.matterId ? replyTarget : undefined} matterId={matterTarget.matterId} focusDecision={activeMatter?.focusDecision} read={matterRead} hidden={Boolean(currentRun)} workIndex={work.index}
                    i18n={i18n} isZh={isZh} botName={opened.profile.displayName} onEvidence={openMatterEvidence}
                    onOrigin={(messageId, groupId) => {
                      if (groupId) { selectGroup(groupId); setOriginMessage(messageId); return; }
                      openBotView(opened.workspaceId);
                      setAttentionFocus({ workspaceId: opened.workspaceId, messageId, requestId: --attentionRequestRef.current,
                        notificationRequestId: notificationFocus?.requestId ?? null });
                    }}
                    onRun={run => openTaskView(opened.workspaceId, run.sessionId, { matter: matterTarget, run })} /> : null}
                  key={opened.workspaceId}
                  workspaceId={opened.workspaceId}
                  openConversationRequest={conversationRequest}
                  seenConversationToken={seenConversationToken}
                  profile={opened.profile}
                  viewing={lookingAtBot}
                  modelControls={modelControls}
                  avatar={opened.profile.avatar}
                  label={opened.profile.displayName}
                  avatarMood={openedAvatarMood}
                  i18n={i18n}
                  onReplyArrived={announceReply}
                  onReplyPresenceChange={updateReplyPresence}
                  onLocateSession={(sessionId) => { revealWork(opened.workspaceId, sessionId); openTaskView(opened.workspaceId, sessionId); }}
                  onOpenWorkSession={(sessionId) => openTaskView(opened.workspaceId, sessionId)}
                  onTaskConversation={openTaskConversation}
                  onOpenDocuments={trigger => openDirectory('pages', trigger)}
                  onOpenPage={pageId => { dismissSplit(); openDirectory('pages', undefined, undefined, pageId); }}
                  onOpenAutomations={(trigger, automationId) => openDirectory('routines', trigger, automationId)}
                  wideWorkPanelPreference={wideWorkPanelPreference}
                  onWideWorkPanelPreference={setWideWorkPanelPreference}
                  onDismissWorkFocus={() => setWorkFocus(null)}
                  onOpenProviders={onOpenProviders}
                  onOpenRuntimes={onOpenRuntimes}
                  hasModel={hasModel}
                  onModelConnected={onModelConnected}
                  onOpenProjectBot={async (workspaceId, toolCallId) => {
                    const result = await readBotDetails(workspaceId, true);
                    if (!result.ok || !result.item || isGlobalBotProfile(result.item.profile)) return false;
                    await list.reload();
                    if (openedIdRef.current !== opened.workspaceId) return false;
                    jumpReturn.current = { from: opened.workspaceId, to: workspaceId, toolCallId };
                    openBotView(workspaceId);
                    return true;
                  }}
                  onOpenManagement={(objectiveId) => {
                    const trigger = document.activeElement;
                    if (trigger instanceof HTMLButtonElement) drawerTriggerRef.current = trigger;
                    setInspect(null);
                    setDrawerMemory(current => ({ ...openDrawer(current, objectiveId ? 'watch' : 'general'), objectiveId }));
                  }}
                  contextSessionId={activeTaskSessionId}
                  onTaskContext={setTaskContext}
                  taskRequest={taskRequest?.viewIdentity === switchKey ? taskRequest : null}
                  citeRequest={citeRequest?.workspaceId === opened.workspaceId && (!citeRequest.viewIdentity || citeRequest.viewIdentity === switchKey) ? citeRequest : null}
                  onCiteToBot={handleCiteToBot}
                  historyTotal={openedHistoryTotal}
                  focusRequest={workFocus?.token ? workFocus : null}
                  replyDetailsId={inspect?.replyId ?? null}
                  replyDetailsTarget={replyDetailsTarget}
                  expandedReplyId={detailsVisible && !inspect?.evidence ? inspect?.replyId : null}
                  onCloseReplyDetails={onCloseReplyDetails}
                  replyThreadId={inspect?.replyThreadId ?? null}
                  replyThreadTarget={replyThreadTarget}
                  expandedReplyThreadId={detailsVisible && !inspect?.evidence ? inspect?.replyThreadId : null}
                  onCloseReplyThread={onCloseReplyThread}
                  onReplyThreadCount={setReplyThreadCount}
                  onInspect={(next) => {
                    if (split) dismissSplit();
                    const trigger = document.activeElement;
                    if (trigger instanceof HTMLButtonElement && !trigger.closest('.bot-drawer-body')) drawerTriggerRef.current = trigger;
                    setInspect(next);
                    setDrawerMemory((current) => openDrawer(current));
                  }}
                  focusMessageId={focusTarget?.workspaceId === opened.workspaceId ? focusTarget.messageId : null}
                  focusRequestId={focusTarget?.workspaceId === opened.workspaceId ? focusTarget.requestId : 0}
                  taskWorkspace={activeTaskSessionId ? (
                    historicalRun ? <MatterReadOnlyRun workspaceId={opened.workspaceId} sessionId={activeTaskSessionId}
                      run={currentRun} session={activeTaskSession} isZh={isZh} i18n={i18n} onEvidence={openMatterEvidence} />
                    : <TaskWorkspaceView
                      key={`${opened.workspaceId}:${activeTaskSessionId}:${currentRun?.followUpEpoch ?? ''}`}
                      matterRun={currentRun}
                      onReply={matterTarget ? id => {
                        setReplyTarget({ matterId: matterTarget.matterId, id });
                        dismissSplit();
                        openMatterView(opened.workspaceId, matterTarget);
                      } : undefined}
                      onRefreshMatter={() => void matterRead.reload()}
                      matterId={matterTarget?.matterId}
                      workspaceId={opened.workspaceId}
                      workspacePath={modelControls.path ?? ''}
                      profile={opened.profile}
                      sessionId={activeTaskSessionId}
                      session={activeTaskSession}
                      title={activeTaskTitle}
                      titleId={taskTitleId}
                      taskReport={taskReport}
                      context={taskContext?.sessionId === activeTaskSessionId ? taskContext : null}
                      models={modelControls.models}
                      inspectorId={taskInspectorId}
                      inspectorTab={inspectorTab}
                      inspectorTriggerRef={inspectorButtonRef}
                      i18n={i18n}
                      isZh={isZh}
                      onOpenInspectorTab={openInspectorTab}
                      onCloseInspector={closeInspector}
                      onBackToBot={matterTarget ? () => openMatterView(opened.workspaceId, matterTarget) : handleBackToBotFromTask}
                      onTaskConversation={openTaskConversation}
                      onOpenTask={(nextSessionId) => openTaskView(opened.workspaceId, nextSessionId)}
                      onCiteToBot={handleCiteToBot}
                      onRefreshSessions={work.reload}
                    />
                  ) : null}
                />
              </div>
            </BotDocumentPreview>
          </div>
        ) : onboarding && list.globalUnavailable ? (
          <BotOnboarding
            step={onboarding} onConnected={onModelConnected}
            i18n={i18n}
            onConnect={() => onOpenProviders?.()}
            onCreate={() => {
              setErrorCode('');
              list.setSheetOpen(true);
            }}
          />
        ) : (
          <div className="bot-main-empty">
            <div className="bot-main-empty-drag" aria-hidden="true" />
            <div className="bot-main-empty-content">
              <div className="bot-home-hero">
                <span className="bot-home-emblem" aria-hidden="true">
                  <img className="bot-brand-icon light" src="./logo-light.png" alt="" />
                  <img className="bot-brand-icon dark" src="./logo-dark.png" alt="" />
                </span>
                <h1>{i18n.t('projectAgent.list.mainEmptyTitle')}</h1>
                <p>{i18n.t('projectAgent.list.mainEmptyBody')}</p>
              </div>
              {list.visible.length > 0 ? (
                <div className="bot-main-picks">
                  <div className="bot-main-picks-head">
                    <span className="bot-main-picks-label">{i18n.t('projectAgent.list.recentBots')}</span>
                    <button
                      type="button"
                      className="bot-main-picks-create"
                      onClick={() => {
                        setErrorCode('');
                        list.setSheetOpen(true);
                      }}
                    >
                      <PeerIcon name="plus" size={13} />
                      <span>{isZh ? '新建项目' : 'New project'}</span>
                    </button>
                  </div>
                  <div className={`bot-main-picks-grid${list.visible.length === 1 ? ' is-single' : ''}`}>
                    {list.visible.slice(0, 4).map((item) => {
                      const timeLabel = formatBotListTime(item.lastActiveAt);
                      const cardMood = botAvatarMood(item.state);
                      const previewText = botPreview(item, i18n)
                        || (isZh ? '随时开始新的对话或交代任务' : 'Start a conversation or assign a task');
                      return (
                        <button
                          key={item.workspaceId}
                          type="button"
                          className="bot-main-pick"
                          onClick={() => openBotView(item.workspaceId)}
                        >
                          <div className="bot-main-pick-top">
                            <BotAvatar
                              {...catalogRuntime(item)} avatar={item.profile.avatar}
                              label={item.profile.displayName}
                              workspaceId={item.workspaceId}
                              animate={cardMood !== 'idle'}
                              mood={cardMood}
                            />
                            <span className="bot-main-pick-meta">
                              {resolveAttentionBadgeCount(item.workspaceId, item.state.needsYou) > 0 ? (
                                <span className="bot-main-pick-pill is-warn">
                                  {isZh
                                    ? `待处理 ${resolveAttentionBadgeCount(item.workspaceId, item.state.needsYou)}`
                                    : `${resolveAttentionBadgeCount(item.workspaceId, item.state.needsYou)} pending`}
                                </span>
                              ) : item.state.running > 0 ? (
                                <span className="bot-main-pick-pill is-active">
                                  {isZh ? '进行中' : 'Active'}
                                </span>
                              ) : timeLabel ? (
                                <span className="bot-main-pick-time">{timeLabel}</span>
                              ) : null}
                            </span>
                          </div>
                          <span className="bot-main-pick-copy">
                            <strong>{item.profile.displayName}</strong>
                            <small>{previewText}</small>
                          </span>
                          <span className="bot-main-pick-foot">
                            <span>{i18n.t('projectAgent.list.openBot')}</span>
                            <PeerIcon name="arrowRight" size={13} className="bot-main-pick-arrow" />
                          </span>
                        </button>
                      );
                    })}
                  </div>
                </div>
              ) : null}
              <div className="bot-home-shortcuts" aria-hidden="true">
                <span><kbd>{displayShortcut(bindings.globalSearch.accelerator)}</kbd>{isZh ? '搜索项目与消息' : 'Search projects'}</span>
                <span className="bot-home-shortcuts-dot">·</span>
                <span><kbd>{displayShortcut(FIXED_SHORTCUTS.settings)}</kbd>{isZh ? '设置' : 'Settings'}</span>
              </div>
            </div>
          </div>
        )}
        {opened && visibleUtility && !pageOverride && <WorkspaceWorkDirectory
          key={JSON.stringify([opened.workspaceId, visibleUtility.view, visibleUtility.automationId, visibleUtility.pageId])}
          view={visibleUtility.view}
          focusPage={visibleUtility.pageId}
          onProjectMaterialsTarget={setProjectMaterialsTarget}
          automationId={visibleUtility.automationId}
          workspaceId={isGlobalBotProfile(opened.profile) ? undefined : opened.workspaceId}
          i18n={i18n}
          onBack={closeDirectory}
          onMatter={showMatter}
          onWatch={(workspaceId, objectiveId) => {
            if (opened.workspaceId !== workspaceId) pendingWatch.current = {workspaceId, objectiveId};
            openBotView(workspaceId);
            if (opened.workspaceId === workspaceId) setDrawerMemory(current => ({...openDrawer(current, 'watch'), objectiveId}));
          }}
          targetName={id => list.catalog.find(bot => bot.workspaceId === id)?.profile.displayName
            ?? directory.chats.data?.find(chat => chat.meta.id === id)?.meta.title ?? id}
          renderSchedules={(botId, automationId) => <AutomationCenter isZh={isZh}
            onCreateNew={() => { closeDirectory(); openTaskConversation({draft:getAutomationCopy(isZh).chatDraftTemplate}); }}
            initialAutomationId={automationId}
            defaultWorkspace={botId ? modelControls.path ?? '' : ''}
            onOpenConversation={onOpenConversation} />}
        />}
      </section>
      {split && !pageOverride && !matterHosted && <MatterSplit key={split.workspaceId+':'+split.matterId} target={split} full={full} hidden={splitRun} onBack={() => {
          if (visibleUtility || group) openBotView(split.workspaceId);
          else dismissSplit();
          requestAnimationFrame(() => {
            const toggle = document.querySelector<HTMLButtonElement>('.bot-main-head .bot-work-panel-toggle');
            if (toggle?.getAttribute('aria-expanded') === 'false') toggle.click();
          });
        }}
        botName={list.catalog.find(bot=>bot.workspaceId===split.workspaceId)?.profile.displayName ?? ''} onFull={()=>setFull(!full)} onClose={closeMatter} i18n={i18n}
        work={opened?.workspaceId === split.workspaceId ? work.index : undefined}
        onOrigin={(messageId, groupId) => {
          if (groupId) { selectGroup(groupId); setOriginMessage(messageId); return; }
          openBotView(split.workspaceId);
          setAttentionFocus({ workspaceId: split.workspaceId, messageId, requestId: --attentionRequestRef.current,
            notificationRequestId: notificationFocus?.requestId ?? null });
        }} onRun={(matter,run)=>{setSplitRun(true);openTaskView(split.workspaceId,run.sessionId,{matter,run});}}/>}
      {groupEditor && <GroupEditor group={groupEditor==='new'?undefined:groupEditor} bots={list.available} zh={isZh} onClose={()=>setGroupEditor(null)} onSaved={id=>{
        setGroupEditor(null);directory.chats.refresh();if(id)selectGroup(id);else setGroupId(null);
      }}/>}
      {opened && !pageOverride && !group && !visibleUtility && !split ? (
        <BotProfileDrawer
          sidebarWidth={sidebarHidden ? 0 : list.width}
          key={opened.workspaceId}
          workspaceId={opened.workspaceId}
          profile={opened.profile}
          activeRuntimeBinding={opened.activeRuntimeBinding}
          replayEntrance={replayDrawerEntrance}
          botBusNames={botNames}
          botBusReveal={busTimelineReveal}
          onBotBusRevealed={() => setBusTimelineReveal(0)}
          modelControls={modelControls}
          capabilities={capabilities}
          memory={currentDrawerMemory}
          inspect={inspect}
          replyThreadCount={replyThreadCount}
          onRestoreInspect={setInspect}
          onReplyDetailsTarget={setReplyDetailsTarget}
          onReplyThreadTarget={setReplyThreadTarget}
          onOpenTask={(sessionId) => openTaskView(opened.workspaceId, sessionId)}
          onCloseInspect={closeInspect}
          triggerRef={drawerTriggerRef}
          i18n={i18n}
          isZh={isZh}
          onMemory={next => { if (next.open) { revealPrimary?.(); setInspect(null); } else if (inspect) actions?.close(); setDrawerMemory(next); }}
          onProfile={list.updateProfile}
          onOpenAutomations={() => openDirectory('routines')}
          onOpenRules={onOpenRules}
          onOpenSettings={onOpenSettings}
          onOpenCapabilities={onOpenCapabilities}
          onDeleted={handleBotDeleted}
        />
      ) : null}
      {attention ? <AttentionSheet workspaceId={attention.workspaceId} i18n={i18n}
        onClose={() => setAttention(null)} onOpenPlan={openTaskView} onCiteToBot={handleCiteWorkspaceToBot} onChanged={() => { void list.reload(); }}
        onLocate={item => {
          if (item.messageId) {
            openBotView(item.workspaceId);
            setAttentionFocus({ workspaceId: item.workspaceId, messageId: item.messageId,
              requestId: --attentionRequestRef.current, notificationRequestId: notificationFocus?.requestId ?? null,
              viewIdentity: item.workspaceId === opened?.workspaceId ? switchKey : undefined });
          } else if (item.sessionId) {
            setAttentionFocus(null);
            openTaskView(item.workspaceId, item.sessionId);
          } else {
            openBotView(item.workspaceId);
          }
        }} /> : null}
      {usageModalOpen && <UsageQuotaModal i18n={i18n} isZh={isZh} trigger={usageButton} providers={usageProviders}
        onClose={() => setUsageModalOpen(false)} onAlertChange={setUsageAlert} onOpenUsageSettings={onOpenUsageSettings} />}
      <NewBotSheet
        open={list.sheetOpen}
        busy={list.creating}
        name={name}
        errorCode={errorCode}
        i18n={i18n}
        onName={(value) => {
          setName(value);
          if (errorCode === 'INVALID_NAME') setErrorCode('');
        }}
        onBind={() => {
          setErrorCode('');
          void list.createBind().then((result) => {
            if (!result.ok && result.code !== 'CANCELLED' && result.code !== 'BUSY') setErrorCode(result.code || 'FAILED');
          });
        }}
        onCreate={() => {
          const checked = validateManagedBotName(name);
          if (!checked.ok) {
            setErrorCode(checked.code);
            return;
          }
          setErrorCode('');
          void list.createManaged(checked.name).then((result) => {
            if (!result.ok && result.code !== 'CANCELLED' && result.code !== 'BUSY') setErrorCode(result.code || 'FAILED');
            else if (result.ok) setName('');
          });
        }}
        onClose={() => {
          if (list.creating) return;
          list.setSheetOpen(false);
          setErrorCode('');
        }}
      />
    </div>
    </TaskCancellationProvider></BotAccessPolicyScope></BotSwitchScope.Provider></OpenVault.Provider></BotChannelProvider>
  );
}
