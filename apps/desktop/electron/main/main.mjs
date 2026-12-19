import './slow-timer-probe.mjs';
import {
  app, BrowserWindow, WebContentsView, clipboard, dialog,
  ipcMain as electronIpcMain, globalShortcut, Menu, nativeImage,
  nativeTheme, Notification, powerMonitor, screen, session, shell,
  systemPreferences, Tray, webContents,
} from 'electron';
import { existsSync, mkdirSync } from 'node:fs';
import { setTimeout as wait } from 'node:timers/promises';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

import { silentElectronTest, hideElectronTestDock, handleElectronTestWindowReveal } from './electron-test-window.cjs';
import signed from './signed-bundle.cjs';
import { loadLocalEnv } from './env-loader.mjs';
import { createMainWindowRecovery, diagnosticWriter, sendWhenReady, isUiSenderReady, isWindowReadyForUi, getReadyUiWindows } from './main-window-recovery.mjs';
import { createDesktopCompositionRoot, bindDesktopAppLifecycle, closeMainWindowForQuit } from './desktop-composition-root.mjs';
import { createPeerCoreClient, isPeerCoreDaemonEnabled, resolvePeerCoreBinaryPath } from './peer-core-client.mjs';
import { collectDesktopExternalCapabilities, createClassicCoreBridge } from './classic-core-bridge.mjs';
import { createCatalogIpcMain } from './ipc/catalog-ipc-main.mjs';
import { createTrustedWindowRegistry } from './ipc/trusted-window-registry.mjs';
import { registerIpcOwners, createCoreBridgeIpcRegistrations } from './ipc/register-all.mjs';
import { createTrayIpcRegistrations } from './ipc/register-tray-ipc.mjs';
import { createBotBusIpcRegistrations } from './ipc/register-bot-bus-ipc.mjs';
import { createDesktopIpcRegistrations } from './ipc/register-desktop-ipc.mjs';
import { createSettingsIpcRegistrations } from './ipc/register-settings-ipc.mjs';
import { createHostIpcRegistrations } from './ipc/register-host-ipc.mjs';
import { createBrowserIpcRegistrations } from './ipc/register-browser-ipc.mjs';
import { createBrowserWindowIpcRegistrations } from './ipc/register-browser-window-ipc.mjs';
import { createChatIpcRegistrations } from './ipc/register-chat-ipc.mjs';
import { createConversationSessionIpcRegistrations } from './ipc/register-conversation-session-ipc.mjs';
import { createProviderSpendIpcRegistrations } from './ipc/register-provider-spend-ipc.mjs';
import { createWorkspaceIpcRegistrations, createCoreWorkspaceService } from './ipc/register-workspace-ipc.mjs';
import { createFileAccessIpcRegistrations, createCoreFileAccessService } from './ipc/register-file-access-ipc.mjs';
import { createResourceWindowIpcRegistrations } from './ipc/register-resource-window-ipc.mjs';
import { createInteractiveResultsIpcRegistrations, createCoreInteractiveResultsService } from './ipc/register-interactive-results-ipc.mjs';
import { createResourceEditIpcRegistrations, createCoreResourceEditBridge } from './ipc/register-resource-edit-ipc.mjs';
import { createResourceFeedbackIpcRegistrations } from './ipc/register-resource-feedback-ipc.mjs';
import { registerDesktopProjectAgent } from './project-agent/project-agent-host.mjs';
import { createComputerUseHotkey } from './computer-use-hotkey.mjs';
import { createProductLinkService } from './product-links.mjs';
import { createShortcutService } from './shortcut-service.mjs';
import { buildAppMenu, installShortcutMenuRouting, setShortcutRecording } from './app-menu.mjs';
import { getOAuthWindowWebContents } from './window-routing.mjs';
import { createHostRestarter } from './host-restart.mjs';
import { createHostRestartApplicationService } from './host-restart-application-service.mjs';
import { resolveDockIconPaths } from './dock-icon-paths.mjs';
import { createDesktopTraySubsystem } from './tray-controller.mjs';
import { buildTrayPopoverSnapshot } from './tray-popover-model.mjs';
import { createProviderBillingSync } from './provider-billing-sync.mjs';
import { createChatStreamApplicationService } from './chat-stream-application-service.mjs';
import { createDesktopEditorOpenHost } from './open-path-application-service.mjs';
import { installPageCanvasHost } from './page-canvas-host.mjs';
import { createDesktopEmbeddedBrowserSubsystem } from './embedded-browser-host.mjs';
import { createBrowserFdaDragApplicationService } from './browser-fda-drag-application-service.mjs';
import { resolveResourceFeedbackRecipient } from './resource-feedback-recipient.mjs';
import { createResourceFeedbackPreparation } from './resource-feedback-preparation.mjs';
import { createResourceWindowController } from './resource-window-controller.mjs';
import { buildStartupOsPermissionsPayload, openFullDiskAccessSettings, resolveFullDiskAccessDragTarget } from './startup-os-permissions.mjs';
import { createFullDiskAccessDragFloatController, createFdaIconResolver } from './full-disk-access-drag-float.mjs';
import { initAutoUpdater, stopAutoUpdater, getUpdaterStatus, setChannelPreference, checkForUpdates, downloadUpdate, quitAndInstall, openReleasePage } from './auto-updater.mjs';

if (silentElectronTest) hideElectronTestDock(app);

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const isPackaged = app.isPackaged;
const isDev = Boolean(process.env.VITE_DEV_SERVER_URL);
const hasSingleInstanceLock = !isPackaged || app.requestSingleInstanceLock();
if (!hasSingleInstanceLock) app.quit();

function findWorkspaceRoot(startDir) {
  let current = startDir;
  while (current !== path.dirname(current)) {
    if (existsSync(path.join(current, 'pnpm-workspace.yaml'))) return current;
    current = path.dirname(current);
  }
  return path.resolve(__dirname, '../../..');
}

