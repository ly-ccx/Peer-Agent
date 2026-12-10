import { useMotionAllowed } from '../app/hooks/useMotionAllowed';
import { ComparisonNavigationProvider, ComparisonNavigator } from './ComparisonNavigation';
import { useResourceNavigation } from './useResourceNavigation';
import { PeerIcon } from '../ui/icons';
import { usePointerResize } from '../app/hooks/usePointerResize';
import { isImeKey } from '../chat/state/compositionGuard';
import { selectionNavigation } from '../app/components/selectionNavigation';
import { memo, useEffect, useId, useRef, useState, type ReactElement, type ReactNode } from 'react';
import { useWorkbench, type WorkbenchTabId } from './WorkbenchContext';
import { BrowserView } from './views/BrowserView';
import { FilesView } from './views/FilesView';
import { DocumentView } from './views/DocumentView';
import { useResourceWorkspace } from './ResourceWorkspaceContext';
import { ResourceWorkspaceHeader } from './ResourceWorkspaceHeader';
import { ResourceLauncher } from './ResourceLauncher';
import { ResourceConversationViews } from './ResourceConversationViews';
import { ResourceInteractiveViews } from './interactive/ResourceInteractiveViews';
import { ResourceLayoutNotice } from './interactive/ResourceLayoutNotice';
import { ScopedResourceNavigator } from './ScopedResourceNavigator';
import { useResourcePresentation } from './useResourcePresentation';
import { resourceTabIds } from './ResourceTabStrip';
import {
  WORKBENCH_MIN_WIDTH,
  WORKBENCH_DEFAULT_WIDTH,
} from './WorkbenchContext';
import { mountedBrowserConversations, stabilizeMountedBrowserOrder } from './browserPanelReveal';
import {
  clampWorkbenchWidth,
  resolveWorkbenchResizeStage,
} from './workbenchResizeStages';

interface TabDef {
  readonly id: WorkbenchTabId;
  readonly labelZh: string;
  readonly labelEn: string;
  readonly icon: ReactElement;
}

/** Preserves mounted view DOM/state while skipping React reconciliation when hidden or closed. */
const FreezeWhenHidden = memo(
  function FreezeWhenHidden({ children }: { readonly active: boolean; readonly children: ReactNode }) {
    return <>{children}</>;
  },
  (prev, next) => !prev.active && !next.active,
);

function MaximizeIcon() {
  return (
    <PeerIcon name="maximize" size={16} />
  );
}

function RestoreIcon() {
  return (
    <PeerIcon name="restore" size={16} />
  );
}

const TABS: readonly TabDef[] = [
  {
    id: 'plan',
    labelZh: '计划',
    labelEn: 'Plan',
    icon: (
      <PeerIcon name="target" size={15} />
    ),
  },
  {
    id: 'browser',
    labelZh: '浏览器',
    labelEn: 'Browser',
    icon: (
      <PeerIcon name="globe" size={15} />
    ),
  },
  {
    id: 'files',
    labelZh: '文件',
    labelEn: 'Files',
    icon: (
      <PeerIcon name="folder" size={15} />
    ),
  },
  {
    id: 'documents',
    labelZh: '文档',
    labelEn: 'Documents',
    icon: (
      <PeerIcon name="fileText" size={15} />
    ),
  },
];

interface WorkbenchPanelProps {
  readonly resourceMode?: boolean;
  readonly resourceVisible?: boolean;
  readonly resourceWidthLimit?: number;
  readonly resourceExiting?: boolean;
  readonly botWorkspaceId?: string;
  readonly isZh: boolean;
  readonly workspacePath: string | null;
}

