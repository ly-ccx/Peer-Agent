import { ResourceFeedbackProvider } from './feedback/ResourceFeedbackContext';
import { useResourceWindowReturn } from './useResourceWindowReturn';
import { isImeKey } from '../chat/state/compositionGuard';
import { interactionLayers } from '../app/components/interactionLayers';
import { createContext, useCallback, useContext, useEffect, useLayoutEffect, useRef, useState, type CSSProperties, type ReactNode } from 'react';
import type { BotDocumentReference, EvidenceDelivery, ResourceEditDraftInfo } from '@peer-agent/protocol';
import { normalizeDeliveryBinding } from './deliveryBindingState';
import { clientApi } from '../clientApi';
import { PeerIcon } from '../ui/icons';
import { MAIN_MIN_WIDTH, WORKBENCH_MIN_WIDTH, useWorkbench } from './WorkbenchContext';
import { WorkbenchPanel } from '../app/components/deferredPanels';
import { addBrowserTab, createBrowserTabSession } from './browserSessionState';
import { resourceLayoutBounds, resourceWebUrl } from './resourceWorkspaceState';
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
import { motionDurationMs } from '../app/state/visualMotion';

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

export function useBotResourceOwner(
  workspaceId: string | null,
  onOwner: (owner: BotResourceOwner | null) => void,
  conversationHint?: string,
) {
  useLayoutEffect(() => {
    onOwner(workspaceId ? { workspaceId, conversationId: null, path: null } : null);
  }, [workspaceId, onOwner, conversationHint]);
  useEffect(() => {
    if (!workspaceId) return undefined;
    let disposed = false;
    const refresh = () => {
      void clientApi.projectAgentGet({ workspaceId }).then(result => {
        if (disposed || !result.ok) return;
        const conversationId = result.profile?.agentConversationId ?? result.item?.profile.agentConversationId;
        if (!conversationId || !result.path) return;
        onOwner({ workspaceId, conversationId, path: result.path });
      }).catch(() => {});
    };
    refresh();
    const offChanged = clientApi.onProjectAgentChanged?.(event => {
      if (event.workspaceIds?.includes(workspaceId)) refresh();
    });
    return () => {
      disposed = true;
      offChanged?.();
    };
  }, [workspaceId, onOwner, conversationHint]);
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
  useLayoutEffect(() => { setOpen(false); }, [owner?.workspaceId, owner?.conversationId, setOpen]);
  useLayoutEffect(() => {
    const element = layoutElement;
    if (!element) return;
    const measure = () => {
      if (!element.isConnected || element.clientWidth <= 0) return;
      const columnElement = element.querySelector('.bot-column');
      // Both display:none and the manual width transition must preserve the preferred width.
      const column = columnElement ? Number.parseFloat(getComputedStyle(columnElement).getPropertyValue('--peer-bot-list-width')) || 0 : 0;
      const chrome = getComputedStyle(element);
      const gap = Number.parseFloat(chrome.getPropertyValue('--bot-float-gap')) || 0;
      const collapsedInlineGap = Number.parseFloat(chrome.getPropertyValue('--resource-collapsed-inline-gap')) || 0;
      const next = { ...resourceLayoutBounds(element.clientWidth, column, gap, MAIN_MIN_WIDTH + profileWidth, WORKBENCH_MIN_WIDTH, collapsedInlineGap), viewport: element.clientWidth };
      if (next.navigationCollapsed && element.dataset.resourceOpen === 'true' && columnElement?.contains(document.activeElement)) {
        focusAfterIntent.current = true; setFocusRequest(value => value + 1); setFocusArea('primary');
      }
      setBounds(current => current && Object.keys(next).every(key => current[key as keyof typeof next] === next[key as keyof typeof next]) ? current : next);
    };
    measure();
    const observer = typeof ResizeObserver !== 'undefined' ? new ResizeObserver(measure) : null;
    observer?.observe(element);
    const column = element.querySelector('.bot-column'); if (column) observer?.observe(column);
    window.addEventListener('resize', measure);
    return () => { observer?.disconnect(); window.removeEventListener('resize', measure); };
  }, [layoutElement, active, ready, workbench.open, profileWidth]);
  useLayoutEffect(() => {
    if (!focusAfterIntent.current) return;
    focusAfterIntent.current = false;
    const previous = returnFocus.current;
    // A task action can already have focused its exact message or Composer in
    // a child layout effect. That explicit destination outranks close fallback.
    if (!workbench.open && root.current?.querySelector('.bot-resource-primary')?.contains(document.activeElement)
      && !document.activeElement?.closest('[inert],[hidden],[aria-hidden="true"]')) return;
    if (!workbench.open && previous?.isConnected && root.current?.querySelector('.bot-resource-primary')?.contains(previous)
      && !previous.closest('[inert],[hidden],[aria-hidden="true"]') && previous.getClientRects().length) {
      previous.focus({ preventScroll: true });
      if (document.activeElement === previous) return;
    }
    const target = focusArea === 'resource'
      ? root.current?.querySelector<HTMLElement>('.resource-workspace-header [aria-selected="true"], .resource-detail-heading > span')
        ?? root.current?.querySelector<HTMLElement>('.resource-workspace button')
      : root.current?.querySelector<HTMLElement>('.bot-main textarea, .bot-main button');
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
  const adapter: ResourceWorkspaceAdapter = {
    ...details, ...conversations, ...interactive,
    owner, ready, reserveProfileWidth, revealPrimary, documentPreviewAccess, open: ready && active && workbench.open,
    navigationCollapsed: ready && active && workbench.open && navigationCollapsed,
    searchIntent: search?.owner === owner?.conversationId ? search : null,
    locate: (query, candidates = []) => {
      if (!ready || !owner?.conversationId || !query.trim()) return;
      setSearch(previous => ({ owner: owner.conversationId!, query: query.slice(0, 256), candidates: candidates.slice(0, 256), id: (previous?.id ?? 0) + 1 }));
      workbench.setActiveTab('launcher'); reveal();
    },
    launch,
    close: () => {
      if (!workbench.open) return;
      const element = pane.current, frame = root.current;
      if (motionAllowed && ready && active && element && frame && owner?.conversationId) {
        const rect = element.getBoundingClientRect(), panel = element.querySelector('.resource-workspace')?.getBoundingClientRect();
        if (rect.width > 0 && panel) {
          const full = compact || workbench.maximized;
          setExitLayout({ owner: owner.conversationId, width: rect.width, panelWidth: panel.width,
            top: rect.top - frame.getBoundingClientRect().top, height: rect.height,
            padding: Number.parseFloat(getComputedStyle(element).paddingInlineEnd) || 0,
            full, navigationCollapsed, duration: motionDurationMs(getComputedStyle(element).getPropertyValue(full ? '--za-motion-fast' : '--za-motion-medium')) });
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
  };
  useResourceWindowReturn({ owner, ready, active, workbench, reveal, openDirectory: adapter.openReference, interactive });
  useEffect(() => {
    if (!ready || !active || !workbench.open) return;
    const onEscape = (event: KeyboardEvent) => {
      if (event.key !== 'Escape' || isImeKey(event) || event.defaultPrevented || interactionLayers.topInteractive()) return;
      if (!(event.target instanceof Node) || !pane.current?.contains(event.target)) return;
      event.preventDefault(); adapter.close();
    };
    // Bubble after controls/menus have had the first chance to consume Escape.
    window.addEventListener('keydown', onEscape);
    return () => window.removeEventListener('keydown', onEscape);
  }, [ready, active, workbench.open, adapter.close]);
  return <ResourceFeedbackProvider recipient={ready && owner?.conversationId ? { workspaceId: owner.workspaceId, conversationId: owner.conversationId } : null}><Context.Provider value={adapter}>
    <div ref={bindLayout} className="bot-resource-layout" onFocusCapture={event => {
      // React portals bubble through their source tree. Determine the visible
      // reading area from the physical DOM, including embedded Bot details.
      if (pane.current?.contains(event.target)) setFocusArea('resource');
      else if (event.currentTarget.querySelector('.bot-resource-primary')?.contains(event.target)) setFocusArea('primary');
    }} data-resource-active={active} data-resource-open={ready && active && workbench.open}
      style={{ '--resource-primary-min': `${bounds?.primaryMin ?? MAIN_MIN_WIDTH}px` } as CSSProperties}
      data-resource-measured-width={bounds?.viewport}
      data-resource-compact={compact} data-resource-focus={focusArea}
      data-resource-navigation-collapsed={ready && active && (workbench.open && navigationCollapsed || closing && !exitLayout?.full && exitLayout?.navigationCollapsed)}
      data-resource-full={ready && active && workbench.open && (compact || workbench.maximized)}
      data-resource-maximized={ready && active && workbench.open && workbench.maximized}>
      {ready && active && workbench.open && (compact || workbench.maximized) ? <div className="resource-navigation-bar">
        <button className="resource-switcher ui-button" type="button" onClick={() => {
          focusAfterIntent.current = true; setFocusRequest(value => value + 1);
          if (!compact) { workbench.setMaximized(false); setFocusArea('primary'); }
          else setFocusArea(current => current === 'primary' ? 'resource' : 'primary');
        }}>{compact && focusArea === 'primary' ? (isZh ? '返回资源' : 'Return to resource') : (isZh ? '返回对话' : 'Return to conversation')}</button>
      </div> : null}
      <div className="bot-resource-primary">{children}</div>
      <div ref={pane} className={`bot-resource-pane${closing ? exitLayout?.full ? ' motion-exit-slide-inline' : ' motion-exit-collapse-inline' : ''}`}
        data-resource-exiting={closing} data-resource-exit-full={closing && exitLayout?.full === true}
        style={closing && exitLayout ? { '--motion-collapse-inline-from': `${exitLayout.width}px`, '--motion-collapse-inline-padding': `${exitLayout.padding}px`,
          '--resource-retained-width': `${exitLayout.panelWidth}px`, ...(exitLayout.full ? { top: exitLayout.top, height: exitLayout.height, width: exitLayout.width } : {}) } as CSSProperties : undefined}
        onAnimationEnd={presence.onAnimationEnd} inert={closing} aria-hidden={closing || undefined}
        >
      <WorkbenchPanel isZh={isZh} workspacePath={owner?.path ?? null} resourceMode
        resourceVisible={ready && active} resourceExiting={closing} resourceWidthLimit={bounds?.sideMax} botWorkspaceId={owner?.workspaceId} />
      </div>
    </div>
  </Context.Provider></ResourceFeedbackProvider>;
}

export function BotResourceButton({ isZh }: { readonly isZh: boolean }) {
  const workspace = useResourceWorkspace();
  return <button type="button" className="bot-profile is-icon" disabled={!workspace?.ready} onClick={() => workspace?.open && !workspace.detailActive ? workspace.close() : workspace?.launch()}
    aria-label={isZh ? '工作区' : 'Workspace'} aria-expanded={!!workspace?.open && !workspace.detailActive}
    title={!workspace?.ready ? (isZh ? '正在确认机器人会话与来源' : 'Resolving the Bot conversation and source') : workspace.open ? (isZh ? '收起工作区' : 'Collapse workspace') : (isZh ? '打开工作区' : 'Open workspace')}>
    <PeerIcon name="panelRight" size={16} />
  </button>;
}