const workspaceRoot = isPackaged ? null : findWorkspaceRoot(__dirname);
const resourcesRoot = isPackaged ? process.resourcesPath : workspaceRoot;
const loadedEnvKeys = isPackaged ? [] : loadLocalEnv({ workspaceRoot });
const dataHome = process.env.PEER_AGENT_HOME?.trim() || path.join(os.homedir(), '.peer-agent');
mkdirSync(dataHome, { recursive: true });
const recoveryLog = diagnosticWriter(dataHome, 'renderer-recovery.log');
const disableLocalSkill = process.env.PEER_AGENT_DISABLE_LOCAL_SKILL === '1';
const skillSourceRoots = [path.join(os.homedir(), '.agents', 'skills')];
const builtinMarketplaceCatalogRoot = isPackaged
  ? path.join(process.resourcesPath, 'marketplace')
  : path.join(workspaceRoot, 'marketplace', 'dist');

const trustedWindowRegistry = createTrustedWindowRegistry({ openExternal: (url) => shell.openExternal(url) });
const ipcMain = createCatalogIpcMain({ ipcMain: electronIpcMain, authorize: trustedWindowRegistry.authorize });
const { fallback: desktopIconPath, light: macDockIconPath, dark: macDarkDockIconPath } =
  resolveDockIconPaths({ isPackaged, workspaceRoot, resourcesRoot });

let peerCoreClient = null;
let coreStartupBlock = null;
let installingAppUpdate = false;
let desktopLifecycleBinding = null;
let trayController = null;
let trayPopoverController = null;
let viewingBotWorkspaceId = null;
let lastViewedBotWorkspaceId = null;
let activeConversationId = null;
let resourceWindowController = null;
let projectAgentDirectory = { listItems: () => [], botName: () => '', workspaceIdForConversation: () => '' };

const LOCAL_ACCESS_LEVELS = new Set(['ask_before_local', 'session_local', 'restricted_local', 'full_local']);
const resolveLocalAccessLevel = (v) => (typeof v === 'string' && LOCAL_ACCESS_LEVELS.has(v) ? v : 'ask_before_local');
let cachedSession = {
  sessionId: 'local-pending', status: 'cloud_only', accessLevel: 'ask_before_local',
  capabilityCount: 0, pendingReviewCount: 0, locale: 'zh-CN', workspaceLabel: path.basename(resourcesRoot),
};

const settingsStore = {
  getAll: () => classicCoreBridge.getCachedSettings(),
  getRuntimePolicy: () => {
    const s = classicCoreBridge.getCachedSettings();
    return {
      projectAgent: s?.projectAgent && typeof s.projectAgent === 'object' ? s.projectAgent : {},
      ...(s?.modelRouting && typeof s.modelRouting === 'object' ? { modelRouting: s.modelRouting } : {}),
    };
  },
  merge: (partial) => classicCoreBridge.updateSettings(partial),
};
const sessionStore = {
  getSession: () => ({
    ...cachedSession,
    locale: classicCoreBridge.getSettingsSyncMirror().locale || cachedSession.locale || 'zh-CN',
    accessLevel: resolveLocalAccessLevel(classicCoreBridge.getCachedSettings()?.localAccessLevel ?? cachedSession.accessLevel),
  }),
};

const getDesktopIconPath = () => (desktopIconPath && existsSync(desktopIconPath) ? desktopIconPath : undefined);
function setDockIcon(appearance = settingsStore.getAll().appearance) {
  const mode = appearance?.mode;
  nativeTheme.themeSource = mode === 'dark' ? 'dark' : mode === 'light' ? 'light' : 'system';
  const useDark = mode === 'dark' || ((mode === 'system' || mode == null) && nativeTheme.shouldUseDarkColors);
  const iconPath = [useDark ? macDarkDockIconPath : macDockIconPath, macDockIconPath, getDesktopIconPath()].find((p) => p && existsSync(p));
  if (process.platform === 'darwin' && iconPath && app.dock) app.dock.setIcon(nativeImage.createFromPath(iconPath));
}

const getPeerAgentMainWindow = () => BrowserWindow.getAllWindows().find((w) => w.__peerAgentMainWindow === true) || null;
const readyWindows = () => getReadyUiWindows(BrowserWindow).filter((w) => !providerBillingSync.ownsContents(w.webContents));
const getRendererIndexPath = () => (isPackaged ? path.join(__dirname, '../../dist/index.html') : path.join(workspaceRoot, 'apps/desktop/dist/index.html'));
const getTrustedRendererLocation = () => (isDev ? new URL(process.env.VITE_DEV_SERVER_URL).toString() : pathToFileURL(getRendererIndexPath()).toString());
const loadRendererWindow = (win) => (isDev ? win.loadURL(getTrustedRendererLocation()) : win.loadFile(getRendererIndexPath()));
const senderIdOf = (sender) => (sender && typeof sender.id === 'number' ? String(sender.id) : 'main');
const windowIdOf = (sender) => { const w = sender ? BrowserWindow.fromWebContents(sender) : null; return w && !w.isDestroyed() ? `window-${w.id}` : 'window-main'; };

function broadcastToAllWindows(channel, payload) {
  for (const win of readyWindows()) win.webContents.send(channel, payload);
  if (channel === 'project-agent:changed') trayController?.refreshBadge();
  if (channel === 'project-agent:changed' || channel === 'automations:changed') void trayPopoverController?.publish?.();
}

function showOrCreateMainWindow() {
  const existing = getPeerAgentMainWindow();
  if (existing && !existing.isDestroyed()) {
    if (!handleElectronTestWindowReveal(existing)) {
      if (existing.isMinimized()) existing.restore();
      existing.show();
      existing.focus();
    }
    return existing;
  }
  return createWindow();
}

