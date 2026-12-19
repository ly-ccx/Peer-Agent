import { ResourceFeedbackProvider } from './feedback/ResourceFeedbackContext';
import { useResourceWindowReturn } from './useResourceWindowReturn';
import { isImeKey } from '../chat/state/compositionGuard';
import { interactionLayers } from '../app/components/interactionLayers';
import { createContext, useCallback, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type CSSProperties, type ReactNode } from 'react';
import type { BotDocumentReference, EvidenceDelivery, ResourceEditDraftInfo } from '@peer-agent/protocol';
import { normalizeDeliveryBinding } from './deliveryBindingState';
import { PeerIcon } from '../ui/icons';
import { MAIN_MIN_WIDTH, WORKBENCH_MIN_WIDTH, useWorkbench } from './WorkbenchContext';
import { WorkbenchPanel } from '../app/components/deferredPanels';
import { addBrowserTab, createBrowserTabSession } from './browserSessionState';
import { resourceLayoutBounds, resourceWebUrl } from './resourceWorkspaceState';
import { restoreResourceWorkspaceFocus } from './resourceWorkspaceFocus';
import { documentReferenceLocation } from '../chat/components/markdown/documentReference';
import { createDocumentTabSession, openDocumentTab, normalizeDocumentComparison, type DocumentComparison } from './documentSessionState';
import './resource-workspace.css';
import { useDocumentPreviewAccess } from './useDocumentPreviewAccess';
import { useResourceDetails } from './useResourceDetails';
import type { ResourceDetailRef } from './resourceDetailState';
import { useResourceConversations } from './useResourceConversations';
import { useInteractiveResources } from './interactive/useInteractiveResources';
import { useMotionAllowed } from '../app/hooks/useMotionAllowed';
import { useMotionPresence } from '../app/hooks/useMotionPresence';

export interface BotResourceOwner {
  readonly workspaceId: string;
  readonly conversationId: string | null;
  readonly path: string | null;
}
interface ResourceWorkspaceAdapter extends ReturnType<typeof useResourceDetails>, ReturnType<typeof useResourceConversations>, ReturnType<typeof useInteractiveResources> {
  readonly owner: BotResourceOwner | null;
  readonly ready: boolean;
  readonly open: boolean;
  readonly navigationCollapsed: boolean;
  readonly reserveProfileWidth: (width: number) => void;
  readonly revealPrimary: () => void;
  readonly searchIntent: { readonly query: string; readonly candidates: readonly string[]; readonly id: number } | null;
  readonly locate: (query: string, candidates?: readonly string[]) => void;
  readonly openReference: (reference: BotDocumentReference, options?: { literalPath?: boolean; fromDetail?: ResourceDetailRef; fileClick?: { messageId?: string } }) => void;
  readonly documentPreviewAccess: ReturnType<typeof useDocumentPreviewAccess>;
  readonly openDraft: (draft: Pick<ResourceEditDraftInfo, 'id' | 'target'>) => void;
  readonly openDelivery: (delivery: EvidenceDelivery, options?: { fromDetail?: ResourceDetailRef; explicit?: boolean }) => void;
  readonly openComparison: (reference: BotDocumentReference, comparison: DocumentComparison) => void;
  readonly openUrl: (url: string, fromDetail?: ResourceDetailRef) => void;
  readonly launch: () => void;
  readonly close: () => void;
}
const Context = createContext<ResourceWorkspaceAdapter | null>(null);
export const useResourceWorkspace = () => useContext(Context);

type DetailActions = Pick<ReturnType<typeof useResourceDetails>, 'bindDetailTarget' | 'clearDetail' | 'showDetails' | 'updateDetailTitle' | 'bindResourceReturn' | 'back'>;
type ConversationActions = Pick<ReturnType<typeof useResourceConversations>, 'openConversation' | 'activateConversation' | 'closeConversation'>;
type InteractiveActions = Pick<ReturnType<typeof useInteractiveResources>, 'openInteractive' | 'activateInteractive' | 'closeInteractive' | 'rememberInteractive' | 'rememberInteractiveTitle' | 'useSavedLayout'>;

