import { ResourceEditAppFrame } from './workbench/editing/ResourceEditContinuity';
import { useResourceFeedbackPreparations } from './workbench/feedback/useResourceFeedbackPreparations';
import { NativeBrowserWindow } from './workbench/NativeBrowserWindow';
import { NativeResourceWindow } from './workbench/NativeResourceWindow';
import { useSettingsAwarePage, requestSettingsNavigation } from './ui/forms/settingsNavigation';
import { interactionLayers } from './app/components/interactionLayers';
import { I18nContext } from './app/I18nContext';
import { createI18n } from '@peer-agent/i18n';
import { prefersReducedMotion, subscribeMotionEnvironment } from './app/state/motionEnvironment';
import type { LlmProviderConfigView } from '@peer-agent/protocol';
import type { SettingsSection } from './app/components/SettingsPage';
import { BrandStartupLoader } from './app/components/BrandStartupLoader';
import { FullDiskAccessStartupGate } from './app/components/FullDiskAccessStartupGate';
import { navigateToNotificationConversation } from './app/state/notificationConversationNavigation';
import { CONVERSATION_LIST_PAGE_SIZE, useDesktopBootstrap } from './app/state/useDesktopBootstrap';
import { ResourceFeedback } from './ui/resources/ResourceFeedback';
import { BackgroundRunsProvider } from './workbench/GlobalBackgroundTasksButton';
import { useConversationStreamRouter } from './chat/hooks/useConversationStreamRouter';
import { conversationStore } from './chat/state/conversationStore';
import { normalizeConversationListPage } from './chat/state/conversationListPagination';
import { clientApi } from './clientApi';
import { WorkbenchProvider } from './workbench/WorkbenchContext';
import { BotResourceLayout, type BotResourceOwner } from './workbench/ResourceWorkspaceContext';
import { BotListShell } from './project-agent/BotListShell';
import { Fragment, useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react';
import { SettingsPage } from './app/components/deferredPanels';
import { useDesktopShortcutHandler } from './app/state/desktopShortcuts';
import { ConversationSearchPalette, type ProjectSearchHit } from './chat/components/ConversationSearchPalette';
import { TrayPopoverApp } from './tray/TrayPopoverApp';

type AppPage = 'chat' | 'automations' | 'tools' | 'settings';

export function App() {
  const params = new URLSearchParams(window.location.search);
  if (params.get('surface') === 'tray-popover') return <TrayPopoverApp />;
  const windowView = params.get('window');
  if (windowView === 'browser-resource') return <NativeBrowserWindow />;
  if (windowView === 'resource') return <ResourceEditAppFrame><NativeResourceWindow /></ResourceEditAppFrame>;

  return <ResourceEditAppFrame><MainApp /></ResourceEditAppFrame>;
}

function MainApp() {
  useResourceFeedbackPreparations();
  const { availableLocales, initError, loading: bootstrapLoading, llmProviders: bootstrapProviders, refreshBootstrap, session } = useDesktopBootstrap();
  const [botResourceOwner, setBotResourceOwner] = useState<BotResourceOwner | null>(null);
  const showMainShell = Boolean(session);
  const reducedMotion = useSyncExternalStore(subscribeMotionEnvironment, prefersReducedMotion, () => false);
  const [startupRevealed, setStartupRevealed] = useState(() => prefersReducedMotion());
  const completeStartupReveal = useCallback(() => setStartupRevealed(true), []);
  const showStartupLoader = !initError && (!showMainShell || (!startupRevealed && !reducedMotion));
  const showStartupOverlay = !showMainShell || showStartupLoader;
  const i18n = useMemo(() => createI18n(session?.locale), [session?.locale]);
  useEffect(() => {
    document.documentElement.lang = i18n.locale;
  }, [i18n.locale]);
  const [searchOpen, setSearchOpen] = useState(false);
  const [activePage, setActivePage] = useSettingsAwarePage<AppPage>('chat');
  const [automationRunTarget, setAutomationRunTarget] = useState<{ automationId: string; runId: string } | null>(null);
  const openAutomationRun = useCallback((target: { automationId: string; runId: string }) => {
    setAutomationRunTarget(target);
    setActivePage('automations');
  }, [setActivePage]);
  useEffect(() => clientApi.onAutomationOpenRun(openAutomationRun), [openAutomationRun]);
  const [settingsRoute, setSettingsRoute] = useState<{ section: SettingsSection; ruleId?: string }>({ section: 'general' });
  const settingsTrigger = useRef<HTMLElement | null>(null);
  const restoreSettingsFocus = useRef(false);

  // Resource conversation scenes share the Desktop stream and background-run projections.
  const [activeConversationId, setActiveConversationId] = useState<string | null>(null);
  const [conversations, setConversations] = useState<readonly { id: string; title: string; workspacePath?: string | null }[]>([]);
  const [activeWorkspace, setActiveWorkspace] = useState<string | null>(null);
  // 窗口是否处于原生全屏。全屏时交通灯被系统隐藏,据此收掉顶部为其预留的留白。
  const [isFullscreen, setIsFullscreen] = useState(false);
  const [providers, setProviders] = useState<readonly LlmProviderConfigView[]>(bootstrapProviders);
  const [botNotificationFocus, setBotNotificationFocus] = useState<{
    workspaceId: string;
    messageId: string | null;
    sessionId?: string | null;
    drawerTab?: 'overview' | 'tasks' | 'objectives' | 'memory' | 'settings' | null;
    requestId: number;
  } | null>(null);
  const botNotificationRequestRef = useRef(0);
  const refreshProviders = useCallback(async () => {
    // 表达层只展示用户明确配置的模型。远程/本机目录是设置页的候选来源，不能在聊天菜单里
    // 自动展开，否则“支持的模型”会绕过配置边界，串进 provider 的已配置模型列表。
    try {
      setProviders(await clientApi.llmListProviders());
    } catch {
      // Keep previous providers on transient list failures.
    }
  }, []);

  // 启动快照已带权威通道列表，llm:list 只是增量刷新；一次瞬时 IPC 失败不应把
  // 已登录通道永久显示为“未连接 AI 服务”，也不应让输入框一直禁用。
  useEffect(() => {
    if (bootstrapProviders.length === 0) return;
    setProviders((current) => (current.length > 0 ? current : bootstrapProviders));
  }, [bootstrapProviders]);

  const refreshSeqRef = useRef(0);
  const refreshConversations = useCallback(async () => {
    const seq = ++refreshSeqRef.current;
    try {
      const page = await clientApi.conversationsList({
        status: 'active',
        limit: CONVERSATION_LIST_PAGE_SIZE,
        paginated: true,
        includeMessageCount: false,
      });
      if (seq === refreshSeqRef.current) {
        const nextItems = normalizeConversationListPage(page).items;
        setConversations((prev) => {
          if (prev.length === nextItems.length && prev.every((item, idx) =>
            item.id === nextItems[idx]?.id
            && item.title === nextItems[idx]?.title
            && (item.workspacePath ?? null) === (nextItems[idx]?.workspacePath ?? null)
          )) {
            return prev;
          }
          return nextItems;
        });
      }
    } catch {
      // Keep the last successful projection on transient failures.
    }
  }, []);
  useConversationStreamRouter({ activeConversationId, onConversationUpdated: refreshConversations });

  useEffect(() => { void refreshProviders(); }, [refreshProviders]);

  useEffect(() => {
    if (!showMainShell) return;
    let current = true;
    void clientApi.workspaceList().then(result => {
      if (current) setActiveWorkspace(result.activeWorkspace);
    }).catch(() => {});
    void refreshConversations();
    let timer: ReturnType<typeof setTimeout> | undefined;
    const refreshSources = () => {
      clearTimeout(timer);
      timer = setTimeout(() => { void refreshConversations(); }, 120);
    };
    const refreshVisibleSources = () => {
      if (document.visibilityState === 'visible') refreshSources();
    };
    const unsubscribe = clientApi.onConversationsChanged(refreshSources);
    window.addEventListener('focus', refreshVisibleSources);
    document.addEventListener('visibilitychange', refreshVisibleSources);
    return () => {
      current = false;
      clearTimeout(timer);
      unsubscribe();
      window.removeEventListener('focus', refreshVisibleSources);
      document.removeEventListener('visibilitychange', refreshVisibleSources);
    };
  }, [refreshConversations, showMainShell]);

  useEffect(() => {
    const settle = ({ streams }: Awaited<ReturnType<typeof clientApi.chatStreamListActive>>) => {
      conversationStore.settleInactiveStreams((streams ?? []).map(stream => stream.streamId));
    };
    let receivedUpdate = false;
    const unsubscribe = clientApi.onChatActiveStreamsChanged(event => {
      receivedUpdate = true;
      settle(event);
    });
    void clientApi.chatStreamListActive().then(snapshot => {
      if (!receivedUpdate) settle(snapshot);
    }).catch(() => {});
    return () => { receivedUpdate = true; unsubscribe(); };
  }, []);
  useEffect(() => {
    void clientApi.setActiveConversation({ conversationId: activeConversationId }).catch(() => {});
  }, [activeConversationId]);

  const handleOpenConversation = useCallback((id: string | number) => {
    setActiveConversationId(String(id));
    setActivePage('chat');
  }, [setActivePage]);

  useEffect(() => clientApi.onOpenConversationFromNotification((event) => {
    const { conversationId, workspacePath, planId, messageId, source, workspaceId } = event;
    if (source === 'project-agent-notification') {
      if (workspaceId) {
        setBotNotificationFocus({ workspaceId, messageId: messageId ?? null, requestId: ++botNotificationRequestRef.current });
      }
      setActivePage('chat');
      return;
    }
    void (async () => {
      await navigateToNotificationConversation({ conversationId, workspacePath }, {
        openChatPage: () => setActivePage('chat'),
        activateWorkspace: async (path) => {
          await clientApi.workspaceSetActive({ path });
          setActiveWorkspace(path);
        },
        refreshConversations,
        selectConversation: setActiveConversationId,
      });
      if (planId) await clientApi.setActiveConversation({ conversationId, planId });
    })().catch(() => {});
  }), [refreshConversations, setActivePage]);

  const openSettings = useCallback((section: SettingsSection = 'general', ruleId?: string, trigger?: HTMLElement) => {
    requestSettingsNavigation(() => {
      settingsTrigger.current = trigger ?? (document.activeElement instanceof HTMLElement ? document.activeElement : null);
      setSettingsRoute({ section, ruleId });
      setActivePage('settings');
    });
  }, [setActivePage]);
  useEffect(() => {
    if (activePage !== 'chat' || !restoreSettingsFocus.current) return;
    // Wait for the settings overlay to unmount and the chat subtree to leave inert.
    const frame = requestAnimationFrame(() => {
      const trigger = settingsTrigger.current;
      settingsTrigger.current = null;
      restoreSettingsFocus.current = false;
      const destination = trigger?.isConnected && trigger.getClientRects().length
        ? trigger : document.querySelector<HTMLElement>('.bot-settings-button');
      destination?.focus({ preventScroll: true });
    });
    return () => cancelAnimationFrame(frame);
  }, [activePage]);
  useEffect(() => {
    // 运行身份(本体/实验体)不再暴露到窗口标题,标题恒为 Peer Agent。
    document.title = 'Peer Agent';
  }, []);

  // 全屏时收掉为 macOS 交通灯预留的顶部留白。
  // 真值来自 main 的 window:fullscreen-changed 广播(:fullscreen CSS 伪类在 Electron
  // 原生全屏下不可靠),挂载后由 main 的 did-finish-load 补发一次初始状态。
  useEffect(() => {
    const unsubscribe = clientApi.onWindowFullscreenChanged(({ fullscreen }) => {
      setIsFullscreen(Boolean(fullscreen));
    });
    return unsubscribe;
  }, []);

  const handleOpenSearch = useCallback(() => {
    setSearchOpen(true);
  }, []);

  const handleCloseSearch = useCallback(() => {
    setSearchOpen(false);
  }, []);

  useDesktopShortcutHandler(action => {
    if (action === 'globalSearch' && (searchOpen || !interactionLayers.modal())) {
      setSearchOpen(open => !open);
      return true;
    }
    if (action === 'settings' && (searchOpen || !interactionLayers.modal())) {
      setSearchOpen(false);
      openSettings('general');
      return true;
    }
  }, showMainShell);

  const isZh = (session?.locale ?? '').toLowerCase().startsWith('zh');

  return (
    <I18nContext.Provider value={i18n}>
      <BackgroundRunsProvider isZh={isZh} sources={conversations} onSource={handleOpenConversation}>
        <main className={`app-shell${isFullscreen ? ' is-fullscreen' : ''}${!showMainShell ? ' is-starting' : ''}${showMainShell && showStartupLoader ? ' is-revealing' : ''}${showMainShell && startupRevealed ? ' is-revealed' : ''}`}>
          {showMainShell ? (
            <Fragment key="main-shell">
              <section
                className={`app-page-layer app-chat-page${activePage !== 'settings' ? ' is-active' : ''}`}
                aria-hidden={activePage === 'settings'}
                inert={activePage === 'settings'}
              >
                <WorkbenchProvider
                  conversationId={botResourceOwner?.conversationId ?? null}
                  resourceMode
                  isPageActive={activePage === 'chat' && !!botResourceOwner?.conversationId}
                >
                  <BotResourceLayout owner={botResourceOwner} active={activePage === 'chat'} isZh={isZh}>
                    <BotListShell
                      onResourceOwnerChange={setBotResourceOwner}
                      onOpenSearch={handleOpenSearch}
                      i18n={i18n}
                      isZh={isZh}
                      activePage={activePage}
                      workspacePath={activeWorkspace ?? ''}
                      automationRunTarget={automationRunTarget}
                      onOpenSettings={trigger => openSettings('general', undefined, trigger)}
                      onOpenUsageSettings={trigger => openSettings('usage', undefined, trigger)}
                      onOpenRemoteSettings={trigger => openSettings('remote', undefined, trigger)}
                      usageProviders={providers}
                      onOpenRules={ruleId => openSettings('rules', ruleId)}
                      onOpenProviders={() => openSettings('providers')}
                      onOpenRuntimes={trigger => openSettings('runtimes', undefined, trigger)}
                      hasModel={providers.some(provider => provider.enabled !== false && provider.apiKeyConfigured
                        && !['draft', 'needs_attention', 'unavailable', 'disabled'].includes(provider.connectionState ?? ''))}
                      onModelConnected={refreshProviders}
                      onOpenCapabilities={() => setActivePage('tools')}
                      onOpenConversation={handleOpenConversation}
                      onClosePage={() => setActivePage('chat')}
                      notificationFocus={botNotificationFocus}
                    />
                  </BotResourceLayout>
                </WorkbenchProvider>
              </section>
              {activePage === 'settings' ? (
                <SettingsPage
                  onOpenBot={workspaceId => { settingsTrigger.current = null; setActivePage('chat'); setBotNotificationFocus({ workspaceId, messageId: null, requestId: ++botNotificationRequestRef.current }); }}
                  key={JSON.stringify(settingsRoute)}
                  availableLocales={availableLocales}
                  i18n={i18n}
                  initialSection={settingsRoute.section}
                  ruleId={settingsRoute.ruleId}
                  modelCount={providers.filter(provider => provider.enabled !== false && provider.apiKeyConfigured
                    && !['draft', 'needs_attention', 'unavailable', 'disabled'].includes(provider.connectionState ?? '')).length}
                  onBack={() => {
                    restoreSettingsFocus.current = true;
                    setActivePage('chat');
                    void refreshProviders();
                  }}
                  onLocaleChanged={refreshBootstrap}
                  onArchivedConversationsChanged={refreshConversations}
                />
              ) : null}

              {searchOpen ? (
                <ConversationSearchPalette
                  open={searchOpen}
                  i18n={i18n}
                  onClose={handleCloseSearch}
                  onSelectHit={(hit: ProjectSearchHit) => {
                    if (!hit.workspaceId && hit.kind !== 'memory') return;
                    botNotificationRequestRef.current += 1;
                    setBotNotificationFocus({
                      workspaceId: hit.workspaceId,
                      messageId: hit.kind === 'message' ? (hit.messageId ?? null) : null,
                      sessionId: hit.kind === 'task' ? (hit.sessionId ?? null) : null,
                      drawerTab: hit.kind === 'memory' ? 'memory' : hit.kind === 'task' ? 'tasks' : null,
                      requestId: botNotificationRequestRef.current,
                    });
                    setActivePage('chat');
                    setSearchOpen(false);
                  }}
                />
              ) : null}

            </Fragment>
          ) : null}

          {showStartupOverlay ? (
            <section key="startup-overlay" className={showMainShell ? 'startup-reveal-layer' : 'startup-surface'}>
              {!showMainShell && initError ? <ResourceFeedback i18n={i18n} loading={bootstrapLoading} error onReload={refreshBootstrap} /> : null}
              {showStartupLoader ? <BrandStartupLoader ready={showMainShell} locale={i18n.locale} onRevealComplete={completeStartupReveal} /> : null}
            </section>
          ) : null}

          {showMainShell && initError ? <ResourceFeedback i18n={i18n} error loading={bootstrapLoading} onReload={refreshBootstrap} /> : null}
          {/* 开屏完全磁盘访问检测：暂存档关闭。
              等 Apple 开发者账号就绪、正式签名/公证链路可用后再打开。
              相关实现仍保留：FullDiskAccessStartupGate / startup-os-permissions / full-disk-access-drag-float
              知识库：peer-knowledge/knowledge/experience/full-disk-access-startup-gate-archive.md */}
          {false && <FullDiskAccessStartupGate enabled={showMainShell} isZh={isZh} />}
        </main>
      </BackgroundRunsProvider>
    </I18nContext.Provider>
  );
}