function openNotificationRoute(routePayload = {}) {
  const win = showOrCreateMainWindow();
  if (!win || win.isDestroyed()) return;
  if (routePayload.automationId || routePayload.runId) {
    sendWhenReady(win, 'automations:open-run', {
      automationId: String(routePayload.automationId || ''),
      runId: String(routePayload.runId || ''),
      conversationId: routePayload.conversationId ?? null,
    });
    return;
  }
  const conversationId = String(routePayload.conversationId || routePayload.workspaceId || '');
  if (conversationId) {
    sendWhenReady(win, 'quick-chat:open-conversation', {
      conversationId,
      workspacePath: String(routePayload.workspacePath || ''),
      ...(routePayload.workspaceId ? { workspaceId: routePayload.workspaceId } : {}),
      messageId: typeof routePayload.messageId === 'string' ? routePayload.messageId : null,
      source: routePayload.source || 'system-notification',
    });
  }
}

function showCoreNotification(payload = {}) {
  if (!Notification.isSupported()) return;
  try {
    const notification = new Notification({
      title: String(payload.title || 'Peer Agent'),
      body: String(payload.body || ''),
      ...(typeof payload.subtitle === 'string' && payload.subtitle ? { subtitle: payload.subtitle } : {}),
      silent: false,
    });
    notification.on('click', () => {
      openNotificationRoute(payload.routePayload || payload);
      const targetId = payload.routePayload?.taskId || payload.routePayload?.conversationId || payload.id;
      if (targetId && classicCoreBridge.isAvailable()) {
        void classicCoreBridge.notificationsMarkRead({ id: String(targetId) }).catch(() => {});
      }
    });
    notification.show();
  } catch (err) {
    console.warn('[notification] show failed:', err);
  }
}

function syncProjectBotHostConfig(includeWorkspaces = false) {
  if (!classicCoreBridge.isAvailable()) return Promise.resolve(null);
  const policy = settingsStore.getRuntimePolicy();
  const workspaces = includeWorkspaces ? settingsStore.getAll()?.workspaces : null;
  return classicCoreBridge.configureProjectBotHost({
    enabled: true,
    ...(typeof policy?.projectAgent?.proactivity === 'string' ? { proactivity: policy.projectAgent.proactivity } : {}),
    interactiveResults: policy?.projectAgent?.interactiveResults === true,
    ...(Number.isInteger(policy?.projectAgent?.concurrency) && policy.projectAgent.concurrency > 0
      ? { concurrency: policy.projectAgent.concurrency } : {}),
    ...(Array.isArray(workspaces) ? { workspaces } : {}),
  }).catch((error) => { console.warn('[peer-core] project bot host configure failed:', error?.message || error); return null; });
}

const computerUseHotkey = createComputerUseHotkey({
  shortcuts: globalShortcut,
  stop: () => classicCoreBridge.computerUseEmergencyStop(),
});

const classicCoreBridge = createClassicCoreBridge({
  hasUi: () => readyWindows().length > 0,
  getClient: () => peerCoreClient,
  getStartupBlock: () => coreStartupBlock,
  computerUseHotkeyStatus: computerUseHotkey.status,
  broadcast: broadcastToAllWindows,
  onBackgroundChange: () => { trayController?.refreshBadge(); void trayPopoverController?.publish?.(); },
  onTaskOverviewChanged: (payload) => broadcastToAllWindows('taskOverview:changed', payload || {}),
  onRuntimeEvent: (event) => broadcastToAllWindows('runtime:event', event),
  onHostNotificationShow: showCoreNotification,
  onConversationsChanged: (event) => {
    trayController?.scheduleRefresh?.();
    if (!readyWindows().length) return;
    if (typeof event?.workspacePath === 'string' && existsSync(event.workspacePath)) {
      broadcastToAllWindows('workspaces:changed', { workspacePath: event.workspacePath });
    }
    broadcastToAllWindows('conversations:changed', event);
  },
  onRoutineChanged: (params) => {
    broadcastToAllWindows('automations:changed', {
      type: params?.type || 'definition_changed',
      ...(params?.routineId ? { automationId: params.routineId } : {}),
    });
    trayController?.scheduleRefresh?.();
  },
  onLlmProvidersChanged: () => projectAgentDirectory?.notifyModelsChanged?.(),
  onFsDirChanged: (params) => {
    const dirPath = (typeof params?.dirPath === 'string' && params.dirPath) || (typeof params?.dir === 'string' ? params.dir : '');
    if (!dirPath) return;
    const rawId = Number(params?.senderId);
    if (Number.isInteger(rawId)) {
      const target = webContents.fromId(rawId);
      if (target && isUiSenderReady(target)) target.send('fs:dir-changed', { dirPath });
      return;
    }
    broadcastToAllWindows('fs:dir-changed', { dirPath });
  },
  onResourceEditChanged: (params) => {
    if (!params || typeof params !== 'object') return;
    const { senderIds, ...notice } = params;
    if (Array.isArray(senderIds) && senderIds.length > 0) {
      for (const sid of senderIds) {
        const target = webContents.fromId(Number(sid));
        if (target && isUiSenderReady(target)) target.send('resource-edit:changed', notice);
      }
      return;
    }
    broadcastToAllWindows('resource-edit:changed', notice);
  },
  onSettingsChanged: ({ partial, settings }) => {
    if (partial && Object.prototype.hasOwnProperty.call(partial, 'appearance')) setDockIcon(settings?.appearance);
    if ((partial?.shortcuts || partial?.locale) && app.isReady()) rebuildAppMenu();
    if (partial && Object.prototype.hasOwnProperty.call(partial, 'projectAgent')) void syncProjectBotHostConfig();
    projectAgentDirectory?.notifySettingsChanged?.();
  },
  openExternal: (url) => shell.openExternal(url),
  writeClipboard: (text) => clipboard.writeText(text),
  sendOAuthEvent: (sender, channel, payload) => {
    const target = getOAuthWindowWebContents(sender, BrowserWindow.getAllWindows());
    if (isUiSenderReady(target)) target.send(channel, payload);
  },
  onProjectBotHostStateChanged: ({ active }) => {
    if (!active) return;
    void projectAgentDirectory?.refreshBotCache?.();
    broadcastToAllWindows('project-agent:obligation-grants', {});
    trayController?.refreshBadge();
  },
  logger: console,
});

