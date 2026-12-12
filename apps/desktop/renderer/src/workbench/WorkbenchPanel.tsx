import { useMotionAllowed } from '../app/hooks/useMotionAllowed';
import { ComparisonNavigationProvider, ComparisonNavigator } from './ComparisonNavigation';
import { useResourceNavigation } from './useResourceNavigation';
import { PeerIcon } from '../ui/icons';
import { usePointerResize } from '../app/hooks/usePointerResize';
import { isImeKey } from '../chat/state/compositionGuard';
import { memo, useEffect, useId, useRef, useState, type ReactNode } from 'react';
import {
  useWorkbench,
  WORKBENCH_MIN_WIDTH,
  WORKBENCH_DEFAULT_WIDTH,
} from './WorkbenchContext';
import { BrowserView } from './views/BrowserView';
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
import { mountedBrowserConversations, stabilizeMountedBrowserOrder } from './browserPanelReveal';
import { clampWorkbenchWidth } from './workbenchResizeStages';

/** Preserves mounted view DOM/state while skipping React reconciliation when hidden or closed. */
const FreezeWhenHidden = memo(
  function FreezeWhenHidden({ children }: { readonly active: boolean; readonly children: ReactNode }) {
    return <>{children}</>;
  },
  (prev, next) => !prev.active && !next.active,
);

interface WorkbenchPanelProps {
  readonly resourceMode?: boolean;
  readonly resourceVisible?: boolean;
  readonly resourceWidthLimit?: number;
  readonly resourceExiting?: boolean;
  readonly botWorkspaceId?: string;
  readonly isZh: boolean;
  readonly workspacePath: string | null;
}