/** Calls stay referentially stable for the layout lifetime. Implementations read the latest closures. */
export interface ResourceWorkspaceActions extends DetailActions, ConversationActions, InteractiveActions {
  readonly reserveProfileWidth: (width: number) => void;
  readonly revealPrimary: () => void;
  readonly locate: (query: string, candidates?: readonly string[]) => void;
  readonly launch: () => void;
  readonly close: () => void;
  readonly openReference: ResourceWorkspaceAdapter['openReference'];
  readonly openDraft: ResourceWorkspaceAdapter['openDraft'];
  readonly openDelivery: ResourceWorkspaceAdapter['openDelivery'];
  readonly openComparison: ResourceWorkspaceAdapter['openComparison'];
  readonly openUrl: ResourceWorkspaceAdapter['openUrl'];
}

const ACTION_KEYS = [
  'reserveProfileWidth', 'revealPrimary', 'locate', 'launch', 'close',
  'openReference', 'openDraft', 'openDelivery', 'openComparison', 'openUrl',
  'bindDetailTarget', 'clearDetail', 'showDetails', 'updateDetailTitle', 'bindResourceReturn', 'back',
  'openConversation', 'activateConversation', 'closeConversation',
  'openInteractive', 'activateInteractive', 'closeInteractive', 'rememberInteractive', 'rememberInteractiveTitle', 'useSavedLayout',
] as const satisfies readonly (keyof ResourceWorkspaceActions)[];

const ActionsContext = createContext<ResourceWorkspaceActions | null>(null);
export const useResourceWorkspaceActions = () => useContext(ActionsContext);

export interface ResourceWorkspaceButtonState {
  readonly ready: boolean;
  readonly open: boolean;
  readonly detailActive: boolean;
}
export interface ResourceWorkspaceOwnerSlice {
  readonly workspaceId: string;
  readonly conversationId: string | null;
  readonly path: string | null;
  readonly ready: boolean;
}
interface WorkspaceFlags {
  readonly ready: boolean;
  readonly open: boolean;
  readonly detailActive: boolean;
  readonly navigationCollapsed: boolean;
  readonly detailsVisible: boolean;
  readonly hasPreviewAccess: boolean;
  readonly owner: ResourceWorkspaceOwnerSlice | null;
  readonly button: ResourceWorkspaceButtonState;
}
interface FlagStore {
  readonly get: () => WorkspaceFlags;
  readonly subscribe: (listener: () => void) => () => void;
}
const EMPTY_BUTTON: ResourceWorkspaceButtonState = { ready: false, open: false, detailActive: false };
const EMPTY_FLAGS: WorkspaceFlags = {
  ready: false, open: false, detailActive: false, navigationCollapsed: false, detailsVisible: false, hasPreviewAccess: false,
  owner: null, button: EMPTY_BUTTON,
};
const FlagStoreContext = createContext<FlagStore | null>(null);

function sealFlags(previous: WorkspaceFlags | null, draft: Omit<WorkspaceFlags, 'button'>): WorkspaceFlags {
  const sameOwner = previous?.owner === draft.owner || !!previous?.owner && !!draft.owner
    && previous.owner.workspaceId === draft.owner.workspaceId
    && previous.owner.conversationId === draft.owner.conversationId
    && previous.owner.path === draft.owner.path
    && previous.owner.ready === draft.owner.ready;
  const owner = sameOwner ? previous?.owner ?? null : draft.owner;
  const sameButton = !!previous && previous.ready === draft.ready && previous.open === draft.open && previous.detailActive === draft.detailActive;
  const button = sameButton && previous ? previous.button : { ready: draft.ready, open: draft.open, detailActive: draft.detailActive };
  if (previous && previous.button === button && previous.owner === owner
    && previous.navigationCollapsed === draft.navigationCollapsed && previous.detailsVisible === draft.detailsVisible
    && previous.hasPreviewAccess === draft.hasPreviewAccess && previous.ready === draft.ready
    && previous.open === draft.open && previous.detailActive === draft.detailActive) return previous;
  return { ...draft, owner, button };
}