const providerBillingSync = createProviderBillingSync({
  BrowserWindow, session,
  getProvider: async (groupId) => {
    const list = classicCoreBridge.isAvailable() ? await classicCoreBridge.listLlmProviders() : classicCoreBridge.getCachedLlmProviders();
    return list.find((item) => (item.groupId || item.id) === groupId);
  },
  readBudget: classicCoreBridge.getChannelBudget,
  saveBudget: classicCoreBridge.saveChannelBudget,
});
const getOrdinaryBrowserContents = (id) => {
  if (!Number.isSafeInteger(id) || id < 1) return null;
  const contents = webContents.fromId(id);
  return providerBillingSync.ownsContents(contents) ? null : contents;
};

const shortcutService = createShortcutService({ settingsStore });
const chatStreamApplicationService = createChatStreamApplicationService({
  abortStream: (streamId) => classicCoreBridge.abort(streamId),
  reattachStream: (input) => classicCoreBridge.reattach(input),
  listActiveConversationIds: () => classicCoreBridge.listActiveSync().conversationIds ?? [],
  listActiveStreams: () => classicCoreBridge.listActiveSync().streams ?? [],
});
const hostRestartApplicationService = createHostRestartApplicationService({
  workspaceRoot,
  restartHost: (options) => createHostRestarter({ workspaceRoot }).restartHost(options),
  writePendingTask: (task) => classicCoreBridge.pendingTaskWrite(task, workspaceRoot),
  reportPendingTaskError: (error) => console.error('[pending-task] persist failed:', error),
});
const desktopEditorOpenHost = createDesktopEditorOpenHost({ app, nativeImage, shell, settingsStore });

const resolveDragTarget = () => resolveFullDiskAccessDragTarget({
  platform: process.platform, appGetPath: (name) => app.getPath(name), execPath: process.execPath, resourcesPath: process.resourcesPath,
});
const fdaIcons = createFdaIconResolver({ app, nativeImage, existsSync, path, workspaceRoot, baseDir: __dirname, resolveDragTarget });
const fullDiskAccessDragFloatController = createFullDiskAccessDragFloatController({
  BrowserWindow, screen, path, existsSync,
  preloadPath: path.join(__dirname, '../preload/preload.cjs'),
  resolveDragTarget,
  resolveLogoFilePath: fdaIcons.resolveLogoPath,
  resolveLogoDataUrl: fdaIcons.resolveLogoDataUrl,
  registerTrustedWindow: ({ window, url }) => trustedWindowRegistry.registerWindow({ window, role: 'permission-drag-float', allowedLocations: [url] }),
  isZh: () => { try { return app.getLocale().toLowerCase().startsWith('zh'); } catch { return true; } },
});
const browserFdaDragApplicationService = createBrowserFdaDragApplicationService({
  getPlatform: () => process.platform,
  openSettings: () => openFullDiskAccessSettings({ shellOpenExternal: (url) => shell.openExternal(url) }),
  showFloat: (payload) => fullDiskAccessDragFloatController.show(payload),
  hideFloat: () => fullDiskAccessDragFloatController.hide(),
  setDragging: (dragging) => fullDiskAccessDragFloatController.setDragging?.(dragging),
  schedule: (cb, delay) => setTimeout(cb, delay),
  resolveDragTarget, pathSeparator: path.sep, pathExists: (p) => existsSync(p),
  getCachedDragIcon: fdaIcons.getCachedDragIcon,
  startDrag: ({ sender, filePath, dragIcon }) => sender.startDrag({ file: filePath, icon: dragIcon }),
  resolveDragIconDataUrl: fdaIcons.resolveDragIconDataUrl,
  warn: (...args) => console.warn(...args),
});

const popupResourceFeedback = (window, item) => {
  Menu.buildFromTemplate([{ label: item.label, enabled: item.enabled, click: () => { void item.onClick(); } }, { type: 'separator' }, { role: 'copy' }])
    .popup({ window: window ?? undefined, ...(item.params?.frame ? { frame: item.params.frame } : {}) });
};
const feedbackRecipientForConversation = (conversationId) => {
  const items = projectAgentDirectory.listItems?.() ?? [];
  const direct = items.find((item) => item.profile?.status === 'active' && item.profile.agentConversationId === conversationId);
  if (direct?.workspaceId) return { workspaceId: direct.workspaceId, conversationId };
  return resolveResourceFeedbackRecipient(conversationId, { items, conversations: classicCoreBridge.getCachedConversationMetas() });
};
const resourceFeedbackPreparation = createResourceFeedbackPreparation({
  isMainSender: (sender) => trustedWindowRegistry.getRole(sender) === 'main',
  getRecipient: (workspaceId) => {
    const item = projectAgentDirectory.listItems?.().find((v) => v.workspaceId === workspaceId);
    return item?.profile?.status === 'active' && item.profile.agentConversationId ? { conversationId: item.profile.agentConversationId } : null;
  },
});

const browserSubsystem = createDesktopEmbeddedBrowserSubsystem({
  app, BrowserWindow, WebContentsView, dialog, nativeTheme, session, shell, webContents,
  dataHome, preloadPath: path.join(__dirname, '../preload/browser-window.cjs'),
  rendererLocation: getTrustedRendererLocation(), trustedWindowRegistry, classicCoreBridge,
  getPeerCoreClient: () => peerCoreClient, getPeerAgentMainWindow, getOrdinaryBrowserContents,
  broadcastToAllWindows, rebuildAppMenu, feedbackRecipientForConversation, resourceFeedbackPreparation,
  popupResourceFeedback, getLocale: () => sessionStore.getSession().locale,
  getAppearance: () => settingsStore.getAll().appearance,
  getViewingBotWorkspaceId: () => viewingBotWorkspaceId, getActiveConversationId: () => activeConversationId,
  getProjectAgentDirectory: () => projectAgentDirectory,
});