export function WorkbenchPanel({
  isZh,
  resourceVisible = true,
  resourceWidthLimit,
  resourceExiting = false,
  botWorkspaceId,
}: WorkbenchPanelProps) {
  const {
    open: requestedOpen,
    width,
    maximized,
    activeTab: selectedTab,
    setActiveTab,
    setWidth,
    setMaximized,
    conversationId,
    browserSession,
    setBrowserSession,
    setBrowserSessionFor,
    resolveBrowserSession,
    documentSession,
    setDocumentSession,
    preparedBrowserConversations,
    requestedBrowserConversations,
  } = useWorkbench();
  const workspace = useResourceWorkspace();
  const activeTab = workspace?.effectiveTab ?? (selectedTab === 'details' ? 'launcher' : selectedTab);
  const auxiliaryMotion = useMotionAllowed();
  const navigation = useResourceNavigation(botWorkspaceId, activeTab, setActiveTab);
  const filesVisible = activeTab === 'files' || navigation.mode === 'files';
  const showingDetails = !!workspace?.detailActive && !!workspace.detail;
  const interactiveOpen = requestedOpen && resourceVisible;
  const open = (requestedOpen || resourceExiting) && resourceVisible;
  const presentation = useResourcePresentation(true, isZh, workspace);

  useEffect(() => {
    if (activeTab === 'conversations' && !workspace?.conversations.length) setActiveTab('launcher');
    if (activeTab === 'interactive' && !workspace?.interactiveTabs.length && workspace?.interactiveLayoutState.phase !== 'loading') setActiveTab('launcher');
  }, [activeTab, setActiveTab, workspace?.conversations.length, workspace?.interactiveTabs.length, workspace?.interactiveLayoutState.phase]);

  const panelRef = useRef<HTMLElement | null>(null);

  // Electron <webview> 在宿主节点被 React 重排（insertBefore）时会销毁 guest。
  // 活页集合用 LRU，渲染顺序必须「只追加 / 只删除」，切回同一会话才能复用 WebContents。
  const rawMountedBrowserIds = mountedBrowserConversations(
    conversationId,
    preparedBrowserConversations,
  );
  const browserMountOrderRef = useRef<string[]>([]);
  const mountedBrowserIds = stabilizeMountedBrowserOrder(
    browserMountOrderRef.current,
    rawMountedBrowserIds.filter(id => browserMountOrderRef.current.includes(id)
      || requestedBrowserConversations.includes(id)
      || (id === conversationId && interactiveOpen && activeTab === 'browser')),
  );
  browserMountOrderRef.current = mountedBrowserIds;

  const resize = usePointerResize();
  const [browserWidth, setBrowserWidth] = useState(400);
  const browserPanel = activeTab === 'browser';
  const minWidth = browserPanel ? 340 : WORKBENCH_MIN_WIDTH;
  const layoutLimit = resourceWidthLimit ?? minWidth;
  const resizeLimit = browserPanel ? Math.min(560, layoutLimit) : layoutLimit;
  const preferredWidth = browserPanel ? browserWidth : width;
  const saveWidth = browserPanel ? setBrowserWidth : setWidth;
  const displayedWidth = Math.min(preferredWidth, resizeLimit);
  const tabsId = useId();

  const onPointerDown = (event: React.PointerEvent<HTMLDivElement>) => {
    if (event.button !== 0 || event.isPrimary === false) return;
    const resizer = event.currentTarget, panel = panelRef.current;
    const startX = event.clientX, startWidth = maximized ? window.innerWidth : displayedWidth;
    let nextWidth = startWidth;
    const started = resize.start(event, {
      onMove: clientX => {
        nextWidth = clampWorkbenchWidth(startWidth + startX - clientX, resizeLimit, minWidth);
        if (panel) panel.style.width = `${nextWidth}px`;
      },
      onEnd: committed => {
        delete resizer.dataset.active;
        if (committed) saveWidth(nextWidth);
        else {
          if (panel) panel.style.width = maximized ? '100%' : `${displayedWidth}px`;
          saveWidth(preferredWidth);
          setMaximized(maximized);
        }
      },
    });
    if (started) resizer.dataset.active = 'true';
  };

  const onDoubleClick = () => {
    resize.cancel();
    setWidth(WORKBENCH_DEFAULT_WIDTH);
    setMaximized(false);
  };

  const onKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    if (isImeKey(e.nativeEvent)) return;
    const STEP = 16, current = maximized ? window.innerWidth : displayedWidth;
    const next = e.key === 'ArrowLeft' ? current + STEP : e.key === 'ArrowRight' ? current - STEP
      : e.key === 'Home' ? minWidth : e.key === 'End' ? Math.max(minWidth, resizeLimit) : null;
    if (next === null) return;
    e.preventDefault();
    resize.cancel();
    setMaximized(false);
    saveWidth(clampWorkbenchWidth(next, resizeLimit, minWidth));
  };

  const resizer = open ? (
    <div
      className="workbench-resizer resource-workspace-resizer"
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

  return (
    <ComparisonNavigationProvider workspaceId={botWorkspaceId ?? ''}>
      {resizer}
      <aside
        ref={node => { panelRef.current = node; navigation.ref.current = node; }}
        className={`workbench-panel resource-workspace${open ? ' workbench-panel--open' : ''}${maximized ? ' workbench-panel--maximized' : ''}`}
        aria-hidden={!interactiveOpen}
        inert={!interactiveOpen}
        data-resource-aux-motion={auxiliaryMotion}
        data-resource-exiting={resourceExiting}
        style={{ width: open ? (maximized ? '100%' : `${displayedWidth}px`) : 0 }}
      >
        <ResourceWorkspaceHeader isZh={isZh} presentation={presentation} idPrefix={tabsId} />
        <ResourceLayoutNotice isZh={isZh} />
        <div
          className="workbench-view-slot"
          data-resource-auxiliary={navigation.mode ?? undefined}
          id={`${tabsId}-content`}
          role={!showingDetails && presentation.active ? 'tabpanel' : 'region'}
          aria-labelledby={!showingDetails && presentation.active ? resourceTabIds(tabsId, presentation.active).tab : undefined}
        >
          {workspace?.detail ? (
            <div
              ref={workspace.bindDetailTarget}
              className="workbench-view resource-details-slot"
              data-active={showingDetails}
              inert={!showingDetails}
              aria-hidden={!showingDetails}
              role="region"
              aria-label={workspace.detail.title}
            />
          ) : null}
          <FreezeWhenHidden active={interactiveOpen && activeTab === 'conversations'}>
            <ResourceConversationViews isZh={isZh} visible={activeTab === 'conversations'} active={interactiveOpen} />
          </FreezeWhenHidden>
          <FreezeWhenHidden active={interactiveOpen && activeTab === 'interactive'}>
            <ResourceInteractiveViews isZh={isZh} visible={activeTab === 'interactive'} active={interactiveOpen} />
          </FreezeWhenHidden>
          <div className="workbench-view" data-active={activeTab === 'launcher'} inert={activeTab !== 'launcher'} aria-hidden={activeTab !== 'launcher'}>
            <FreezeWhenHidden active={interactiveOpen && activeTab === 'launcher'}>
              <ResourceLauncher
                key={botWorkspaceId}
                isZh={isZh}
                active={interactiveOpen && activeTab === 'launcher'}
                recent={presentation.recent}
                onChanges={() => setActiveTab('changes')}
                onBrowseFiles={() => {
                  if (botWorkspaceId && workspace) workspace.openReference({ kind: 'directory', workspaceId: botWorkspaceId, path: '.' });
                  else navigation.toggle('files');
                }}
              />
            </FreezeWhenHidden>
          </div>
          {mountedBrowserIds.map((id) => (
            <div
              key={`mounted-browser-${id}`}
              className={`workbench-view workbench-view--browser${id === conversationId ? '' : ' workbench-view--prepared-browser'}`}
              data-active={id === conversationId ? activeTab === 'browser' : false}
              role={id === conversationId ? 'tabpanel' : undefined}
              id={id === conversationId ? `${tabsId}-panel-browser` : undefined}
              aria-labelledby={id === conversationId ? `${tabsId}-tab-browser` : undefined}
              tabIndex={0}
              inert={id !== conversationId || activeTab !== 'browser'}
              aria-hidden={id !== conversationId || activeTab !== 'browser'}
            >
              <BrowserView
                isZh={isZh}
                conversationId={id}
                session={id === conversationId ? browserSession : resolveBrowserSession(id)}
                onSessionChange={id === conversationId
                  ? setBrowserSession
                  : (next) => setBrowserSessionFor(id, next)}
                claimForeground={id === conversationId && interactiveOpen && activeTab === 'browser'}
                hideTabStrip
                lazyTabs
                suspendBlank={activeTab !== 'browser'}
              />
            </div>
          ))}
          <div
            className={`workbench-view workbench-view--files${navigation.mode === 'files' ? ' resource-aux-pane' : ''}`}
            data-active={filesVisible}
            role="region"
            aria-label={isZh ? '文件导航' : 'File navigation'}
            id={`${tabsId}-panel-files`}
            tabIndex={0}
            inert={!filesVisible}
            aria-hidden={!filesVisible}
          >
            <FreezeWhenHidden active={interactiveOpen && filesVisible}>
              {navigation.mode === 'files' ? <AuxiliaryHeading isZh={isZh} onClose={navigation.close} /> : null}
              <ScopedResourceNavigator key={botWorkspaceId} isZh={isZh} active={interactiveOpen && filesVisible} />
            </FreezeWhenHidden>
          </div>
          <div
            className="workbench-view workbench-view--documents"
            data-active={activeTab === 'documents'}
            role="tabpanel"
            id={`${tabsId}-panel-documents`}
            aria-labelledby={`${tabsId}-tab-documents`}
            tabIndex={0}
            inert={activeTab !== 'documents'}
            aria-hidden={activeTab !== 'documents'}
          >
            <FreezeWhenHidden active={interactiveOpen && activeTab === 'documents'}>
              {!!botWorkspaceId && !!conversationId ? (
                <DocumentView
                  isZh={isZh}
                  session={documentSession}
                  onSessionChange={setDocumentSession}
                  onBrowseFiles={() => {
                    if (botWorkspaceId && workspace) workspace.openReference({ kind: 'directory', workspaceId: botWorkspaceId, path: '.' });
                    else setActiveTab('files');
                  }}
                  hideTabStrip
                  botWorkspaceId={botWorkspaceId}
                  visible={interactiveOpen && activeTab === 'documents'}
                />
              ) : null}
            </FreezeWhenHidden>
          </div>
          <div className="workbench-view" data-active={activeTab === 'changes'} inert={activeTab !== 'changes'} aria-hidden={activeTab !== 'changes'}>
            <FreezeWhenHidden active={interactiveOpen && activeTab === 'changes'}>
              <ScopedResourceNavigator key={botWorkspaceId} isZh={isZh} changes active={interactiveOpen && activeTab === 'changes'} />
            </FreezeWhenHidden>
          </div>
          <div className="workbench-view" data-active={activeTab === 'directories'} inert={activeTab !== 'directories'} aria-hidden={activeTab !== 'directories'}>
            <FreezeWhenHidden active={interactiveOpen && activeTab === 'directories'}>
              <ScopedResourceNavigator key={botWorkspaceId} isZh={isZh} tabbed active={interactiveOpen && activeTab === 'directories'} />
            </FreezeWhenHidden>
          </div>
          <aside
            className="resource-aux-pane resource-comparison-sidebar"
            data-active={navigation.mode === 'changes'}
            hidden={navigation.mode !== 'changes'}
            inert={navigation.mode !== 'changes'}
            aria-label={isZh ? '变更导航' : 'Changes navigation'}
          >
            <FreezeWhenHidden active={interactiveOpen && navigation.mode === 'changes'}>
              <AuxiliaryHeading isZh={isZh} onClose={navigation.close} />
              <ComparisonNavigator isZh={isZh} />
            </FreezeWhenHidden>
          </aside>
        </div>
      </aside>
    </ComparisonNavigationProvider>
  );
}

function AuxiliaryHeading({ isZh, onClose }: { readonly isZh: boolean; readonly onClose: () => void }) {
  return (
    <div className="resource-aux-heading">
      <span>{isZh ? '导航' : 'Navigation'}</span>
      <button type="button" className="ui-button" onClick={onClose} aria-label={isZh ? '收起辅助导航' : 'Collapse auxiliary navigation'}>
        <PeerIcon name="close" size={14} />
      </button>
    </div>
  );
}