export function WorkbenchPanel({ isZh, workspacePath, resourceMode = false, resourceVisible = true, resourceWidthLimit, resourceExiting = false, botWorkspaceId }: WorkbenchPanelProps) {
  const {
    open: requestedOpen,
    width,
    maximized,
    activeTab: selectedTab,
    setActiveTab,
    setWidth,
    setMaximized,
    hasGoalPlan,
    registerGoalSlot,
    sidebarAutoCollapsed,
    setSidebarAutoCollapsed,
    sidebarOpen,
    conversationId,
    browserSession,
    setBrowserSession,
    setBrowserSessionFor,
    resolveBrowserSession,
    documentSession,
    setDocumentSession,
    layoutHost,
    preparedBrowserConversations,
    requestedBrowserConversations,
  } = useWorkbench();
  const workspace = useResourceWorkspace();
  const activeTab = resourceMode ? workspace?.effectiveTab ?? (selectedTab === 'details' ? 'launcher' : selectedTab) : selectedTab;
  const auxiliaryMotion = useMotionAllowed();
  const navigation = useResourceNavigation(resourceMode ? botWorkspaceId : undefined, activeTab, setActiveTab);
  const filesVisible = activeTab === 'files' || navigation.mode === 'files';
  const showingDetails = resourceMode && !!workspace?.detailActive && !!workspace.detail;
  const interactiveOpen = requestedOpen && resourceVisible;
  const open = (requestedOpen || resourceExiting) && resourceVisible;
  const presentation = useResourcePresentation(resourceMode, isZh, resourceMode ? workspace : null);
  useEffect(() => {
    if (!resourceMode && (activeTab === 'launcher' || activeTab === 'changes' || activeTab === 'details' || activeTab === 'conversations' || activeTab === 'interactive' || activeTab === 'directories')) setActiveTab('documents');
    if (resourceMode && activeTab === 'conversations' && !workspace?.conversations.length) setActiveTab('launcher');
    if (resourceMode && activeTab === 'interactive' && !workspace?.interactiveTabs.length && workspace?.interactiveLayoutState.phase !== 'loading') setActiveTab('launcher');
  }, [resourceMode, activeTab, setActiveTab, workspace?.conversations.length, workspace?.interactiveTabs.length, workspace?.interactiveLayoutState.phase]);

  const goalSlotRef = useRef<HTMLDivElement | null>(null);
  const panelRef = useRef<HTMLElement | null>(null);
  useEffect(() => {
    registerGoalSlot(goalSlotRef.current);
    return () => registerGoalSlot(null);
  }, [registerGoalSlot]);

  // Electron <webview> 在宿主节点被 React 重排（insertBefore）时会销毁 guest。
  // 活页集合用 LRU，渲染顺序必须「只追加 / 只删除」，切回同一会话才能复用 WebContents。
  // 顺序只存在 ref 里：当帧就能算出稳定名单，不必 setState 再渲一次。
  const rawMountedBrowserIds = mountedBrowserConversations(
    conversationId,
    preparedBrowserConversations,
  );
  const browserMountOrderRef = useRef<string[]>([]);
  const mountedBrowserIds = stabilizeMountedBrowserOrder(
    browserMountOrderRef.current,
    rawMountedBrowserIds.filter(id => !resourceMode || browserMountOrderRef.current.includes(id)
      || requestedBrowserConversations.includes(id) || (id === conversationId && interactiveOpen && activeTab === 'browser')),
  );
  browserMountOrderRef.current = mountedBrowserIds;

  const resize = usePointerResize();
  const [browserWidth, setBrowserWidth] = useState(400);
  const browserPanel = activeTab === 'browser';
  const minWidth = browserPanel ? 340 : WORKBENCH_MIN_WIDTH;
  const layoutLimit = resourceMode ? resourceWidthLimit ?? minWidth : window.innerWidth;
  const resizeLimit = browserPanel ? Math.min(560, layoutLimit) : layoutLimit;
  const preferredWidth = browserPanel ? browserWidth : width;
  const saveWidth = browserPanel ? setBrowserWidth : setWidth;
  const displayedWidth = resourceMode || browserPanel ? Math.min(preferredWidth, resizeLimit) : width;
  const tabsId = useId();
  const [focusedTab, setFocusedTab] = useState<WorkbenchTabId | null>(null);
  const onPointerDown = (event: React.PointerEvent<HTMLDivElement>) => {
    if (event.button !== 0 || event.isPrimary === false) return;
    const resizer = event.currentTarget, panel = panelRef.current;
    const startX = event.clientX, startWidth = maximized ? window.innerWidth : displayedWidth;
    const previousRootWidth = document.documentElement.style.getPropertyValue('--za-workbench-width');
    let nextWidth = startWidth, autoCollapsed = sidebarAutoCollapsed, liveMaximized = maximized;
    const started = resize.start(event, {
      onMove: clientX => {
        nextWidth = clampWorkbenchWidth(startWidth + startX - clientX, resizeLimit, minWidth);
        if (layoutHost === 'root') document.documentElement.style.setProperty('--za-workbench-width', `${nextWidth}px`);
        if (panel) panel.style.width = `${nextWidth}px`;
        if (resourceMode) return; // Resource expansion belongs to the explicit header button.
        const stage = resolveWorkbenchResizeStage({ viewportWidth: window.innerWidth, workbenchWidth: nextWidth,
          sidebarOpen, sidebarAutoCollapsed: autoCollapsed, maximized: liveMaximized });
        if (sidebarOpen && stage.sidebarAutoCollapsed !== autoCollapsed) {
          autoCollapsed = stage.sidebarAutoCollapsed; saveWidth(nextWidth); setSidebarAutoCollapsed(autoCollapsed);
        }
        if (stage.maximized !== liveMaximized) { liveMaximized = stage.maximized; saveWidth(nextWidth); setMaximized(liveMaximized); }
      },
      onEnd: committed => {
        delete resizer.dataset.active;
        if (layoutHost === 'root') delete document.documentElement.dataset.workbenchResizing;
        if (committed) saveWidth(nextWidth);
        else {
          if (panel) panel.style.width = maximized ? '100%' : `${displayedWidth}px`;
          if (layoutHost === 'root') document.documentElement.style.setProperty('--za-workbench-width', previousRootWidth || `${width}px`);
          saveWidth(preferredWidth); setMaximized(maximized); setSidebarAutoCollapsed(sidebarAutoCollapsed);
        }
      },
    });
    if (started) { resizer.dataset.active = 'true'; if (layoutHost === 'root') document.documentElement.dataset.workbenchResizing = 'true'; }
  };

  const onDoubleClick = () => {
    resize.cancel(); setWidth(WORKBENCH_DEFAULT_WIDTH); setMaximized(false);
    if (!resourceMode) setSidebarAutoCollapsed(false);
  };

  const onKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    if (isImeKey(e.nativeEvent)) return;
    const STEP = 16, current = maximized ? window.innerWidth : displayedWidth;
    const next = e.key === 'ArrowLeft' ? current + STEP : e.key === 'ArrowRight' ? current - STEP
      : e.key === 'Home' ? minWidth : e.key === 'End' ? Math.max(minWidth, resizeLimit) : null;
    if (next === null) return;
    e.preventDefault(); resize.cancel(); setMaximized(false); saveWidth(clampWorkbenchWidth(next, resizeLimit, minWidth));
  };

  const resizer = open ? (
    <div
      className={`workbench-resizer${resourceMode ? ' resource-workspace-resizer' : ''}`}
      role="separator"
      aria-orientation="vertical"
      aria-valuemin={minWidth} aria-valuemax={Math.max(minWidth, resizeLimit)} aria-valuenow={maximized ? window.innerWidth : displayedWidth}
      aria-label={isZh ? '拖拽调整工作台宽度' : 'Resize workbench'}
      aria-hidden={!interactiveOpen}
      inert={!interactiveOpen}
      tabIndex={0}
      onPointerDown={onPointerDown}
      onDoubleClick={onDoubleClick}
      onKeyDown={onKeyDown}
    />
  ) : null;

  // Resource handles live beside the clipped paper; classic workbenches retain their host.
  // 收起态：组件保持挂载用于 Goal portal target，整体不可见。
  return (
    <ComparisonNavigationProvider workspaceId={botWorkspaceId ?? ''}>
    {resourceMode ? resizer : null}
    <aside
      ref={node => { panelRef.current = node; navigation.ref.current = node; }}
      className={`workbench-panel${resourceMode ? ' resource-workspace' : ''}${open ? ' workbench-panel--open' : ''}${maximized ? ' workbench-panel--maximized' : ''}`}
      aria-hidden={!interactiveOpen}
      inert={!interactiveOpen}
      data-resource-aux-motion={auxiliaryMotion}
      data-resource-exiting={resourceExiting}
      style={{ width: open ? (maximized ? '100%' : `${displayedWidth}px`) : 0 }}
    >
      {!resourceMode ? resizer : null}

      {resourceMode ? <ResourceWorkspaceHeader isZh={isZh} presentation={presentation} idPrefix={tabsId} /> : <div className="workbench-tab-rail" role="tablist" aria-orientation="horizontal" aria-label={isZh ? '工作台视图' : 'Workbench views'}
        onBlur={event => { if (!event.currentTarget.contains(event.relatedTarget as Node | null)) setFocusedTab(null); }}>
        {TABS.map((tab) => {
          const disabled = tab.id === 'plan' && !hasGoalPlan;
          const selected = activeTab === tab.id;
          const label = disabled
            ? isZh ? '暂无计划' : 'No active plan'
            : isZh ? tab.labelZh : tab.labelEn;
          return (
            <button
              key={tab.id}
              type="button"
              role="tab"
              id={`${tabsId}-tab-${tab.id}`} aria-controls={`${tabsId}-panel-${tab.id}`}
              onFocus={() => setFocusedTab(tab.id)}
              onKeyDown={event => {
                if (isImeKey(event.nativeEvent)) return;
                const next = selectionNavigation(TABS.map(item => ({ disabled: item.id === 'plan' && !hasGoalPlan })), TABS.findIndex(item => item.id === tab.id), event.key, 'horizontal', getComputedStyle(event.currentTarget).direction === 'rtl');
                if (next === null) return; event.preventDefault();
                document.getElementById(`${tabsId}-tab-${TABS[next]!.id}`)?.focus({ preventScroll: true });
              }}
              className={`workbench-tab${selected ? ' workbench-tab--active' : ''}${
                disabled ? ' workbench-tab--disabled' : ''
              }`}
              aria-label={label}
              aria-selected={selected}
              aria-disabled={disabled}
              tabIndex={!disabled && (focusedTab ?? (activeTab === 'plan' && !hasGoalPlan ? 'browser' : activeTab)) === tab.id ? 0 : -1}
              title={label}
              onClick={() => {
                if (disabled) return;
                setActiveTab(tab.id);
              }}
            >
              <span className="workbench-tab-icon" aria-hidden="true">{tab.icon}</span>
            </button>
          );
        })}
        <button
          type="button"
          className="workbench-maximize-button"
          aria-label={maximized ? (isZh ? '恢复 Workbench' : 'Restore Workbench') : (isZh ? '放大 Workbench' : 'Maximize Workbench')}
          aria-pressed={maximized}
          title={maximized ? (isZh ? '恢复' : 'Restore') : (isZh ? '放大' : 'Maximize')}
          onClick={() => setMaximized(!maximized)}
        >
          <span aria-hidden="true">{maximized ? <RestoreIcon /> : <MaximizeIcon />}</span>
        </button>
      </div>}

      {resourceMode ? <ResourceLayoutNotice isZh={isZh} /> : null}
      <div className="workbench-view-slot" data-resource-auxiliary={resourceMode ? navigation.mode ?? undefined : undefined} id={resourceMode ? `${tabsId}-content` : undefined}
        role={resourceMode ? (!showingDetails && presentation.active ? 'tabpanel' : 'region') : undefined}
        aria-labelledby={resourceMode && !showingDetails && presentation.active ? resourceTabIds(tabsId, presentation.active).tab : undefined}>
        {resourceMode && workspace?.detail ? <div ref={workspace.bindDetailTarget} className="workbench-view resource-details-slot"
          data-active={showingDetails} inert={!showingDetails} aria-hidden={!showingDetails}
          role="region" aria-label={workspace.detail.title} /> : null}
        {resourceMode ? <FreezeWhenHidden active={interactiveOpen && activeTab === 'conversations'}><ResourceConversationViews isZh={isZh} visible={activeTab === 'conversations'} active={interactiveOpen} /></FreezeWhenHidden> : null}
        {resourceMode ? <FreezeWhenHidden active={interactiveOpen && activeTab === 'interactive'}><ResourceInteractiveViews isZh={isZh} visible={activeTab === 'interactive'} active={interactiveOpen} /></FreezeWhenHidden> : null}
        {resourceMode ? <div className="workbench-view" data-active={activeTab === 'launcher'} inert={activeTab !== 'launcher'} aria-hidden={activeTab !== 'launcher'}>
          <FreezeWhenHidden active={interactiveOpen && activeTab === 'launcher'}>
          <ResourceLauncher key={botWorkspaceId} isZh={isZh} active={interactiveOpen && activeTab === 'launcher'} recent={presentation.recent}
            onChanges={() => setActiveTab('changes')}
            onBrowseFiles={() => {
              if (botWorkspaceId && workspace) workspace.openReference({ kind: 'directory', workspaceId: botWorkspaceId, path: '.' });
              else navigation.toggle('files');
            }} />
          </FreezeWhenHidden>
        </div> : null}
        <div
          className="workbench-view workbench-view--goal"
          data-active={activeTab === 'plan'}
          role="tabpanel" id={`${tabsId}-panel-plan`} aria-labelledby={`${tabsId}-tab-plan`} tabIndex={0} inert={activeTab !== 'plan'} aria-hidden={activeTab !== 'plan'}
          ref={goalSlotRef}
        />
        {mountedBrowserIds.map((id) => (
          <div
            key={`mounted-browser-${id}`}
            className={`workbench-view workbench-view--browser${id === conversationId ? '' : ' workbench-view--prepared-browser'}`}
            data-active={id === conversationId ? activeTab === 'browser' : false}
            role={id === conversationId ? 'tabpanel' : undefined} id={id === conversationId ? `${tabsId}-panel-browser` : undefined}
            aria-labelledby={id === conversationId ? `${tabsId}-tab-browser` : undefined}
            tabIndex={0} inert={id !== conversationId || activeTab !== 'browser'}
            aria-hidden={id !== conversationId || activeTab !== 'browser'}
          >
            <BrowserView
              isZh={isZh}
              conversationId={id}
              session={id === conversationId ? browserSession : resolveBrowserSession(id)}
              onSessionChange={id === conversationId
                ? setBrowserSession
                : (next) => setBrowserSessionFor(id, next)}
              claimForeground={id === conversationId && (!resourceMode || interactiveOpen && activeTab === 'browser')}
              hideTabStrip={resourceMode} lazyTabs={resourceMode} suspendBlank={resourceMode && activeTab !== 'browser'}
            />
          </div>
        ))}
        <div
          className={`workbench-view workbench-view--files${navigation.mode === 'files' ? ' resource-aux-pane' : ''}`}
          data-active={filesVisible}
          role={resourceMode ? 'region' : 'tabpanel'} aria-label={resourceMode ? (isZh ? '文件导航' : 'File navigation') : undefined} id={`${tabsId}-panel-files`} aria-labelledby={resourceMode ? undefined : `${tabsId}-tab-files`} tabIndex={0} inert={!filesVisible} aria-hidden={!filesVisible}
        >
          <FreezeWhenHidden active={!resourceMode || (interactiveOpen && filesVisible)}>
          {navigation.mode === 'files' ? <AuxiliaryHeading isZh={isZh} onClose={navigation.close} /> : null}
          {resourceMode ? <ScopedResourceNavigator key={botWorkspaceId} isZh={isZh} active={interactiveOpen && filesVisible} />
            : <FilesView isZh={isZh} workspacePath={workspacePath} />}
          </FreezeWhenHidden>
        </div>
        <div
          className="workbench-view workbench-view--documents"
          data-active={activeTab === 'documents'}
          role="tabpanel" id={`${tabsId}-panel-documents`} aria-labelledby={`${tabsId}-tab-documents`} tabIndex={0} inert={activeTab !== 'documents'} aria-hidden={activeTab !== 'documents'}
        >
          <FreezeWhenHidden active={!resourceMode || (interactiveOpen && activeTab === 'documents')}>
          {(!resourceMode || !!botWorkspaceId && !!conversationId) ? <DocumentView
            isZh={isZh}
            session={documentSession}
            onSessionChange={setDocumentSession}
            onBrowseFiles={() => {
              if (resourceMode && botWorkspaceId && workspace) workspace.openReference({ kind: 'directory', workspaceId: botWorkspaceId, path: '.' });
              else setActiveTab('files');
            }}
            hideTabStrip={resourceMode} botWorkspaceId={resourceMode ? botWorkspaceId : undefined}
            visible={!resourceMode || interactiveOpen && activeTab === 'documents'}
          /> : null}
          </FreezeWhenHidden>
        </div>
        {resourceMode ? <div className="workbench-view" data-active={activeTab === 'changes'} inert={activeTab !== 'changes'} aria-hidden={activeTab !== 'changes'}>
          <FreezeWhenHidden active={interactiveOpen && activeTab === 'changes'}>
          <ScopedResourceNavigator key={botWorkspaceId} isZh={isZh} changes active={interactiveOpen && activeTab === 'changes'} />
          </FreezeWhenHidden>
        </div> : null}
        {resourceMode ? <div className="workbench-view" data-active={activeTab === 'directories'} inert={activeTab !== 'directories'} aria-hidden={activeTab !== 'directories'}>
          <FreezeWhenHidden active={interactiveOpen && activeTab === 'directories'}>
          <ScopedResourceNavigator key={botWorkspaceId} isZh={isZh} tabbed active={interactiveOpen && activeTab === 'directories'} />
          </FreezeWhenHidden>
        </div> : null}

        {resourceMode ? <aside className="resource-aux-pane resource-comparison-sidebar" data-active={navigation.mode === 'changes'}
          hidden={navigation.mode !== 'changes'} inert={navigation.mode !== 'changes'} aria-label={isZh ? '变更导航' : 'Changes navigation'}>
          <FreezeWhenHidden active={interactiveOpen && navigation.mode === 'changes'}>
          <AuxiliaryHeading isZh={isZh} onClose={navigation.close} /><ComparisonNavigator isZh={isZh} />
          </FreezeWhenHidden>
        </aside> : null}
      </div>
    </aside></ComparisonNavigationProvider>
  );
}

function AuxiliaryHeading({ isZh, onClose }: { readonly isZh: boolean; readonly onClose: () => void }) {
  return <div className="resource-aux-heading"><span>{isZh ? '导航' : 'Navigation'}</span><button type="button" className="ui-button"
    onClick={onClose} aria-label={isZh ? '收起辅助导航' : 'Collapse auxiliary navigation'}><PeerIcon name="close" size={14} /></button></div>;
}