const fileAccessApplicationService = createCoreFileAccessService({ bridge: classicCoreBridge, senderIdOf });
const interactiveResultsApplication = createCoreInteractiveResultsService({
  bridge: classicCoreBridge, trustedWindowRegistry,
  getResourceWindowController: () => resourceWindowController,
  resourceFeedbackPreparation, senderIdOf,
});
resourceWindowController = createResourceWindowController({
  BrowserWindow, trustedWindows: trustedWindowRegistry, rendererLocation: getTrustedRendererLocation(),
  preloadPath: path.join(__dirname, '../preload/resource-window.cjs'),
  resolveDocument: (reference) => classicCoreBridge.fileResolveDocument({ reference }),
  fileAccess: fileAccessApplicationService,
  readResourceWindow: (captured, request) => classicCoreBridge.resourceWindowRead({ captured, request }),
  interactiveResources: interactiveResultsApplication,
  prepareFeedback: (req) => resourceFeedbackPreparation.prepare(req),
  getAppearance: () => settingsStore.getAll().appearance, getLocale: () => sessionStore.getSession().locale,
  nativeTheme,
  readHistory: () => settingsStore.getAll().resourceWindowReadingHistory,
  writeHistory: (value) => settingsStore.merge({ resourceWindowReadingHistory: value }),
  getOwner: async (workspaceId) => {
    const cached = projectAgentDirectory?.projectAccess?.directory?.readIdentity?.(workspaceId);
    if (cached?.conversationId) return { conversationId: cached.conversationId };
    if (!classicCoreBridge.isAvailable()) return null;
    const res = await classicCoreBridge.projectBotGet({ workspaceId }).catch(() => null);
    const p = res?.bot?.profile ?? res?.item?.profile ?? res?.profile;
    return p && (p.status === 'active' || p.status == null) && p.agentConversationId ? { conversationId: p.agentConversationId } : null;
  },
});
const resourceEditBridge = createCoreResourceEditBridge({
  bridge: classicCoreBridge, trustedWindowRegistry, resourceWindowController, senderIdOf, windowIdOf,
});

const chooseDir = async (sender, title = '选择项目目录', properties = ['openDirectory']) => {
  const { canceled, filePaths } = await dialog.showOpenDialog(sender ? BrowserWindow.fromWebContents(sender) : undefined, { title, properties });
  return canceled ? null : (filePaths?.[0] ?? null);
};
const workspaceApplicationService = createCoreWorkspaceService({
  bridge: classicCoreBridge,
  defaultWorkspacePath: path.join(app.getPath('home'), 'PeerAgent'),
  chooseDirectory: (sender) => chooseDir(sender),
});

function handleChatSend(payload = {}, sender) {
  const {
    streamId, effort, fastMode = false, mode, conversationId, modelProviderId, workspacePath,
    assistantMessageId, resumeInterruptedReply = false, contextAttachments, runtimeReminders,
    attachmentContext, configInstructions, contextExtensions,
  } = payload;
  if (!conversationId || !assistantMessageId || !classicCoreBridge.isAvailable()) {
    const error = classicCoreBridge.isAvailable() ? 'classic_core_bridge_invalid_send_params' : 'peer_core_not_ready';
    if (sender && isUiSenderReady(sender)) sender.send('chat:stream:error', { streamId, conversationId, error, streamFailure: { code: error } });
    return Promise.resolve({ ok: false, status: 'error', terminalStatus: 'error', streamId, conversationId, text: '', error, streamFailure: { code: error }, aborted: false });
  }
  const effectiveReminders = resumeInterruptedReply
    ? [...(Array.isArray(runtimeReminders) ? runtimeReminders : []), {
        id: 'resume-interrupted-reply',
        content: 'The last assistant message in this conversation was truncated by a network interruption mid-generation. Continue exactly where it left off without repeating.',
      }]
    : runtimeReminders;
  return classicCoreBridge.send({
    streamId, conversationId, assistantMessageId,
    workspacePath: workspacePath ?? settingsStore.getAll().activeWorkspace ?? workspaceRoot,
    mode: mode || 'chat', modelProviderId: modelProviderId ?? null, effort, fastMode,
    persistModelSelection: Boolean(modelProviderId), resumeInterruptedReply,
    runtimeReminders: effectiveReminders, configInstructions, contextAttachments, attachmentContext, contextExtensions,
  }, sender);
}

function rebuildAppMenu() {
  const activeId = browserSubsystem.getActiveWebContentsId();
  Menu.setApplicationMenu(buildAppMenu({
    isDev, locale: sessionStore.getSession().locale, hasActiveBrowser: activeId != null,
    mainWindow: getPeerAgentMainWindow(), shortcuts: shortcutService.status(),
    onReloadBrowser: () => { const wc = activeId != null ? webContents.fromId(activeId) : null; if (wc && !wc.isDestroyed()) wc.reload(); },
  }));
}