function useFlagSlice<T>(select: (flags: WorkspaceFlags) => T, fallback: T): T {
  const store = useContext(FlagStoreContext);
  const selectRef = useRef(select);
  selectRef.current = select;
  const cached = useRef(fallback);
  const subscribe = useCallback((listener: () => void) => store ? store.subscribe(listener) : () => {}, [store]);
  const get = useCallback(() => {
    const next = store ? selectRef.current(store.get()) : fallback;
    if (Object.is(cached.current, next)) return cached.current;
    cached.current = next;
    return next;
  }, [store, fallback]);
  return useSyncExternalStore(subscribe, get, get);
}

export function useResourceWorkspaceButtonState(): ResourceWorkspaceButtonState | null {
  const store = useContext(FlagStoreContext);
  const button = useFlagSlice(flags => flags.button, EMPTY_BUTTON);
  return store ? button : null;
}
export function useResourceNavigationCollapsed() {
  return useFlagSlice(flags => flags.navigationCollapsed, false);
}
/** `null` outside the layout. Inside, this stays false when the launcher opens without a detail. */
export function useResourceDetailsVisible(): boolean | null {
  const store = useContext(FlagStoreContext);
  const visible = useFlagSlice(flags => flags.detailsVisible, false);
  return store ? visible : null;
}
export function useResourceWorkspaceReady() {
  return useFlagSlice(flags => flags.ready, false);
}
export function useResourcePreviewAccess() {
  return useFlagSlice(flags => flags.hasPreviewAccess, false);
}
export function useResourceWorkspaceOwner(): ResourceWorkspaceOwnerSlice | null {
  return useFlagSlice<ResourceWorkspaceOwnerSlice | null>(flags => flags.owner, null);
}

function createStableActions(ref: { readonly current: ResourceWorkspaceActions }): ResourceWorkspaceActions {
  const stable = {} as ResourceWorkspaceActions;
  for (const key of ACTION_KEYS) {
    (stable as unknown as Record<string, (...args: never[]) => unknown>)[key] = (...args: never[]) =>
      (ref.current[key] as (...args: never[]) => unknown)(...args);
  }
  return stable;
}

function retainList<T extends readonly unknown[]>(previous: T | undefined, next: T): T {
  if (previous && previous.length === next.length && next.every((item, index) => Object.is(item, previous[index]))) return previous;
  return next;
}

function sameAdapter(previous: ResourceWorkspaceAdapter, next: ResourceWorkspaceAdapter) {
  const keys = Object.keys(next) as (keyof ResourceWorkspaceAdapter)[];
  return keys.length === Object.keys(previous).length && keys.every(key => Object.is(previous[key], next[key]));
}

/** Subscribes to open without rendering the conversation shell. */
export function ResourceWorkspaceOpenMirror({ openRef, onOpen }: {
  readonly openRef: { current: boolean };
  readonly onOpen: () => void;
}) {
  const open = useFlagSlice(flags => flags.open, false);
  const onOpenRef = useRef(onOpen);
  onOpenRef.current = onOpen;
  openRef.current = open;
  useEffect(() => { if (open) onOpenRef.current(); }, [open]);
  return null;
}

export function useBotResourceOwner(
  workspaceId: string | null,
  onOwner: (owner: BotResourceOwner | null) => void,
  conversationId?: string,
  path?: string,
) {
  const last = useRef<{ consumer: typeof onOwner; owner: BotResourceOwner | null } | null>(null);
  const publish = useCallback((id: string | null, conversation?: string, workspacePath?: string) => {
    const owner = id ? { workspaceId: id, conversationId: workspacePath ? conversation ?? null : null, path: workspacePath ?? null } : null;
    const previous = last.current?.owner;
    if (last.current?.consumer === onOwner && previous?.workspaceId === owner?.workspaceId
      && previous?.conversationId === owner?.conversationId && previous?.path === owner?.path) return;
    last.current = { consumer: onOwner, owner };
    onOwner(owner);
  }, [onOwner]);
  useLayoutEffect(() => { publish(workspaceId, conversationId, path); }, [workspaceId, conversationId, path, publish]);
  return publish;
}