function createWindow() {
  const isMac = process.platform === 'darwin';
  const mainWindow = new BrowserWindow({
    width: 1280, height: 860, minWidth: 1040, minHeight: 720, title: 'Peer Agent', show: false,
    ...(silentElectronTest ? { paintWhenInitiallyHidden: true } : {}),
    backgroundColor: isMac ? '#00000000' : '#1e1e2e',
    ...(isMac ? { transparent: true, vibrancy: 'sidebar', visualEffectState: 'active', trafficLightPosition: { x: 16, y: 14 } } : {}),
    titleBarStyle: 'hiddenInset', icon: getDesktopIconPath(),
    webPreferences: {
      preload: path.join(__dirname, '../preload/preload.cjs'),
      nodeIntegration: false, contextIsolation: true, sandbox: true, webviewTag: true,
      ...(silentElectronTest ? { backgroundThrottling: false } : {}),
    },
  });
  installPageCanvasHost(mainWindow.webContents, session);
  mainWindow.__peerAgentMainWindow = true;
  installShortcutMenuRouting(mainWindow);
  rebuildAppMenu();
  trustedWindowRegistry.registerWindow({ window: mainWindow, role: 'main', allowedLocations: [getTrustedRendererLocation()] });

  let shown = false;
  const revealMainWindow = () => {
    if (shown || mainWindow.isDestroyed()) return;
    shown = true;
    if (!mainWindow.isVisible() && !handleElectronTestWindowReveal(mainWindow)) mainWindow.show();
  };
  const recovery = createMainWindowRecovery({
    app, win: mainWindow, WebContentsView, loadRendererWindow, log: recoveryLog, reveal: revealMainWindow,
    invalidate: (sender) => {
      if (!classicCoreBridge.isAvailable()) return;
      const sid = senderIdOf(sender);
      void classicCoreBridge.fileRevokePreview({ senderId: sid }).catch(() => {});
      void classicCoreBridge.resourceEditReleaseSender({ senderId: sid }).catch(() => {});
      void classicCoreBridge.interactiveResultsReleaseSender({ senderId: sid }).catch(() => {});
    },
    nativeFallback: async (retry, close) => {
      if (silentElectronTest || mainWindow.isDestroyed()) return;
      const { response } = await dialog.showMessageBox(mainWindow, {
        type: 'error', message: '界面进程意外退出', buttons: ['重新加载界面', '关闭窗口'], cancelId: 1,
      });
      if (response === 0) retry(); else close();
    },
  });
  const sendFullscreenState = () => { if (isWindowReadyForUi(mainWindow)) mainWindow.webContents.send('window:fullscreen-changed', { fullscreen: mainWindow.isFullScreen() }); };
  const syncForeground = (isAppForeground) => { if (classicCoreBridge.isAvailable()) void classicCoreBridge.notificationsSetForeground({ isAppForeground }).catch(() => {}); };
  mainWindow.on('enter-full-screen', sendFullscreenState);
  mainWindow.on('leave-full-screen', sendFullscreenState);
  mainWindow.on('focus', () => syncForeground(true));
  mainWindow.on('blur', () => syncForeground(false));
  mainWindow.webContents.on('did-finish-load', sendFullscreenState);
  mainWindow.once('ready-to-show', revealMainWindow);
  mainWindow.webContents.once('did-finish-load', () => setTimeout(revealMainWindow, 0));
  recovery.load();
  return mainWindow;
}

function registerDesktopIpcHost() {
  const productLinkService = createProductLinkService({ openExternal: (url) => shell.openExternal(url) });
  return registerIpcOwners({
    ipc: ipcMain,
    registrations: [
      ...createTrayIpcRegistrations({
        bridge: {
          snapshot: () => trayPopoverController?.snapshot?.() ?? buildTrayPopoverSnapshot({}),
          act: (a) => trayPopoverController?.act?.(a) ?? { ok: false },
          layout: (p) => trayPopoverController?.layout?.(p),
        },
      }),
      ...createBotBusIpcRegistrations({ getClient: () => peerCoreClient }),
      ...createCoreBridgeIpcRegistrations({
        bridge: classicCoreBridge, trustedWindowRegistry, workspaceRoot, disableLocalSkill,
        skillSourceRoots, builtinMarketplaceCatalogRoot, getViewingBotId: () => lastViewedBotWorkspaceId,
      }),
      ...createDesktopIpcRegistrations({
        about: { openLink: (kind) => productLinkService.open(kind) },
        appshot: {
          capture: () => ({ ok: false, code: 'APPSHOT_RETIRED' }),
          getPermissionStatus: () => ({ status: 'retired', canCapture: false }),
          openScreenSettings: () => ({ ok: false, code: 'APPSHOT_RETIRED' }),
        },
        shortcuts: { ...shortcutService, setRecording: setShortcutRecording },
        bootstrap: {
          getBootstrap: async () => { const r = await classicCoreBridge.getBootstrap({ resourcesRoot, workspaceRoot }); if (r?.session) cachedSession = r.session; return r; },
          getSession: async () => { const s = await classicCoreBridge.getSession({ resourcesRoot, workspaceRoot }); if (s) cachedSession = s; return s; },
          listCapabilities: () => classicCoreBridge.listCapabilities({ resourcesRoot }),
          listProjects: () => classicCoreBridge.projectsList({ workspaceRoot: resourcesRoot }),
          getRuntimeProjection: () => classicCoreBridge.getRuntimeProjection({ resourcesRoot, workspaceRoot }),
        },
        updater: {
          getStatus: getUpdaterStatus, check: checkForUpdates, download: downloadUpdate, openReleasePage,
          install: () => quitAndInstall({ shutdown: (install) => { installingAppUpdate = true; return desktopLifecycleBinding?.shutdown({ resume: install }) ?? install(); } }),
          setChannel: async (pref) => {
            const channel = pref === 'beta' || pref === 'stable' || pref === 'auto' ? pref : 'auto';
            await classicCoreBridge.updateSettings({ updateChannel: channel });
            const status = setChannelPreference(channel);
            void checkForUpdates();
            return status;
          },
        },
      }),
      ...createSettingsIpcRegistrations({
        bridge: classicCoreBridge,
        hostMeta: { isDev, isPackaged, resourcesRoot, workspaceRoot, loadedEnvKeys },
        chooseExportDir: () => chooseDir(null, '选择导出目录', ['openDirectory', 'createDirectory']),
        chooseImportDir: () => chooseDir(null, '选择要导入的配置目录'),
        onLocaleUpdated: (sessionObj) => { if (sessionObj) cachedSession = sessionObj; rebuildAppMenu(); },
      }),
      ...createHostIpcRegistrations({
        os: {
          getStartupPermissions: () => buildStartupOsPermissionsPayload({
            app, resolveDragTarget, resolveDragIconDataUrl: fdaIcons.resolveDragIconDataUrl,
          }),
        },
        host: hostRestartApplicationService,
        shell: desktopEditorOpenHost,
      }),
      ...createBrowserIpcRegistrations({
        browser: {
          ...browserSubsystem.browserCoreApplicationService,
          preparePartition: browserSubsystem.preparePartition,
          control: (sender, payload) => browserSubsystem.embeddedBrowserHost.control(sender, payload),
        },
        fdaDrag: browserFdaDragApplicationService,
        panelReveal: browserSubsystem.browserPanelRevealCoordinator,
      }),
      ...createChatIpcRegistrations({
        chat: {
          send: handleChatSend,
          startTask: (payload, sender) => classicCoreBridge.chatStartTask(payload, sender),
          abort: (p) => chatStreamApplicationService.abort(p),
          reattach: (p) => chatStreamApplicationService.reattach(p),
          listActive: () => chatStreamApplicationService.listActive(),
          compact: (p) => classicCoreBridge.compact(p),
          getCompaction: (p) => classicCoreBridge.chatCompactionGet(p),
          contextRestored: (p) => classicCoreBridge.chatContextRestored(p),
        },
        goalRunner: {
          getState: ({ planId } = {}) => classicCoreBridge.getGoalRunnerState(planId),
          start: ({ planId, options } = {}) => classicCoreBridge.startGoalRunner(planId, options),
          pause: ({ planId, reason } = {}) => classicCoreBridge.pauseGoalRunner(planId, reason),
          resume: ({ planId, options } = {}) => classicCoreBridge.resumeGoalRunner(planId, options),
          clear: ({ planId, reason } = {}) => classicCoreBridge.clearGoalRunner(planId, reason),
        },
      }),
      ...createConversationSessionIpcRegistrations({
        conversationSession: {
          setActiveConversation: (payload = {}) => {
            activeConversationId = typeof payload?.conversationId === 'string' && payload.conversationId ? payload.conversationId : null;
            return classicCoreBridge.conversationSetActive(payload);
          },
        },
      }),
      ...createProviderSpendIpcRegistrations({ billingSync: providerBillingSync, readBudget: classicCoreBridge.getChannelBudget, saveBudget: classicCoreBridge.saveChannelBudget }),
      ...createWorkspaceIpcRegistrations({ workspace: workspaceApplicationService, searchFiles: fileAccessApplicationService.searchWorkspaceFiles }),
      ...createFileAccessIpcRegistrations({
        fileAccess: fileAccessApplicationService,
        requestDocumentPreview: (sender, payload) => (!sender || sender.isDestroyed?.()
          ? { ok: false, status: 'scope_denied' }
          : classicCoreBridge.fileRequestPreview({ ...(payload || {}), senderId: senderIdOf(sender), ...(viewingBotWorkspaceId ? { viewingWorkspaceId: viewingBotWorkspaceId } : {}) })),
      }),
      ...createResourceWindowIpcRegistrations({ resourceWindows: resourceWindowController }),
      ...createInteractiveResultsIpcRegistrations({ interactiveResults: interactiveResultsApplication }),
      ...createResourceEditIpcRegistrations(resourceEditBridge),
      ...createResourceFeedbackIpcRegistrations({ preparation: resourceFeedbackPreparation }),
      ...createBrowserWindowIpcRegistrations({ browserWindows: browserSubsystem.browserWindowController }),
      ...registerDesktopProjectAgent({
        validateDesignFeedback: browserSubsystem.embeddedBrowserHost.acceptsDesign, enabled: () => true, classicCoreBridge, dataHome,
        workspace: workspaceApplicationService, broadcast: broadcastToAllWindows, getSettings: () => settingsStore.getAll(),
        dialog, BrowserWindow, shell,
        onReady: (api) => { projectAgentDirectory = api; trayController?.refreshBadge(); },
        onViewing: (workspaceId) => {
          if (workspaceId !== viewingBotWorkspaceId) browserSubsystem.embeddedBrowserHost.invalidatePicks();
          viewingBotWorkspaceId = typeof workspaceId === 'string' && workspaceId ? workspaceId : null;
          if (viewingBotWorkspaceId) lastViewedBotWorkspaceId = viewingBotWorkspaceId;
        },
      }),
    ],
  });
}

async function startPeerCoreBridge() {
  const signedBundle = isPackaged && process.platform === 'darwin' ? signed.production(app.getVersion()) : null;
  const binaryPath = signedBundle ? undefined : resolvePeerCoreBinaryPath({
    resourcesPath: isPackaged ? process.resourcesPath : undefined,
    executablePath: app.getPath('exe'),
    repositoryRoot: isPackaged ? undefined : workspaceRoot,
    buildProfile: isPackaged ? 'release' : 'debug',
  });
  const notifyBotBus = (notice) => { const w = getPeerAgentMainWindow(); if (isWindowReadyForUi(w)) w.webContents.send('bot-bus:changed', notice); };
  const client = createPeerCoreClient({
    signedBundle,
    onBindingInvalid: () => { coreStartupBlock = { ok: false, code: 'BINDING_INVALID' }; broadcastToAllWindows('project-agent:changed', { workspaceIds: [] }); },
    onFrameWarning: diagnosticWriter(dataHome, 'core-frames.log'),
    binaryPath, dataHome, transport: isPeerCoreDaemonEnabled() ? 'daemon' : 'stdio', fallbackToStdio: true,
    expectedServerVersion: isPackaged ? app.getVersion() : null,
    clientInfo: { name: 'peer-desktop', version: app.getVersion() },
    externalCapabilities: collectDesktopExternalCapabilities(),
    onNotification: (method, params) => {
      classicCoreBridge.handleNotification(method, params);
      if ((method === 'lease.changed' || method === 'bus.event') && Number.isSafeInteger(params?.seq)) {
        notifyBotBus({ type: 'change', seq: params.seq, snapshot: method === 'lease.changed' || params.kind === 'mute_changed' });
      }
    },
    hostHandlers: classicCoreBridge.createHostHandlers(),
    embeddedBrowserHost: browserSubsystem.embeddedBrowserHost,
    onReady: () => { notifyBotBus({ type: 'ready' }); void classicCoreBridge.warmLlmProvidersCache().catch(() => {}); },
    onUnexpectedExit: (error) => { classicCoreBridge.handleUnexpectedExit(error); notifyBotBus({ type: 'disconnected' }); },
    logger: console,
  });
  peerCoreClient = client;
  try {
    const initialized = await client.start();
    await classicCoreBridge.warmSettingsCache();
    const warmedSession = await classicCoreBridge.getSession({ resourcesRoot, workspaceRoot }).catch(() => null);
    if (warmedSession && typeof warmedSession === 'object') cachedSession = warmedSession;
    setDockIcon(classicCoreBridge.getSettingsSyncMirror().appearance);
    await classicCoreBridge.setLocalAccessLevel(resolveLocalAccessLevel(classicCoreBridge.getCachedSettings()?.localAccessLevel));
    const botHostStatus = await syncProjectBotHostConfig(true);
    await classicCoreBridge.warmLlmProvidersCache().catch(() => {});
    void classicCoreBridge.warmConversationMetaCache();
    void projectAgentDirectory?.refreshBotCache?.();
    if (isPackaged && hasSingleInstanceLock) void classicCoreBridge.attestAutomationCutover({ source: 'desktop' }).catch(() => {});
    const botSummary = botHostStatus?.enabled === true ? `active(owned=${botHostStatus.ownedWorkspaces?.length ?? 0})` : 'dormant';
    console.info(`[peer-core] bridge ready (transport=${client.status().transport}, pid=${initialized.pid}, version=${initialized.server?.version ?? 'unknown'}, botHost=${botSummary})`);
    return {
      name: 'peer-core-bridge',
      dispose: async () => {
        if (peerCoreClient === client) peerCoreClient = null;
        await client.dispose(installingAppUpdate ? { shutdownDaemon: true, timeoutMs: 2_500 } : undefined);
      },
    };
  } catch (error) {
    if (peerCoreClient === client) peerCoreClient = null;
    await client.dispose().catch(() => {});
    if (signedBundle && error?.causeCode === 'BINDING_INVALID') coreStartupBlock = { ok: false, code: 'BINDING_INVALID' };
    else if (error?.data?.code === 'offline_cutover_required') coreStartupBlock = { ok: false, code: 'offline_cutover_required', userVersion: error.data.userVersion };
    throw error;
  }
}