export function BotResourceLayout({ owner, active, isZh, children }: {
  readonly owner: BotResourceOwner | null; readonly active: boolean; readonly isZh: boolean; readonly children: ReactNode;
}) {
  const workbench = useWorkbench();
  const documentPreviewAccess = useDocumentPreviewAccess(owner?.conversationId);
  const root = useRef<HTMLDivElement>(null);
  const pane = useRef<HTMLDivElement>(null);
  const motionAllowed = useMotionAllowed();
  const [exitLayout, setExitLayout] = useState<{
    owner: string; width: number; panelWidth: number; top: number; height: number;
    padding: number; full: boolean; navigationCollapsed: boolean; duration: number;
  } | null>(null);
  const presence = useMotionPresence({ onExitComplete: () => setExitLayout(null), exitDurationMs: exitLayout?.duration });
  const [layoutElement, setLayoutElement] = useState<HTMLDivElement | null>(null);
  const bindLayout = useCallback((element: HTMLDivElement | null) => {
    root.current = element;
    setLayoutElement(element);
  }, []);
  const focusAfterIntent = useRef(false);
  const [focusRequest, setFocusRequest] = useState(0);
  const returnFocus = useRef<HTMLElement | null>(null);
  const restoreReplyId = useRef<string | null>(null);
  const restoreReplyThread = useRef(false);
  const [bounds, setBounds] = useState<(ReturnType<typeof resourceLayoutBounds> & { viewport: number }) | null>(null);
  // No measurement is not evidence that the user's window is narrow.
  const compact = bounds?.compact ?? false;
  const navigationCollapsed = bounds?.navigationCollapsed ?? false;
  const [focusArea, setFocusArea] = useState<'primary' | 'resource'>('primary');
  const { setMaximized } = workbench;
  const revealPrimary = useCallback(() => {
    setMaximized(false);
    setFocusArea('primary');
  }, [setMaximized]);
  const [profileWidth, reserveProfileWidth] = useState(0);
  const [search, setSearch] = useState<{ owner: string; query: string; candidates: readonly string[]; id: number } | null>(null);
  const ready = !!owner?.path && !!owner.conversationId && owner.conversationId === workbench.conversationId;
  const closing = presence.exiting && !!exitLayout && exitLayout.owner === owner?.conversationId && ready && active && !workbench.open;
  useLayoutEffect(() => {
    if (exitLayout && (workbench.open || exitLayout.owner !== owner?.conversationId || !ready || !active)) {
      presence.cancelExit(); setExitLayout(null);
    }
  }, [exitLayout, workbench.open, owner?.conversationId, ready, active, presence.cancelExit]);
  const { setOpen } = workbench;
  // A regular Bot switch restores metadata, not an open settings/resource surface.
  useLayoutEffect(() => {
    if (workbench.open) setOpen(false);
  }, [owner?.workspaceId, owner?.conversationId, setOpen]);
  const layoutMetrics = useRef<{ viewport: number; column: number; gap: number; collapsedInlineGap: number } | null>(null);
  const browserPane = workbench.activeTab === 'browser';
  const browserPaneRef = useRef(browserPane);
  const profileWidthRef = useRef(profileWidth);
  browserPaneRef.current = browserPane;
  profileWidthRef.current = profileWidth;
  const publishBounds = useCallback((metrics: NonNullable<typeof layoutMetrics.current>) => {
    const resourceMin = browserPaneRef.current ? 340 : WORKBENCH_MIN_WIDTH;
    const next = { ...resourceLayoutBounds(metrics.viewport, metrics.column, metrics.gap, MAIN_MIN_WIDTH + profileWidthRef.current, resourceMin, metrics.collapsedInlineGap), viewport: metrics.viewport };
    setBounds(current => current && Object.keys(next).every(key => current[key as keyof typeof next] === next[key as keyof typeof next]) ? current : next);
  }, []);
  // Size observation stays mounted. Opening the pane must not disconnect it or flush layout.
  useLayoutEffect(() => {
    const element = layoutElement;
    if (!element) return;
    const measure = () => {
      if (!element.isConnected || element.clientWidth <= 0) return;
      const columnElement = element.querySelector('.bot-column');
      // Both display:none and a later manual width write must preserve the preferred width.
      const column = columnElement ? Number.parseFloat(getComputedStyle(columnElement).getPropertyValue('--peer-bot-list-width')) || 0 : 0;
      const chrome = getComputedStyle(element);
      const gap = Number.parseFloat(chrome.getPropertyValue('--bot-float-gap')) || 0;
      const collapsedInlineGap = Number.parseFloat(chrome.getPropertyValue('--resource-collapsed-inline-gap')) || 0;
      const metrics = { viewport: element.clientWidth, column, gap, collapsedInlineGap };
      layoutMetrics.current = metrics;
      publishBounds(metrics);
    };
    measure();
    const observer = typeof ResizeObserver !== 'undefined' ? new ResizeObserver(measure) : null;
    observer?.observe(element);
    const column = element.querySelector('.bot-column'); if (column) observer?.observe(column);
    window.addEventListener('resize', measure);
    return () => { observer?.disconnect(); window.removeEventListener('resize', measure); };
  }, [layoutElement, publishBounds]);
  useLayoutEffect(() => {
    const metrics = layoutMetrics.current;
    if (metrics) publishBounds(metrics);
  }, [browserPane, profileWidth, publishBounds]);
  useLayoutEffect(() => {
    if (!workbench.open || !bounds?.navigationCollapsed || !layoutElement) return;
    const columnElement = layoutElement.querySelector('.bot-column');
    if (!columnElement?.contains(document.activeElement)) return;
    focusAfterIntent.current = true; setFocusRequest(value => value + 1); setFocusArea('primary');
  }, [workbench.open, bounds?.navigationCollapsed, layoutElement]);
  useLayoutEffect(() => {
    if (!focusAfterIntent.current) return;
    focusAfterIntent.current = false;
    if (!workbench.open) {
      const primary = root.current?.querySelector<HTMLElement>('.bot-resource-primary');
      if (primary) restoreResourceWorkspaceFocus(primary, returnFocus.current, restoreReplyId.current, restoreReplyThread.current);
      restoreReplyId.current = null;
      restoreReplyThread.current = false;
      return;
    }
    const target = focusArea === 'resource'
      ? root.current?.querySelector<HTMLElement>('.resource-workspace-header [aria-selected="true"], .resource-detail-heading > span')
        ?? root.current?.querySelector<HTMLElement>('.resource-workspace button')
      : root.current?.querySelector<HTMLElement>('.bot-collapsed-chrome-bar button, .bot-main textarea, .bot-main button');
    target?.focus({ preventScroll: true });
  }, [focusRequest, focusArea, workbench.open, compact]);
  const reveal = () => {
    presence.cancelExit(); setExitLayout(null);
    if (document.activeElement instanceof HTMLElement && root.current?.querySelector('.bot-resource-primary')?.contains(document.activeElement)) returnFocus.current = document.activeElement;
    if (!workbench.open) workbench.setMaximized(false);
    focusAfterIntent.current = true; setFocusRequest(value => value + 1); setFocusArea('resource'); workbench.setOpen(true);
  };
  const details = useResourceDetails({
    workspaceId: owner?.workspaceId ?? null, conversationId: owner?.conversationId ?? null, ready, visible: active && workbench.open,
    sessions: { documents: workbench.documentSession, directories: workbench.directoryTabs, browser: workbench.browserSession },
    activeTab: workbench.activeTab, setTab: workbench.setActiveTab, reveal });
  const conversations = useResourceConversations({ workspaceId: owner?.workspaceId ?? null, ready, setTab: workbench.setActiveTab, reveal });
  const interactive = useInteractiveResources({ owner, ready, setTab: workbench.setActiveTab, reveal });
  const launch = () => { if (ready) { workbench.setActiveTab('launcher'); reveal(); } };
  const actionsRef = useRef<ResourceWorkspaceActions>(null!);
  const stableActions = useMemo(() => createStableActions(actionsRef), []);
  const interactiveTabsRef = useRef<typeof interactive.interactiveTabs | undefined>(undefined);
  const interactiveTabs = retainList(interactiveTabsRef.current, interactive.interactiveTabs);
  interactiveTabsRef.current = interactiveTabs;
  const open = ready && active && workbench.open;
  const navigationHidden = ready && active && (workbench.open && navigationCollapsed || closing && !exitLayout?.full && exitLayout?.navigationCollapsed);
  const searchIntent = search?.owner === owner?.conversationId ? search : null;
  actionsRef.current = {
    reserveProfileWidth, revealPrimary,
    locate: (query, candidates = []) => {
      if (!ready || !owner?.conversationId || !query.trim()) return;
      setSearch(previous => ({ owner: owner.conversationId!, query: query.slice(0, 256), candidates: candidates.slice(0, 256), id: (previous?.id ?? 0) + 1 }));
      workbench.setActiveTab('launcher'); reveal();
    },
    launch,
    close: () => {
      if (!workbench.open) return;
      const replyThreadTarget = root.current?.querySelector('.bot-reply-thread-drawer')?.getAttribute('data-reply-thread-target') ?? null;
      restoreReplyThread.current = Boolean(replyThreadTarget);
      restoreReplyId.current = replyThreadTarget
        ?? root.current?.querySelector('.bot-reply-details')?.getAttribute('data-reply-id')
        ?? null;
      const element = pane.current, frame = root.current;
      if (motionAllowed && ready && active && element && frame && owner?.conversationId) {
        const rect = element.getBoundingClientRect(), panel = element.querySelector('.resource-workspace')?.getBoundingClientRect();
        const frameRect = frame.getBoundingClientRect();
        if (rect.width > 0 && panel) {
          const full = compact || workbench.maximized;
          // Overlay the measured pane. Its width is fixed for the exit, so the conversation column reflows once.
          setExitLayout({ owner: owner.conversationId, width: rect.width, panelWidth: panel.width,
            top: rect.top - frameRect.top, height: rect.height, padding: 0,
            full, navigationCollapsed, duration: 120 });
          presence.startExit();
        }
      }
      focusAfterIntent.current = true; setFocusRequest(value => value + 1); setFocusArea('primary'); workbench.setOpen(false);
    },
    openReference: (reference, options) => {
      if (ready && reference.workspaceId === owner?.workspaceId) {
        if (reference.kind === 'directory') {
          // ADR 125：聊天目录引用打开目录标签，不再顶替辅助导航面板。
          const tab = workbench.openDirectoryTab({ kind: 'directory', workspaceId: reference.workspaceId, path: reference.path,
            ...(reference.task ? { task: reference.task } : {}), ...(reference.relativeTo ? { relativeTo: reference.relativeTo } : {}) });
          details.bindResourceReturn({ mode: 'directories', tab }, options?.fromDetail);
        } else {
          const location = options?.literalPath ? null : documentReferenceLocation(reference.path);
          const target = { ...reference, path: location?.path ?? reference.path };
          if (options?.fileClick) documentPreviewAccess.request(target, options.fileClick);
          const tab = workbench.openDocumentReference(target, location?.line);
          details.bindResourceReturn({ mode: 'documents', tab }, options?.fromDetail);
        }
        reveal();
      }
    },
    openDraft: draft => {
      if (!ready || draft.target.recipient.workspaceId !== owner?.workspaceId || draft.target.recipient.conversationId !== owner.conversationId) return;
      const reference = draft.target.reference;
      workbench.setDocumentSession(current => openDocumentTab(current, createDocumentTabSession(reference.path, { reference, draftId: draft.id, mode: 'source' })));
      workbench.setActiveTab('documents'); reveal();
    },
    openDelivery: (delivery, options) => {
      if (delivery.kind === 'interactive') {
        if (ready) interactive.openInteractive(delivery.interactiveReference, delivery.label);
        return;
      }
      const binding = normalizeDeliveryBinding(delivery), reference = delivery.reference;
      if (!ready || !binding || !reference || reference.workspaceId !== owner?.workspaceId || reference.revision || reference.kind === 'directory') return;
      if (options?.explicit) documentPreviewAccess.request(reference, { evidenceRef: binding.evidenceRef });
      const tab = workbench.openFile(reference.path, undefined, undefined, { reference, delivery: binding, preferredMode: 'preview' });
      details.bindResourceReturn({ mode: 'documents', tab }, options?.fromDetail);
      reveal();
    },
    openComparison: (reference, comparison) => {
      const value = normalizeDocumentComparison(comparison);
      if (!ready || reference.workspaceId !== owner?.workspaceId || !value) return;
      workbench.openFile(reference.path, undefined, undefined, { reference: { ...reference, kind: 'directory' }, comparison: value, preferredMode: 'diff' });
      reveal();
    },
    openUrl: (input, fromDetail) => {
      const url = resourceWebUrl(input);
      if (!ready || !url) return;
      const tab = createBrowserTabSession(undefined, url);
      workbench.setBrowserSession(current => addBrowserTab(current, tab));
      details.bindResourceReturn({ mode: 'browser', id: tab.id }, fromDetail);
      workbench.setActiveTab('browser'); reveal();
    },
    bindDetailTarget: details.bindDetailTarget, clearDetail: details.clearDetail, showDetails: details.showDetails,
    updateDetailTitle: details.updateDetailTitle, bindResourceReturn: details.bindResourceReturn, back: details.back,
    openConversation: conversations.openConversation, activateConversation: conversations.activateConversation, closeConversation: conversations.closeConversation,
    openInteractive: interactive.openInteractive, activateInteractive: interactive.activateInteractive, closeInteractive: interactive.closeInteractive,
    rememberInteractive: interactive.rememberInteractive, rememberInteractiveTitle: interactive.rememberInteractiveTitle, useSavedLayout: interactive.useSavedLayout,
  };
  const adapterRef = useRef<ResourceWorkspaceAdapter | null>(null);
  const candidate: ResourceWorkspaceAdapter = {
    ...details, ...conversations, ...interactive, interactiveTabs,
    owner, ready, documentPreviewAccess, open, navigationCollapsed: navigationHidden, searchIntent,
    ...stableActions,
  };
  if (!adapterRef.current || !sameAdapter(adapterRef.current, candidate)) adapterRef.current = candidate;
  const adapter = adapterRef.current;
  const ownerSlice = owner ? { workspaceId: owner.workspaceId, conversationId: owner.conversationId, path: owner.path, ready } : null;
  const flagsRef = useRef<WorkspaceFlags | null>(null);
  const flagListeners = useRef(new Set<() => void>());
  const flagStore = useMemo<FlagStore>(() => ({
    get: () => flagsRef.current ?? EMPTY_FLAGS,
    subscribe: listener => { flagListeners.current.add(listener); return () => { flagListeners.current.delete(listener); }; },
  }), []);
  const nextFlags = sealFlags(flagsRef.current, {
    ready, open, detailActive: details.detailActive, navigationCollapsed: navigationHidden,
    detailsVisible: details.detailsVisible, hasPreviewAccess: true, owner: ownerSlice,
  });
  if (nextFlags !== flagsRef.current) flagsRef.current = nextFlags;
  useLayoutEffect(() => { flagListeners.current.forEach(listener => listener()); }, [nextFlags]);
  useResourceWindowReturn({ owner, ready, active, workbench, reveal, openDirectory: stableActions.openReference, interactive });
  useEffect(() => {
    if (!ready || !active || !workbench.open) return;
    const onEscape = (event: KeyboardEvent) => {
      if (event.key !== 'Escape' || isImeKey(event) || event.defaultPrevented || interactionLayers.topInteractive()) return;
      if (!(event.target instanceof Node) || !pane.current?.contains(event.target)) return;
      event.preventDefault(); stableActions.close();
    };
    // Bubble after controls/menus have had the first chance to consume Escape.
    window.addEventListener('keydown', onEscape);
    return () => window.removeEventListener('keydown', onEscape);
  }, [ready, active, workbench.open, stableActions]);
  const feedbackRecipient = useMemo(
    () => (ready && owner?.workspaceId && owner?.conversationId ? { workspaceId: owner.workspaceId, conversationId: owner.conversationId } : null),
    [ready, owner?.workspaceId, owner?.conversationId],
  );
  return <ResourceFeedbackProvider recipient={feedbackRecipient}><FlagStoreContext.Provider value={flagStore}><ActionsContext.Provider value={stableActions}><Context.Provider value={adapter}>
    <div ref={bindLayout} className="bot-resource-layout" data-resource-motion={motionAllowed ? 'true' : 'false'} onFocusCapture={event => {
      // React portals bubble through their source tree. Determine the visible
      // reading area from the physical DOM, including embedded Bot details.
      if (pane.current?.contains(event.target)) setFocusArea('resource');
      else if (event.currentTarget.querySelector('.bot-resource-primary')?.contains(event.target)) setFocusArea('primary');
    }} data-resource-active={active} data-resource-open={ready && active && workbench.open}
      style={{ '--resource-primary-min': `${bounds?.primaryMin ?? MAIN_MIN_WIDTH}px` } as CSSProperties}
      data-resource-measured-width={bounds?.viewport}
      data-resource-compact={compact} data-resource-focus={focusArea}
      data-resource-navigation-collapsed={adapter.navigationCollapsed}
      data-resource-full={ready && active && workbench.open && (compact || workbench.maximized)}
      data-resource-maximized={ready && active && workbench.open && workbench.maximized}>
      {ready && active && workbench.open && (compact || workbench.maximized) ? <div className="resource-navigation-bar">
        <button className="resource-switcher ui-button" type="button" onClick={() => {
          focusAfterIntent.current = true; setFocusRequest(value => value + 1);
          if (!compact) { workbench.setMaximized(false); setFocusArea('primary'); }
          else setFocusArea(current => current === 'primary' ? 'resource' : 'primary');
        }}>
          <PeerIcon name="chevronLeft" size={14} />
          <span>{compact && focusArea === 'primary' ? (isZh ? '返回资源' : 'Return to resource') : (isZh ? '返回对话' : 'Return to conversation')}</span>
        </button>
      </div> : null}
      <div className="bot-resource-primary">{children}</div>
      <div ref={pane} className={`bot-resource-pane${closing ? ' resource-pane-exit' : ''}`}
        data-resource-exiting={closing} data-resource-exit-full={closing && exitLayout?.full === true}
        style={closing && exitLayout ? { top: exitLayout.top, height: exitLayout.height, width: exitLayout.width,
          '--resource-retained-width': `${exitLayout.panelWidth}px` } as CSSProperties : undefined}
        onAnimationEnd={presence.onAnimationEnd} inert={closing} aria-hidden={closing || undefined}
        >
      <WorkbenchPanel isZh={isZh} workspacePath={owner?.path ?? null} resourceMode
        resourceVisible={ready && active} resourceExiting={closing} resourceWidthLimit={bounds?.sideMax} botWorkspaceId={owner?.workspaceId} />
      </div>
    </div>
  </Context.Provider></ActionsContext.Provider></FlagStoreContext.Provider></ResourceFeedbackProvider>;
}

export function BotResourceButton({ isZh }: { readonly isZh: boolean }) {
  const button = useResourceWorkspaceButtonState();
  const actions = useResourceWorkspaceActions();
  const ready = !!button?.ready;
  const open = !!button?.open;
  const detailActive = !!button?.detailActive;
  return <button type="button" className="bot-profile is-icon" disabled={!ready} onClick={() => open && !detailActive ? actions?.close() : actions?.launch()}
    aria-label={isZh ? '工作区' : 'Workspace'} aria-expanded={open && !detailActive}
    title={!ready ? (isZh ? '正在确认机器人会话与来源' : 'Resolving the Bot conversation and source') : open ? (isZh ? '收起工作区' : 'Collapse workspace') : (isZh ? '打开工作区' : 'Open workspace')}>
    <PeerIcon name="panelRight" size={16} />
  </button>;
}