const desktopCompositionRoot = hasSingleInstanceLock ? createDesktopCompositionRoot({
  logger: console,
  initialOwners: [
    { name: 'mcp-oauth-sessions', dispose: () => { void classicCoreBridge.cancelMcpOAuth().catch(() => {}); } },
    { name: 'browser-windows', dispose: () => browserSubsystem.browserWindowController?.dispose() },
    { name: 'resource-feedback-preparation', dispose: () => resourceFeedbackPreparation.dispose() },
    { name: 'resource-windows', dispose: () => resourceWindowController.dispose() },
    { name: 'catalog-ipc-main', dispose: () => ipcMain.dispose() },
    { name: 'project-agent', dispose: () => projectAgentDirectory?.dispose() },
    { name: 'trusted-window-registry', dispose: () => trustedWindowRegistry.dispose() },
    { name: 'full-disk-access-drag-float', dispose: () => fullDiskAccessDragFloatController.destroy() },
  ],
  phases: [
    {
      name: 'recovery-and-appearance',
      start: async () => {
        setDockIcon();
        await wait(0);
        const onNativeThemeUpdated = () => { const a = settingsStore.getAll().appearance; if (a?.mode === 'system') setDockIcon(a); };
        nativeTheme.on('updated', onNativeThemeUpdated);
        return { name: 'native-theme-listener', dispose: () => nativeTheme.removeListener('updated', onNativeThemeUpdated) };
      },
    },
    { name: 'peer-core-bridge', fatal: false, start: startPeerCoreBridge, onError: (e) => console.warn('[peer-core] startup failed:', e?.message || e) },
    { name: 'computer-use-hotkey', start: computerUseHotkey.start },
    { name: 'desktop-ipc', start: () => registerDesktopIpcHost() },
    {
      name: 'first-main-window',
      start: async () => {
        await wait(0);
        const mainWindow = createWindow();
        return { name: 'first-main-window', dispose: () => { if (!mainWindow.isDestroyed()) mainWindow.close(); } };
      },
    },
    {
      name: 'desktop-affordances',
      optional: true,
      start: async () => {
        await wait(0);
        try {
          const tray = createDesktopTraySubsystem({
            app, BrowserWindow, Menu, nativeImage, powerMonitor, screen, systemPreferences, Tray,
            isPackaged, workspaceRoot: workspaceRoot || path.join(__dirname, '../../..'), resourcesRoot: process.resourcesPath,
            preloadPath: path.join(__dirname, '../preload/preload.cjs'), rendererLocation: getTrustedRendererLocation(),
            trustedWindowRegistry, classicCoreBridge, getSettings: () => settingsStore.getAll(),
            getProjectAgentDirectory: () => projectAgentDirectory, showOrCreateMainWindow, openNotificationRoute,
          });
          trayController = tray.controller;
          trayPopoverController = tray.popover;
        } catch (err) { console.warn('[tray] init failed:', err); }
        try { initAutoUpdater({ getPreference: () => settingsStore.getAll().updateChannel, onEvent: (ev) => broadcastToAllWindows('updater:event', ev) }); }
        catch (err) { console.error('[updater] init failed:', err); }
        if (classicCoreBridge.isAvailable()) void classicCoreBridge.backfillLlmPricing().catch(() => {});
        return {
          name: 'desktop-affordances',
          dispose: () => { stopAutoUpdater(); trayController?.destroy?.(); trayController = null; trayPopoverController = null; },
        };
      },
    },
  ],
}) : null;

if (hasSingleInstanceLock) {
  app.on('second-instance', () => { showOrCreateMainWindow(); });
}

desktopLifecycleBinding = hasSingleInstanceLock ? bindDesktopAppLifecycle({
  app, root: desktopCompositionRoot, platform: process.platform,
  prepareQuit: () => closeMainWindowForQuit(getPeerAgentMainWindow()),
  logger: console,
  onActivate: () => showOrCreateMainWindow(),
  onFatalStartupError: (error) => console.error('[main] desktop composition startup failed:', error),
}) : null;
