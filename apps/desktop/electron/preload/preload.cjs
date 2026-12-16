const { contextBridge, ipcRenderer: electronIpcRenderer } = require('electron');

const channelOverrides = new Map(/* generated from electron/ipc/channels.mjs */ []);
const resolveChannel = (key) => channelOverrides.get(key) ?? key;
// Every exposed subscription wraps its callback, so even two registrations
// of the same renderer function have independent lifetimes.
const subscriptions = new Map();
const ipcRenderer = Object.freeze({
  invoke: (key, ...args) => electronIpcRenderer.invoke(resolveChannel(key), ...args),
  send: (key, ...args) => electronIpcRenderer.send(resolveChannel(key), ...args),
  sendSync: (key, ...args) => electronIpcRenderer.sendSync(resolveChannel(key), ...args),
  on: (key, listener) => {
    const channel = resolveChannel(key);
    let group = subscriptions.get(channel);
    if (!group) {
      const listeners = new Set();
      // Match EventEmitter snapshot semantics during reentrant subscriptions.
      const dispatch = (...args) => {
        for (const receive of [...listeners]) receive(...args);
      };
      electronIpcRenderer.on(channel, dispatch);
      group = { listeners, dispatch };
      subscriptions.set(channel, group);
    }
    group.listeners.add(listener);
  },
  removeListener: (key, listener) => {
    const channel = resolveChannel(key);
    const group = subscriptions.get(channel);
    if (!group?.listeners.delete(listener) || group.listeners.size) return;
    electronIpcRenderer.removeListener(channel, group.dispatch);
    subscriptions.delete(channel);
  },
});

// Only a trusted activation on the matching control can mint or approve a preview.
let previewActivation;
function capturePreviewActivation(event) {
  if (!event.isTrusted || event.type === 'keydown' && (event.repeat || !['Enter', ' '].includes(event.key))) return;
  const target = event.composedPath().find(node => node.hasAttribute?.('data-document-preview-open')
    || node.hasAttribute?.('data-document-preview-confirm'));
  if (!target) return;
  previewActivation = { event, path: target.getAttribute('data-document-preview-open'),
    challenge: target.getAttribute('data-document-preview-confirm') };
}
globalThis.addEventListener?.('click', capturePreviewActivation, true);
globalThis.addEventListener?.('keydown', capturePreviewActivation, true);

function readInitialSettings() {
  // Electron can preload the initial empty document before loadURL/loadFile.
  // It has no trusted location yet; do not issue a privileged sync request.
  const href = globalThis.location?.href;
  if (!href || href === 'about:blank') return {};
  try {
    const result = ipcRenderer.sendSync('settings:get-sync');
    if (result && typeof result === 'object' && !Array.isArray(result)) return result;
  } catch {
    /* main 未就绪/异常 → 空对象，renderer 落默认 */
  }
  return {};
}

contextBridge.exposeInMainWorld('peerAgent', {
  resourceEdits: Object.freeze({
    onChanged: listener => {
      const handler = (_event, notice) => listener(notice);
      ipcRenderer.on('resource-edit:changed', handler);
      return () => ipcRenderer.removeListener('resource-edit:changed', handler);
    },
    open: request => ipcRenderer.invoke('resource-edit:open', request),
    resume: request => ipcRenderer.invoke('resource-edit:resume', request),
    cancelOpen: requestId => ipcRenderer.invoke('resource-edit:cancel-open', requestId),
    read: handle => ipcRenderer.invoke('resource-edit:read', handle),
    acquire: request => ipcRenderer.invoke('resource-edit:acquire', request),
    save: request => ipcRenderer.invoke('resource-edit:save', request),
    discard: request => ipcRenderer.invoke('resource-edit:discard', request),
    close: handle => ipcRenderer.invoke('resource-edit:close', handle),
    list: request => ipcRenderer.invoke('resource-edit:list', request),
    history: request => ipcRenderer.invoke('resource-edit:history', request),
    readSnapshot: request => ipcRenderer.invoke('resource-edit:snapshot', request),
    cleanup: request => ipcRenderer.invoke('resource-edit:cleanup', request),
    archive: request => ipcRenderer.invoke('resource-edit:archive', request),
    clearDelivery: request => ipcRenderer.invoke('resource-edit:clear-delivery', request),
    submit: request => ipcRenderer.invoke('resource-edit:submit', request),
    continueSubmission: request => ipcRenderer.invoke('resource-edit:continue-submission', request),
    operationStatus: request => ipcRenderer.invoke('resource-edit:operation-status', request),
    reconcileSubmission: request => ipcRenderer.invoke('resource-edit:reconcile-submission', request),
    cancelSubmission: request => ipcRenderer.invoke('resource-edit:cancel-submission', request),
    decideSubmissionPermission: request => ipcRenderer.invoke('resource-edit:decide-submission-permission', request),
    readExecution: request => ipcRenderer.invoke('resource-edit:execution', request),
    readSubmission: request => ipcRenderer.invoke('resource-edit:submission', request),
  }),
  browserWindowCopy: request => ipcRenderer.invoke('browser-window:copy', request),
  browserWindowAcknowledgeReturn: request => ipcRenderer.invoke('browser-window:return-ack', request),
  onBrowserWindowReturn: listener => {
    const handler = (_event, request) => listener(request);
    ipcRenderer.on('browser-window:return-target', handler);
    return () => ipcRenderer.removeListener('browser-window:return-target', handler);
  },
  claimResourceFeedbackPreparation: request => ipcRenderer.invoke('resource-feedback:claim', request),
  acknowledgeResourceFeedbackPreparation: request => ipcRenderer.invoke('resource-feedback:ack', request),
  onBrowserResourceFeedbackNotice: listener => {
    const handler = (_event, notice) => listener(notice);
    ipcRenderer.on('resource-feedback:notice', handler);
    return () => ipcRenderer.removeListener('resource-feedback:notice', handler);
  },
  onResourceFeedbackPreparation: listener => {
    const handler = (_event, request) => listener(request);
    ipcRenderer.on('resource-feedback:prepare', handler);
    return () => ipcRenderer.removeListener('resource-feedback:prepare', handler);
  },
  resourceWindowOpen: request => ipcRenderer.invoke('resource-window:open', request),
  interactiveResults: Object.freeze({
    open: request => ipcRenderer.invoke('interactive-results:open', request),
    cancelOpen: request => ipcRenderer.invoke('interactive-results:cancel-open', request),
    readState: request => ipcRenderer.invoke('interactive-results:read-state', request),
    readVersions: request => ipcRenderer.invoke('interactive-results:read-versions', request),
    openVersion: request => ipcRenderer.invoke('interactive-results:open-version', request),
    acquire: request => ipcRenderer.invoke('interactive-results:acquire', request),
    save: request => ipcRenderer.invoke('interactive-results:save', request),
    release: request => ipcRenderer.invoke('interactive-results:release', request),
    prepareFollowup: request => ipcRenderer.invoke('interactive-results:prepare-followup', request),
    prepareDraft: request => ipcRenderer.invoke('interactive-results:prepare-draft', request),
  }),
  resourcePresentation: Object.freeze({
    readLayout: request => ipcRenderer.invoke('resource-presentation:read-layout', request),
    writeLayout: request => ipcRenderer.invoke('resource-presentation:write-layout', request),
  }),
  resourceWindowHistory: request => ipcRenderer.invoke('resource-window:history', request),
  resourceWindowRestore: request => ipcRenderer.invoke('resource-window:restore', request),
  resourceWindowForget: request => ipcRenderer.invoke('resource-window:forget', request),
  resourceWindowAcknowledgeReturn: request => ipcRenderer.invoke('resource-window:return-ack', request),
  onResourceWindowReturn: listener => {
    const handler = (_event, context) => listener(context);
    ipcRenderer.on('resource-window:return-target', handler);
    return () => ipcRenderer.removeListener('resource-window:return-target', handler);
  },
  initialSettings: readInitialSettings(),
  getSettings: () => ipcRenderer.invoke('settings:get'),
  updateSettings: (partial) => ipcRenderer.invoke('settings:update', partial),
  // Remote access (ADR 75 M1). Each returns { ok, status } or { ok:false, error }.
  getRemoteAccess: () => ipcRenderer.invoke('remote-access:status'),
  updateRemoteAccess: (patch) => ipcRenderer.invoke('remote-access:update', patch),
  applyRemoteAccess: () => ipcRenderer.invoke('remote-access:apply'),
  onAppearanceChanged: (listener) => {
    const handler = (_event, appearance) => listener(appearance);
    ipcRenderer.on('appearance:changed', handler);
    return () => ipcRenderer.removeListener('appearance:changed', handler);
  },
  getShortcutStatus: () => ipcRenderer.invoke('shortcuts:status'),
  updateShortcut: (action, accelerator) => ipcRenderer.invoke('shortcuts:update', action, accelerator),
  setShortcutRecording: (active) => ipcRenderer.invoke('shortcuts:recording', active),
  resetShortcut: (action) => ipcRenderer.invoke('shortcuts:reset', action),
  onShortcutsChanged: (fn) => {
    const handler = (_event, value) => fn(value);
    ipcRenderer.on('shortcuts:changed', handler);
    return () => ipcRenderer.removeListener('shortcuts:changed', handler);
  },
  onShortcutAction: (fn) => {
    const handler = (_event, action) => fn(action);
    ipcRenderer.on('shortcuts:action', handler);
    return () => ipcRenderer.removeListener('shortcuts:action', handler);
  },
  // Appshots（P0a：用户手势捕获前台窗口，ADR 59）
  appshotCapture: () => ipcRenderer.invoke('appshot:capture'),
  appshotPermissionStatus: () => ipcRenderer.invoke('appshot:permission-status'),
  appshotOpenScreenSettings: () => ipcRenderer.invoke('appshot:open-screen-settings'),
  getDeveloperSettings: () => ipcRenderer.invoke('developer-settings:get'),
  updateDeveloperSettings: (partial) => ipcRenderer.invoke('developer-settings:update', partial),
  resetDeveloperSettings: () => ipcRenderer.invoke('developer-settings:reset'),
  getDeveloperDiagnostics: () => ipcRenderer.invoke('developer-settings:diagnostics'),
  exportConfig: () => ipcRenderer.invoke('settings:export'),
  importConfig: () => ipcRenderer.invoke('settings:import'),
  getBootstrap: () => ipcRenderer.invoke('bootstrap:get'),
  getClientSession: () => ipcRenderer.invoke('session:get'),
  listCapabilities: () => ipcRenderer.invoke('capabilities:list'),
  listProjects: () => ipcRenderer.invoke('projects:list'),
  getRuntimeProjection: () => ipcRenderer.invoke('runtime-projection:get'),
  setLocale: (locale) => ipcRenderer.invoke('locale:set', { locale }),
  approveLocalAction: (toolCallId, options) => ipcRenderer.invoke('permission:approve', { toolCallId, ...(options || {}) }),
  denyLocalAction: (toolCallId) => ipcRenderer.invoke('permission:deny', { toolCallId }),
  executeClientToolCall: (call, grant) => ipcRenderer.invoke('client-tool:execute', { call, grant }),
  openPath: (absPath, workspaceRoot, options) =>
    ipcRenderer.invoke('shell:open-path', { absPath, workspaceRoot, ...(options || {}) }),
  listEditors: () => ipcRenderer.invoke('shell:editors:list'),
  setDefaultEditor: (editorId) => ipcRenderer.invoke('shell:editors:set-default', { editorId }),
  gitDiff: (absPath, workspaceRoot, relPath, documentReference, comparison, previewToken) => ipcRenderer.invoke('git:diff', { absPath, workspaceRoot, relPath, ...(previewToken ? { previewToken } : {}), ...(documentReference ? { documentReference } : {}), ...(comparison ? { comparison } : {}) }),
  gitDiffRange: (params) => ipcRenderer.invoke('git:diff-range', params),
  gitListBranches: (params) => ipcRenderer.invoke('git:list-branches', params),
  gitCreateBranch: (params) => ipcRenderer.invoke('git:create-branch', params),
  fileExists: (absPath, workspaceRoot, relPath) => ipcRenderer.invoke('fs:exists', { absPath, workspaceRoot, relPath }),
  requestDocumentPreview: (request) => {
    const activation = previewActivation;
    const matches = request?.challenge === undefined
      ? activation?.path && activation.path === request?.reference?.path
      : activation?.challenge && activation.challenge === request.challenge;
    if (!matches || activation.event.eventPhase === 0 || !globalThis.navigator?.userActivation?.isActive) {
      return Promise.resolve({ ok: false, status: 'scope_denied' });
    }
    previewActivation = undefined;
    return ipcRenderer.invoke('file:request-preview', request);
  },
  readFile: (absPath, workspaceRoot, relPath, documentReference, previewToken) => ipcRenderer.invoke('file:read', { absPath, workspaceRoot, relPath, ...(previewToken ? { previewToken } : {}), ...(documentReference ? { documentReference } : {}) }),
  readImageDataUrl: (absPath, workspaceRoot, relPath, documentReference, previewToken) => ipcRenderer.invoke('file:read-image-data-url', { absPath, workspaceRoot, relPath, ...(previewToken ? { previewToken } : {}), ...(documentReference ? { documentReference } : {}) }),
  writeFile: (absPath, workspaceRoot, relPath, content) => ipcRenderer.invoke('file:write', { absPath, workspaceRoot, relPath, content }),
  mkdir: (absPath, workspaceRoot, relPath) => ipcRenderer.invoke('fs:mkdir', { absPath, workspaceRoot, relPath }),
  readDir: (absPath, workspaceRoot, relPath, documentReference) => ipcRenderer.invoke('fs:read-dir', { absPath, workspaceRoot, relPath, ...(documentReference ? { documentReference } : {}) }),
  searchWorkspaceFiles: (workspacePath, query, limit, documentReference) => ipcRenderer.invoke('workspace:search-files', { workspacePath, query, limit, documentReference }),
  /** 同步 Workbench 文件树要监听的目录集合（根 + 已展开）；传空数组清空。 */
  watchDirs: (paths, workspaceRoot) => ipcRenderer.invoke('fs:watch-dirs', { paths, workspaceRoot }),
  /** 订阅目录变更；返回 unsubscribe。payload: { dirPath } */
  onFsDirChanged: (callback) => {
    if (typeof callback !== 'function') return () => {};
    const handler = (_event, payload) => callback(payload);
    ipcRenderer.on('fs:dir-changed', handler);
    return () => ipcRenderer.removeListener('fs:dir-changed', handler);
  },
  // 会话级内嵌浏览器标签控制句柄注册（见 ADR 40 / 46）。
  registerBrowserWebContents: (registration) =>
    ipcRenderer.invoke('browser:register-webcontents', registration),
  prepareBrowserPartition: conversationId => ipcRenderer.invoke('browser:prepare-partition', { conversationId }),
  browserControl: payload => ipcRenderer.invoke('browser:control', payload),
  onBrowserControlState: listener => {
    const handler = (_event, payload) => listener(payload);
    ipcRenderer.on('browser:control-state', handler);
    return () => ipcRenderer.removeListener('browser:control-state', handler);
  },
  onBrowserPanelRevealRequest: (listener) => {
    const handler = (_event, request) => listener(request);
    ipcRenderer.on('browser:panel-reveal-request', handler);
    return () => ipcRenderer.removeListener('browser:panel-reveal-request', handler);
  },
  acknowledgeBrowserPanelReveal: (payload) =>
    ipcRenderer.invoke('browser:panel-reveal-ack', payload),
  unregisterBrowserWebContents: (registration) =>
    ipcRenderer.invoke('browser:unregister-webcontents', registration),
  /** 清除当前 origin 的站点 Cookie/存储（peer-browser 分区）；不触碰密码库。 */
  clearBrowserSiteData: (url) => ipcRenderer.invoke('browser:clear-site-data', { url }),
  /** 截取指定 webContents 页面并保存 PNG；savePath 可选。 */
  captureBrowserPage: (webContentsId, savePath) =>
    ipcRenderer.invoke('browser:capture-page', { webContentsId, savePath }),
  /** 用系统默认浏览器打开当前 http(s) 页面。 */
  openBrowserExternal: (url) => ipcRenderer.invoke('browser:open-external', { url }),
  /** 列出可导入会话的浏览器 Profile（无 Cookie value）。 */
  listBrowserSessionSources: () => ipcRenderer.invoke('browser:list-session-sources'),
  /** Agent 启动必需的 macOS 系统权限自检（不绑 Chrome 导入）。 */
  getStartupOsPermissions: () => ipcRenderer.invoke('os:startup-permissions'),
  /** 导入前权限/环境自检。 */
  getBrowserSessionImportPreflight: () => ipcRenderer.invoke('browser:session-import-preflight'),
  /** 打开 macOS 完全磁盘访问权限设置。 */
  openFullDiskAccessSettings: (payload) => ipcRenderer.invoke('browser:open-full-disk-access-settings', payload || {}),
  /** 获取可拖到“完全磁盘访问”列表的 App 路径与图标。 */
  getAppDragTarget: () => ipcRenderer.invoke('browser:get-app-drag-target'),
  /**
   * 开始把 App 拖到系统设置（完全磁盘访问列表）。
   * 必须在 renderer 的 dragstart 事件中同步调用。
   */
  startAppDrag: (payload) => ipcRenderer.sendSync('browser:start-app-drag', payload || {}),
  /** 关闭 FDA 拖拽浮窗（设置下方的 always-on-top LOGO 条）。 */
  hideFdaDragFloat: () => ipcRenderer.sendSync('browser:hide-fda-drag-float-sync'),
  setFdaDragFloatDragging: (dragging) => ipcRenderer.send('browser:fda-drag-float-dragging', { dragging: Boolean(dragging) }),
  /** 扫描 Profile 站点聚合（无 Cookie value）。 */
  listBrowserSessionSites: (profileId) =>
    ipcRenderer.invoke('browser:list-session-sites', { profileId }),
  /**
   * 导入选定站点 Cookie 到 当前已登记的浏览会话分区。
   * 仅 Cookie，不导入密码。
   */
  importBrowserSiteSession: (payload) =>
    ipcRenderer.invoke('browser:import-site-session', payload),
  /** Password manager Phase 1：列表仅 meta，无 password 明文。 */
  listPasswordVaultEntries: (origin) =>
    ipcRenderer.invoke('password-vault:list', { origin }),
  upsertPasswordVaultEntry: (payload) =>
    ipcRenderer.invoke('password-vault:upsert', payload),
  deletePasswordVaultEntry: (id) =>
    ipcRenderer.invoke('password-vault:delete', { id }),
  revealPasswordVaultEntry: (id) =>
    ipcRenderer.invoke('password-vault:reveal', { id }),
  fillPasswordVaultEntry: (payload) =>
    ipcRenderer.invoke('password-vault:fill', payload),
  listShellTasks: () => ipcRenderer.invoke('shell:tasks:list'),
  stopActiveShellTask: () => ipcRenderer.invoke('shell:tasks:stop-active'),
  stopShellTask: (taskId) => ipcRenderer.invoke('shell:tasks:stop', { taskId }),
  listShellPermissionRules: () => ipcRenderer.invoke('shell:permissions:list'),
  addShellPermissionRule: (rule) => ipcRenderer.invoke('shell:permissions:add', rule),
  listSkillInstallTargets: () => ipcRenderer.invoke('skills:list-install-targets'),
  listSkills: (workspacePaths) => ipcRenderer.invoke('skills:list', { workspacePaths }),
  saveSkillFromPrompt: (request) => ipcRenderer.invoke('skills:save-from-prompt', request),
  getSkillDetail: (skillId, workspacePath) => ipcRenderer.invoke('skills:get-detail', { skillId, workspacePath }),
  refreshSkills: (workspacePaths) => ipcRenderer.invoke('skills:refresh', { workspacePaths }),
  uploadSkill: (zipBase64) => ipcRenderer.invoke('skills:upload', { zipBase64 }),
  enableSkill: (skillId, workspacePath) => ipcRenderer.invoke('skills:enable', { skillId, workspacePath }),
  disableSkill: (skillId, workspacePath) => ipcRenderer.invoke('skills:disable', { skillId, workspacePath }),
  listAvailableSkills: () => ipcRenderer.invoke('skills:list-available'),
  linkSkill: (skillId) => ipcRenderer.invoke('skills:link', { skillId }),
  unlinkSkill: (skillId) => ipcRenderer.invoke('skills:unlink', { skillId }),
  uninstallSkill: (skillId, workspacePath) => ipcRenderer.invoke('skills:uninstall', { skillId, workspacePath }),
  listMarketplaceSkills: () => ipcRenderer.invoke('skills:marketplace:list'),
  getMarketplaceSkillDetail: (catalogId) => ipcRenderer.invoke('skills:marketplace:get-detail', { catalogId }),
  installMarketplaceSkill: (catalogId) => ipcRenderer.invoke('skills:marketplace:install', { catalogId }),
  querySkillHubSkills: (query) => ipcRenderer.invoke('skills:skillhub:query', query || {}),
  getSkillHubSkillDetail: (identity) => ipcRenderer.invoke('skills:skillhub:get-detail', identity || {}),
  getSkillHubSyncStatus: () => ipcRenderer.invoke('skills:skillhub:get-status'),
  syncSkillHubSkills: (options) => ipcRenderer.invoke('skills:skillhub:sync', options || {}),
  installSkillHubSkill: (identity) => ipcRenderer.invoke('skills:skillhub:install', identity || {}),
  listSkillHubCategories: () => ipcRenderer.invoke('skills:skillhub:list-categories'),
  queryQoderSkills: (query) => ipcRenderer.invoke('skills:qoder:query', query || {}),
  getQoderSkillDetail: (identity) => ipcRenderer.invoke('skills:qoder:get-detail', identity || {}),
  installQoderSkill: (identity) => ipcRenderer.invoke('skills:qoder:install', identity || {}),
  listQoderTaxonomies: () => ipcRenderer.invoke('skills:qoder:list-taxonomies'),
  workspaceList: () => ipcRenderer.invoke('workspace:list'),
  computerUseHotkeyStatus: () => ipcRenderer.invoke('computer-use:hotkey:status'),
  sandboxStatus: () => ipcRenderer.invoke('sandbox:status'),
  sandboxHooksList: () => ipcRenderer.invoke('sandbox:hooks:list'),
  computerUse: {
    policy: {
      get: () => ipcRenderer.invoke('computer-use:policy:get'),
      update: request => ipcRenderer.invoke('computer-use:policy:update', request),
    },
    preflight: () => ipcRenderer.invoke('computer-use:preflight'),
    emergencyStop: () => ipcRenderer.invoke('computer-use:emergency-stop'),
    action: {
      execute: request => ipcRenderer.invoke('computer-use:action:execute', request),
    },
  },
  botBus: {
    list: () => ipcRenderer.invoke('bot-bus:list'),
    forceRelease: (input) => ipcRenderer.invoke('bot-bus:force-release', input),
    setMute: (input) => ipcRenderer.invoke('bot-bus:set-mute', input),
    trace: (input) => ipcRenderer.invoke('bot-bus:trace', input),
    message: (input) => ipcRenderer.invoke('bot-bus:message', input),
    delivery: (input) => ipcRenderer.invoke('bot-bus:delivery', input),
    onChange: (callback) => {
      const listener = (_event, notice) => callback(notice);
      ipcRenderer.on('bot-bus:changed', listener);
      return () => ipcRenderer.removeListener('bot-bus:changed', listener);
    },
  },
  projectAgentListAttention: (params) => ipcRenderer.invoke('project-agent:list-attention', params),
  projectAgentList: (params) => ipcRenderer.invoke('project-agent:list', params),
  projectAgentGet: (params) => ipcRenderer.invoke('project-agent:get', params),
  projectAgentReadAccessPolicy: (params) => ipcRenderer.invoke('project-agent:read-access-policy', params),
  projectAgentUpdateAccessPolicy: (params) => ipcRenderer.invoke('project-agent:update-access-policy', params),
  projectAgentReadAvatar: (params) => ipcRenderer.invoke('project-agent:read-avatar', params),
  projectAgentNewConversation: (payload) => ipcRenderer.invoke('project-agent:new-conversation', payload),
  projectAgentCreateDirectConversation: (payload) => ipcRenderer.invoke('project-agent:new-conversation', { ...payload, separateThread: true }),
  projectAgentSetConversationRuntime: (payload) => ipcRenderer.invoke('project-agent:set-conversation-runtime', payload),
  projectConversationHandoffPreview: (payload) => ipcRenderer.invoke('project-agent:conversation-handoff-preview', payload),
  projectConversationHandoffCommit: (payload) => ipcRenderer.invoke('project-agent:conversation-handoff-commit', payload),
  projectAgentEnsureGlobal: () => ipcRenderer.invoke('project-agent:ensure-global'),
  projectAgentGlobalPreferencesGet: () => ipcRenderer.invoke('project-agent:global-preferences-get'),
  projectAgentGlobalPreferencesUpdate: (params) => ipcRenderer.invoke('project-agent:global-preferences-update', params),
  resolveChromeEndpoint: mode => ipcRenderer.invoke('project-agent:resolve-chrome-endpoint', mode),
  preparePageCanvas: params => ipcRenderer.invoke('project-agent:prepare-page-canvas', params),
  readInlineCanvas: params => ipcRenderer.invoke('project-agent:read-inline-canvas', params),
  projectAgentWorkspaceRequest: (method, params) => ipcRenderer.invoke('project-agent:persistent-workspace', { method, params }),
  onProjectAgentGroupChatChanged: (callback) => {
    const listener = (_event, update) => callback(update);
    ipcRenderer.on('project-agent:group-chat-changed', listener);
    return () => ipcRenderer.removeListener('project-agent:group-chat-changed', listener);
  },
  onProjectAgentRoutineChanged: (callback) => {
    const listener = (_event, update) => callback(update);
    ipcRenderer.on('project-agent:routine-changed', listener);
    return () => ipcRenderer.removeListener('project-agent:routine-changed', listener);
  },
  onProjectAgentPresenceChanged: (callback) => {
    const listener = (_event, update) => callback(update);
    ipcRenderer.on('project-agent:presence-changed', listener);
    return () => ipcRenderer.removeListener('project-agent:presence-changed', listener);
  },
  onProjectAgentVaultChanged: (callback) => {
    const listener = (_event, update) => callback(update);
    ipcRenderer.on('project-agent:vault-changed', listener);
    return () => ipcRenderer.removeListener('project-agent:vault-changed', listener);
  },
  onProjectAgentPageUpdated: (callback) => {
    const listener = (_event, update) => callback(update);
    ipcRenderer.on('project-agent:page-updated', listener);
    return () => ipcRenderer.removeListener('project-agent:page-updated', listener);
  },
  projectAgentBotTeamsGet: () => ipcRenderer.invoke('project-agent:bot-teams-get'),
  projectAgentBotTeamsUpdate: (params) => ipcRenderer.invoke('project-agent:bot-teams-update', params),
  onProjectAgentBotTeamsChanged: (callback) => {
    const listener = (_event, teams) => callback(teams);
    ipcRenderer.on('project-agent:bot-teams-changed', listener);
    return () => ipcRenderer.removeListener('project-agent:bot-teams-changed', listener);
  },
  onProjectAgentGlobalPreferencesChanged: (callback) => {
    const listener = (_event, snapshot) => callback(snapshot);
    ipcRenderer.on('project-agent:global-preferences-changed', listener);
    return () => ipcRenderer.removeListener('project-agent:global-preferences-changed', listener);
  },
  projectAgentCreate: (params) => ipcRenderer.invoke('project-agent:create', params),
  projectAgentUpdateProfile: (params) => ipcRenderer.invoke('project-agent:update-profile', params),
  projectAgentRebindFolder: (params) => ipcRenderer.invoke('project-agent:rebind-folder', params),
  projectAgentDelete: (params) => ipcRenderer.invoke('project-agent:delete', params),
  /** @param {import("@peer-agent/protocol").HandoffCardRequest} params */
  projectAgentActHandoffCard: (params) => ipcRenderer.invoke('project-agent:act-handoff-card', params),
  projectAgentSubmitInput: (params) => ipcRenderer.invoke('project-agent:submit-input', params),
  inputPredictionRequest: params => ipcRenderer.invoke('input-prediction:request', params),
  inputPredictionCancel: params => ipcRenderer.invoke('input-prediction:cancel', params),
  inputPredictionValidate: params => ipcRenderer.invoke('input-prediction:validate', params),
  inputPredictionStatus: () => ipcRenderer.invoke('input-prediction:status'),
  projectAgentReadInputDraft: (params) => ipcRenderer.invoke('project-agent:read-input-draft', params),
  projectAgentWriteInputDraft: (params) => ipcRenderer.invoke('project-agent:write-input-draft', params),
  projectMatter: (params) => ipcRenderer.invoke('project-agent:matter', params),
  projectAgentReadProjectionV1: params => ipcRenderer.invoke('project-agent:read-projection-v1', params),
  projectAgentRetryAttempt: params => ipcRenderer.invoke('project-agent:retry-attempt', params),
  projectAgentReopenFinalization: params => ipcRenderer.invoke('project-agent:reopen-finalization', params),
  projectAgentAnswerDecisionGate: params => ipcRenderer.invoke('project-agent:answer-decision-gate', params),
  projectAgentReconcileEffectUnknown: params => ipcRenderer.invoke('project-agent:reconcile-effect-unknown', params),
  projectAgentResolveLegacyDeepLink: params => ipcRenderer.invoke('project-agent:resolve-legacy-deep-link', params),
  projectAgentReadArchivedMatter: params => ipcRenderer.invoke('project-agent:read-archived-matter', params),
  projectAgentReadConversation: (params) => ipcRenderer.invoke('project-agent:read-conversation', params),
  projectBotReadQuietItemDetail: (params) => ipcRenderer.invoke('project-agent:read-quiet-item-detail', params),
  projectAgentReadInputImage: (params) => ipcRenderer.invoke('project-agent:read-input-image', params),
  projectAgentReadEvidence: (params) => ipcRenderer.invoke('project-agent:read-evidence', params),
  projectAgentReadGitStatus: (params) => ipcRenderer.invoke('project-agent:read-git-status', params),
  projectAgentGitOverview: (params) => ipcRenderer.invoke('project-agent:git-overview', params),
  projectAgentGitBranches: (params) => ipcRenderer.invoke('project-agent:git-branches', params),
  projectAgentGitSwitchBranch: (params) => ipcRenderer.invoke('project-agent:git-switch-branch', params),
  projectAgentGitCreateBranch: (params) => ipcRenderer.invoke('project-agent:git-create-branch', params),
  projectAgentGitSetDefaultBase: (params) => ipcRenderer.invoke('project-agent:git-set-default-base', params),
  projectAgentListSessions: (params) => ipcRenderer.invoke('project-agent:list-sessions', params),
  projectAgentGetSession: (params) => ipcRenderer.invoke('project-agent:get-session', params),
  projectAgentReadCoordinationLog: (params) => ipcRenderer.invoke('project-agent:read-coordination-log', params),
  projectAgentSubmitCoordinationDecision: (params) => ipcRenderer.invoke('project-agent:submit-coordination-decision', params),
  projectAgentCancelSession: (params) => ipcRenderer.invoke('project-agent:cancel-session', params),
  projectAgentListObligationGrants: (params) => ipcRenderer.invoke('project-agent:list-obligation-grants', params),
  projectAgentDecideObligation: (params) => ipcRenderer.invoke('project-agent:decide-obligation', params),
  projectAgentRequestClaimClosure: (params) => ipcRenderer.invoke('project-agent:request-claim-closure', params),
  projectAgentReadUnknownOutcomePolicy: (params) => ipcRenderer.invoke('project-agent:read-unknown-outcome-policy', params),
  projectAgentSetUnknownOutcomePolicy: (params) => ipcRenderer.invoke('project-agent:set-unknown-outcome-policy', params),
  projectAgentResumeSession: (params) => ipcRenderer.invoke('project-agent:resume-session', params),
  projectAgentVerifySession: (params) => ipcRenderer.invoke('project-agent:verify-session', params),
  projectAgentListApprovals: (params) => ipcRenderer.invoke('project-agent:list-approvals', params),
  projectAgentDecideApproval: (params) => ipcRenderer.invoke('project-agent:decide-approval', params),
  projectAgentMarkRead: (params) => ipcRenderer.invoke('project-agent:mark-read', params),
  projectAgentSearch: (params) => ipcRenderer.invoke('project-agent:search', params),
  projectAgentListHistory: (params) => ipcRenderer.invoke('project-agent:list-history', params),
  projectAgentContinueHistory: (params) => ipcRenderer.invoke('project-agent:continue-history', params),
  projectAgentStartFamiliarize: (params) => ipcRenderer.invoke('project-agent:start-familiarize', params),
  projectAgentConfirmResult: (params) => ipcRenderer.invoke('project-agent:confirm-result', params),
  projectAgentAcceptReadme: (params) => ipcRenderer.invoke('project-agent:accept-readme', params),
  projectAgentTakeoverHost: (params) => ipcRenderer.invoke('project-agent:takeover-host', params),
  projectAgentRecovery: (params) => ipcRenderer.invoke('project-agent:recovery', params),
  projectAgentRetry: (params) => ipcRenderer.invoke('project-agent:retry', params),
  projectAgentStopResponse: (params) => ipcRenderer.invoke('project-agent:stop-response', params),
  projectAgentDiagnostics: (params) => ipcRenderer.invoke('project-agent:diagnostics', params),
  projectObjectivesList: (params) => ipcRenderer.invoke('project-objectives:list', params),
  projectObjectivesUpdate: (params) => ipcRenderer.invoke('project-objectives:update', params),
  projectObjectivesPause: (params) => ipcRenderer.invoke('project-objectives:pause', params),
  projectObjectivesResume: (params) => ipcRenderer.invoke('project-objectives:resume', params),
  projectObjectivesDelete: (params) => ipcRenderer.invoke('project-objectives:delete', params),
  projectMemoryPolicy: (params) => ipcRenderer.invoke('project-memory:policy', params),
  projectMemoryList: (params) => ipcRenderer.invoke('project-memory:list', params),
  projectMemoryPin: (params) => ipcRenderer.invoke('project-memory:pin', params),
  projectMemoryCandidatesList: (params) => ipcRenderer.invoke('project-memory:candidates-list', params),
  projectMemoryCandidatesResolve: (params) => ipcRenderer.invoke('project-memory:candidates-resolve', params),
  projectMemoryProposeUndo: (params) => ipcRenderer.invoke('project-memory:propose-undo', params),
  projectMemoryProposeRescope: (params) => ipcRenderer.invoke('project-memory:propose-rescope', params),
  projectMemoryLearnedReceipt: (params) => ipcRenderer.invoke('project-memory:learned-receipt', params),
  projectMemoryForget: (params) => ipcRenderer.invoke('project-memory:forget', params),
  projectMemoryPurge: (params) => ipcRenderer.invoke('project-memory:purge', params),
  projectMemoryConsolidate: (params) => ipcRenderer.invoke('project-memory:consolidate', params),
  projectMemoryRestore: (params) => ipcRenderer.invoke('project-memory:restore', params),
  projectMemoryEdit: (params) => ipcRenderer.invoke('project-memory:edit', params),
  projectMemoryExport: (params) => ipcRenderer.invoke('project-memory:export', params),
  projectMemorySetSwitches: (params) => ipcRenderer.invoke('project-memory:set-switches', params),
  onProjectAgentChanged: (listener) => {
    const handler = (_event, payload) => listener(payload);
    ipcRenderer.on('project-agent:changed', handler);
    return () => ipcRenderer.removeListener('project-agent:changed', handler);
  },
  onProjectAgentObligationGrants: (listener) => {
    const handler = (_event, payload) => listener(payload);
    ipcRenderer.on('project-agent:obligation-grants', handler);
    return () => ipcRenderer.removeListener('project-agent:obligation-grants', handler);
  },
  onProjectMatterChanged: (listener) => {
    const handler = (_event, value) => listener(value);
    ipcRenderer.on('project-agent:matter-changed', handler);
    return () => ipcRenderer.removeListener('project-agent:matter-changed', handler);
  },
  onProjectAgentConversationChanged: (listener) => {
    const handler = (_event, payload) => listener(payload);
    ipcRenderer.on('project-agent:conversation-changed', handler);
    return () => ipcRenderer.removeListener('project-agent:conversation-changed', handler);
  },
  onProjectAgentActivity: (listener) => {
    const handler = (_event, payload) => listener(payload);
    ipcRenderer.on('project-agent:activity', handler);
    return () => ipcRenderer.removeListener('project-agent:activity', handler);
  },
  workspaceEnsureDefault: () => ipcRenderer.invoke('workspace:ensure-default'),
  workspacePreviewDefault: () => ipcRenderer.invoke('workspace:preview-default'),
  workspaceAdd: () => ipcRenderer.invoke('workspace:add'),
  workspaceSetActive: (params) => ipcRenderer.invoke('workspace:set-active', params),
  workspaceRemove: (params) => ipcRenderer.invoke('workspace:remove', params),
  workspaceUpdate: (params) => ipcRenderer.invoke('workspace:update', params),
  workspaceAddLinkedFolder: (params) => ipcRenderer.invoke('workspace:add-linked-folder', params),
  workspaceRemoveLinkedFolder: (params) => ipcRenderer.invoke('workspace:remove-linked-folder', params),
  workspaceSetPrimary: (params) => ipcRenderer.invoke('workspace:set-primary', params),
  workspaceInfo: (params) => ipcRenderer.invoke('workspace:info', params),
  conversationsList: (params) => ipcRenderer.invoke('conversations:list', params),
  runtimeManifestsList: () => ipcRenderer.invoke('runtime:manifests:list'),
  remoteAccessStatus: () => ipcRenderer.invoke('daemon-remote-access:status'),
  remoteAccessSetConfig: params => ipcRenderer.invoke('daemon-remote-access:set-config', params),
  remoteAccessCreatePairing: () => ipcRenderer.invoke('daemon-remote-access:create-pairing'),
  remoteAccessConfirmPairing: params => ipcRenderer.invoke('daemon-remote-access:confirm-pairing', params),
  remoteAccessListDevices: () => ipcRenderer.invoke('daemon-remote-access:list-devices'),
  remoteAccessRevokeDevice: params => ipcRenderer.invoke('daemon-remote-access:revoke-device', params),

  runtimeInstancesList: () => ipcRenderer.invoke('runtime:instances:list'),
  runtimeInstancesUpsert: params => ipcRenderer.invoke('runtime:instances:upsert', params),
  runtimeInstancesDelete: params => ipcRenderer.invoke('runtime:instances:delete', params),
  runtimeInstancesSetDefault: params => ipcRenderer.invoke('runtime:instances:set-default', params),
  runtimeInstancesProbe: params => ipcRenderer.invoke('runtime:instances:probe', params),
  runtimeList: () => ipcRenderer.invoke('runtime:list'),
  runtimeProbe: params => ipcRenderer.invoke('runtime:probe', params),
  runtimeInstall: params => ipcRenderer.invoke('runtime:install', params),
  runtimePoolStatus: () => ipcRenderer.invoke('runtime:pool:status'),
  runtimePoolRelease: params => ipcRenderer.invoke('runtime:pool:release', params),
  usageGetSnapshot: query => ipcRenderer.invoke('usage:snapshot', query),
  usageGetStats: () => ipcRenderer.invoke('usage:stats'),
  modelRoutingGet: () => ipcRenderer.invoke('model-routing:get'),
  modelRoutingUpdate: (partial) => ipcRenderer.invoke('model-routing:update', partial),
  modelRoutingPreview: () => ipcRenderer.invoke('model-routing:preview'),
  usageGetDaily: (params) => ipcRenderer.invoke('usage:daily', params),
  usageGetDay: (params) => ipcRenderer.invoke('usage:day', params),
  conversationsSearch: (params) => ipcRenderer.invoke('conversations:search', params),
  conversationsCreate: (params) => ipcRenderer.invoke('conversations:create', params),
  conversationsGet: (params) => ipcRenderer.invoke('conversations:get', params),
  selectionQuote: (params) => ipcRenderer.invoke('selection:quote', params),
  selectionCreateChild: (params) => ipcRenderer.invoke('selection:create-child', params),
  selectionListChildren: (params) => ipcRenderer.invoke('selection:list-children', params),
  selectionReadChild: (params) => ipcRenderer.invoke('selection:read-child', params),
  selectionSaveDraft: (params) => ipcRenderer.invoke('selection:save-draft', params),
  onConversationsChanged: (listener) => {
    const handler = (_event, payload) => listener(payload);
    ipcRenderer.on('conversations:changed', handler);
    return () => ipcRenderer.removeListener('conversations:changed', handler);
  },
  onWorkspacesChanged: (listener) => {
    const handler = (_event, payload) => listener(payload);
    ipcRenderer.on('workspaces:changed', handler);
    return () => ipcRenderer.removeListener('workspaces:changed', handler);
  },
  conversationsUpdateTitle: (params) => ipcRenderer.invoke('conversations:update-title', params),
  conversationsUpdateMode: (params) => ipcRenderer.invoke('conversations:update-mode', params),
  conversationsUpdateFastMode: (params) => ipcRenderer.invoke('conversations:update-fast-mode', params),
  conversationsUpdatePreferredExecutionIsolation: (params) =>
    ipcRenderer.invoke('conversations:update-preferred-execution-isolation', params),
  conversationsUpdateModelEffort: (params) => ipcRenderer.invoke('conversations:update-model-effort', params),
  conversationsAppendMessage: (params) => ipcRenderer.invoke('conversations:append-message', params),
  conversationsUpdateLastMessage: (params) => ipcRenderer.invoke('conversations:update-last-message', params),
  conversationsReplaceMessages: (params) => ipcRenderer.invoke('conversations:replace-messages', params),
  conversationsArchive: (params) => ipcRenderer.invoke('conversations:archive', params),
  conversationsRestore: (params) => ipcRenderer.invoke('conversations:restore', params),
  conversationsPin: (params) => ipcRenderer.invoke('conversations:pin', params),
  conversationsUnpin: (params) => ipcRenderer.invoke('conversations:unpin', params),
  conversationsReorderPinned: (params) => ipcRenderer.invoke('conversations:reorder-pinned', params),
  conversationsAutoArchive: (params) => ipcRenderer.invoke('conversations:auto-archive', params),
  conversationsDelete: (params) => ipcRenderer.invoke('conversations:delete', params),
  conversationsAddUsage: (params) => ipcRenderer.invoke('conversations:add-usage', params),
  automationsBootstrap: () => ipcRenderer.invoke('automations:bootstrap'),
  automationsList: (params) => ipcRenderer.invoke('automations:list', params),
  automationsGet: (params) => ipcRenderer.invoke('automations:get', params),
  automationsCreate: (params) => ipcRenderer.invoke('automations:create', params),
  automationsUpdate: (params) => ipcRenderer.invoke('automations:update', params),
  automationRunsList: (params) => ipcRenderer.invoke('automations:runs:list', params),
  automationRunsGet: (params) => ipcRenderer.invoke('automations:runs:get', params),
  automationsRunNow: (params) => ipcRenderer.invoke('automations:run-now', params),
  automationRunsRetry: (params) => ipcRenderer.invoke('automations:runs:retry', params),
  automationRunsCancel: (params) => ipcRenderer.invoke('automations:runs:cancel', params),
  automationsSetRuntimePaused: (params) => ipcRenderer.invoke('automations:runtime:set-paused', params),
  automationProposalAct: (params) => ipcRenderer.invoke('automations:proposal:act', params),
  onAutomationsChanged: (listener) => {
    const handler = (_event, payload) => listener(payload);
    ipcRenderer.on('automations:changed', handler);
    return () => ipcRenderer.removeListener('automations:changed', handler);
  },
  onAutomationOpenRun: (listener) => {
    const handler = (_event, payload) => listener(payload);
    ipcRenderer.on('automations:open-run', handler);
    return () => ipcRenderer.removeListener('automations:open-run', handler);
  },
  goalPlansList: (params) => ipcRenderer.invoke('goalPlans:list', params),
  taskOverviewList: (params) => ipcRenderer.invoke('taskOverview:list', params),
  taskOverviewMarkRead: (params) => ipcRenderer.invoke('taskOverview:mark-read', params),
  goalPlansAwaitingCounts: () => ipcRenderer.invoke('goalPlans:awaiting-counts'),
  goalPlansGet: (params) => ipcRenderer.invoke('goalPlans:get', params),
  goalPlansCreate: (params) => ipcRenderer.invoke('goalPlans:create', params),
  goalPlansRevise: (params) => ipcRenderer.invoke('goalPlans:revise', params),
  goalPlansRetryHandoff: (params) => ipcRenderer.invoke('goalPlans:retry-handoff', params),
  goalPlansInspectSourceCheckout: (params) => ipcRenderer.invoke('goalPlans:inspect-source-checkout', params),
  goalPlansCommitSourceCheckout: (params) => ipcRenderer.invoke('goalPlans:commit-source-checkout', params),
  goalPlansStashSourceCheckout: (params) => ipcRenderer.invoke('goalPlans:stash-source-checkout', params),
  goalPlansRetrySourceHandoffs: (params) => ipcRenderer.invoke('goalPlans:retry-source-handoffs', params),
  goalPlansDeclineSourceHandoffs: (params) => ipcRenderer.invoke('goalPlans:decline-source-handoffs', params),
  goalPlansResolveHandoffConflicts: (params) => ipcRenderer.invoke('goalPlans:resolve-handoff-conflicts', params),
  goalPlansPreviewHandoffMerge: (params) => ipcRenderer.invoke('goalPlans:preview-handoff-merge', params),
  goalPlansCleanupHandoffPreview: (params) => ipcRenderer.invoke('goalPlans:cleanup-handoff-preview', params),
  goalPlansIsolate: (params) => ipcRenderer.invoke('goalPlans:isolate', params),
  goalPlansOpenSite: (params) => ipcRenderer.invoke('goalPlans:open-site', params),
  goalPlansDiscardLine: (params) => ipcRenderer.invoke('goalPlans:discard-line', params),
  goalPlansExportEvidence: (params) => ipcRenderer.invoke('goalPlans:export-evidence', params),
  goalPlansApprove: (params) => ipcRenderer.invoke('goalPlans:approve', params),
  goalPlansSetStatus: (params) => ipcRenderer.invoke('goalPlans:set-status', params),
  goalPlansMarkRequestedUserInput: (params) =>
    ipcRenderer.invoke('goalPlans:mark-requested-user-input', params),
  goalPlansRecordManualConfirmation: (params) => ipcRenderer.invoke('goalPlans:record-manual-confirmation', params),
  goalPlansRecordTaskEvidence: (params) => ipcRenderer.invoke('goalPlans:record-task-evidence', params),
  goalPlansDelete: (params) => ipcRenderer.invoke('goalPlans:delete', params),
  goalRunnerGetState: (params) => ipcRenderer.invoke('goalRunner:get-state', params),
  goalRunnerStart: (params) => ipcRenderer.invoke('goalRunner:start', params),
  goalRunnerPause: (params) => ipcRenderer.invoke('goalRunner:pause', params),
  goalRunnerResume: (params) => ipcRenderer.invoke('goalRunner:resume', params),
  goalRunnerClear: (params) => ipcRenderer.invoke('goalRunner:clear', params),
  onGoalPlansChanged: (listener) => {
    const handler = (_event, payload) => listener(payload);
    ipcRenderer.on('goalPlans:changed', handler);
    return () => ipcRenderer.removeListener('goalPlans:changed', handler);
  },
  onTaskOverviewChanged: (listener) => {
    const handler = (_event, payload) => listener(payload);
    ipcRenderer.on('taskOverview:changed', handler);
    return () => ipcRenderer.removeListener('taskOverview:changed', handler);
  },
  onGoalRunnerChanged: (listener) => {
    const handler = (_event, payload) => listener(payload);
    ipcRenderer.on('goalRunner:changed', handler);
    return () => ipcRenderer.removeListener('goalRunner:changed', handler);
  },
  chatSend: (params) => ipcRenderer.invoke('chat:send', params),
  chatStartTask: (params) => ipcRenderer.invoke('chat:start-task', params),
  chatAbort: (params) => ipcRenderer.invoke('chat:abort', params),
  chatStreamReattach: (params) => ipcRenderer.invoke('chat:stream:reattach', params),
  chatStreamListActive: () => ipcRenderer.invoke('chat:stream:list-active'),
  chatCompact: (params) => ipcRenderer.invoke('chat:compact', params),
  chatCompactionGet: (params) => ipcRenderer.invoke('chat:compaction:get', params),
  // restored 重投影:快照缺失/跨宿主时由 Runtime 按完整成分重算占用。
  chatContextRestored: (params) => ipcRenderer.invoke('chat:context:restored', params),
  promptSnapshotsList: (params) => ipcRenderer.invoke('prompt-snapshots:list', params),
  promptSnapshotsGet: (params) => ipcRenderer.invoke('prompt-snapshots:get', params),
  promptContextEpochsList: (params) => ipcRenderer.invoke('prompt-context-epochs:list', params),
  promptContextEpochEvents: (params) => ipcRenderer.invoke('prompt-context-epochs:events', params),
  promptContextEpochChain: (params) => ipcRenderer.invoke('prompt-context-epochs:chain', params),
  onChatStreamDelta: (listener) => {
    const handler = (_event, payload) => listener(payload);
    ipcRenderer.on('chat:stream:delta', handler);
    return () => ipcRenderer.removeListener('chat:stream:delta', handler);
  },
  onChatStreamThinking: (listener) => {
    const handler = (_event, payload) => listener(payload);
    ipcRenderer.on('chat:stream:thinking', handler);
    return () => ipcRenderer.removeListener('chat:stream:thinking', handler);
  },
  onChatStreamDone: (listener) => {
    const handler = (_event, payload) => listener(payload);
    ipcRenderer.on('chat:stream:done', handler);
    return () => ipcRenderer.removeListener('chat:stream:done', handler);
  },
  onChatStreamAborted: (listener) => {
    const handler = (_event, payload) => listener(payload);
    ipcRenderer.on('chat:stream:aborted', handler);
    return () => ipcRenderer.removeListener('chat:stream:aborted', handler);
  },
  onChatStreamUsage: (listener) => {
    const handler = (_event, payload) => listener(payload);
    ipcRenderer.on('chat:stream:usage', handler);
    return () => ipcRenderer.removeListener('chat:stream:usage', handler);
  },
  onChatStreamToolCall: (listener) => {
    const handler = (_event, payload) => listener(payload);
    ipcRenderer.on('chat:stream:tool-call', handler);
    return () => ipcRenderer.removeListener('chat:stream:tool-call', handler);
  },
  onChatStreamToolProgress: (listener) => {
    const handler = (_event, payload) => listener(payload);
    ipcRenderer.on('chat:stream:tool-progress', handler);
    return () => ipcRenderer.removeListener('chat:stream:tool-progress', handler);
  },
  onChatStreamToolResult: (listener) => {
    const handler = (_event, payload) => listener(payload);
    ipcRenderer.on('chat:stream:tool-result', handler);
    return () => ipcRenderer.removeListener('chat:stream:tool-result', handler);
  },
  onChatStreamPermissionRequest: (listener) => {
    const handler = (_event, payload) => listener(payload);
    ipcRenderer.on('chat:stream:permission-request', handler);
    return () => ipcRenderer.removeListener('chat:stream:permission-request', handler);
  },
  onChatStreamPermissionSettled: (listener) => {
    const handler = (_event, payload) => listener(payload);
    ipcRenderer.on('chat:stream:permission-settled', handler);
    return () => ipcRenderer.removeListener('chat:stream:permission-settled', handler);
  },
  onChatStreamError: (listener) => {
    const handler = (_event, payload) => listener(payload);
    ipcRenderer.on('chat:stream:error', handler);
    return () => ipcRenderer.removeListener('chat:stream:error', handler);
  },
  onChatStreamProviderRecovery: (listener) => {
    const handler = (_event, payload) => listener(payload);
    ipcRenderer.on('chat:stream:provider-recovery', handler);
    return () => ipcRenderer.removeListener('chat:stream:provider-recovery', handler);
  },
  onChatStreamConnectionRecovery: (listener) => {
    const handler = (_event, payload) => listener(payload);
    ipcRenderer.on('chat:stream:connection-recovery', handler);
    return () => ipcRenderer.removeListener('chat:stream:connection-recovery', handler);
  },
  onChatCompaction: (listener) => {
    const handler = (_event, payload) => listener(payload);
    ipcRenderer.on('chat:compaction', handler);
    return () => ipcRenderer.removeListener('chat:compaction', handler);
  },
  onChatActiveStreamsChanged: (listener) => {
    const handler = (_event, payload) => listener(payload);
    ipcRenderer.on('chat:stream:active-changed', handler);
    return () => ipcRenderer.removeListener('chat:stream:active-changed', handler);
  },
  onWindowFullscreenChanged: (listener) => {
    const handler = (_event, payload) => listener(payload);
    ipcRenderer.on('window:fullscreen-changed', handler);
    return () => ipcRenderer.removeListener('window:fullscreen-changed', handler);
  },
  llmListProviderGroups: () => ipcRenderer.invoke('llm:groups:list'),
  llmListProviders: () => ipcRenderer.invoke('llm:list'),
  llmListChatProviders: () => ipcRenderer.invoke('llm:chat:list'),
  llmListChannels: () => ipcRenderer.invoke('llm:channels:list'),
  llmListServiceTemplates: () => ipcRenderer.invoke('llm:service-templates:list'),
  llmAddProvider: (config) => ipcRenderer.invoke('llm:add', config),
  llmUpdateProvider: (params) => ipcRenderer.invoke('llm:update', params),
  llmDuplicateProvider: (params) => ipcRenderer.invoke('llm:duplicate', params),
  llmDuplicateModel: (params) => ipcRenderer.invoke('llm:duplicate-model', params),
  llmAddModel: (params) => ipcRenderer.invoke('llm:add-model', params),
  llmRemoveProvider: (params) => ipcRenderer.invoke('llm:remove', params),
  llmRemoveGroup: (params) => ipcRenderer.invoke('llm:remove-group', params),
  llmSetDefault: (params) => ipcRenderer.invoke('llm:set-default', params),
  llmTestConnection: (params) => ipcRenderer.invoke('llm:test', params),
  llmComplete: (params) => ipcRenderer.invoke('llm:complete', params),
  usageGetChannelBudget: (params) => ipcRenderer.invoke('usage:channel-budget', params),
  llmSaveSpendBudget: (params) => ipcRenderer.invoke('llm:save-spend-budget', params),
  onBillingSyncInvalidated: (callback) => {
    const listener = (_event, notice) => callback(notice);
    ipcRenderer.on('billing-sync:invalidated', listener);
    return () => ipcRenderer.removeListener('billing-sync:invalidated', listener);
  },
  onBillingSyncClosed: (callback) => {
    const listener = (_event, notice) => callback(notice);
    ipcRenderer.on('billing-sync:closed', listener);
    return () => ipcRenderer.removeListener('billing-sync:closed', listener);
  },
  llmOpenBillingSync: (params) => ipcRenderer.invoke('llm:open-billing-sync', params),
  llmReadBillingSync: (params) => ipcRenderer.invoke('llm:read-billing-sync', params),
  llmConfirmBillingSync: (params) => ipcRenderer.invoke('llm:confirm-billing-sync', params),
  llmCloseBillingSync: (params) => ipcRenderer.invoke('llm:close-billing-sync', params),
  llmClearBillingSyncSession: (params) => ipcRenderer.invoke('llm:clear-billing-sync-session', params),
  llmGetSubscriptionQuota: (params) => ipcRenderer.invoke('llm:quota', params),
  llmOAuthStart: (params) => ipcRenderer.invoke('llm:oauth:start', params),
  llmOAuthOpenPending: () => ipcRenderer.invoke('llm:oauth:open-pending'),
  llmOAuthCancel: () => ipcRenderer.invoke('llm:oauth:cancel'),
  onLlmOAuthPending: (listener) => {
    const handler = (_event, payload) => listener(payload);
    ipcRenderer.on('llm:oauth:pending', handler);
    return () => ipcRenderer.removeListener('llm:oauth:pending', handler);
  },
  onLlmOAuthAuthorized: (listener) => {
    const handler = () => listener();
    ipcRenderer.on('llm:oauth:authorized', handler);
    return () => ipcRenderer.removeListener('llm:oauth:authorized', handler);
  },
  onLlmOAuthRefreshed: (listener) => {
    const handler = (_event, payload) => listener(payload);
    ipcRenderer.on('llm:oauth:refreshed', handler);
    return () => ipcRenderer.removeListener('llm:oauth:refreshed', handler);
  },
  llmListModels: (params) => ipcRenderer.invoke('llm:models:list', params),
  llmFetchModels: (params) => ipcRenderer.invoke('llm:models:fetch', params),
  restartHost: (options) => ipcRenderer.invoke('host:restart', options || {}),
  writePendingTask: (task) => ipcRenderer.invoke('pending-task:write', task || {}),
  consumePendingTask: () => ipcRenderer.invoke('pending-task:consume'),
  peekPendingTask: () => ipcRenderer.invoke('pending-task:peek'),
  clearPendingTask: () => ipcRenderer.invoke('pending-task:clear'),
  mcpListInstalled: () => ipcRenderer.invoke('mcp:list-installed'),
  mcpListCapabilities: () => ipcRenderer.invoke('mcp:list-capabilities'),
  mcpListCredentials: () => ipcRenderer.invoke('mcp:list-credentials'),
  mcpPutCredential: (item) => ipcRenderer.invoke('mcp:put-credential', item),
  mcpDeleteCredential: (params) => ipcRenderer.invoke('mcp:delete-credential', params),
  mcpInstall: (item) => ipcRenderer.invoke('mcp:install', item),
  mcpUpsertServer: (item) => ipcRenderer.invoke('mcp:upsert-server', item),
  mcpUninstall: (params) => ipcRenderer.invoke('mcp:uninstall', params),
  mcpSetEnabled: (params) => ipcRenderer.invoke('mcp:set-enabled', params),
  mcpSetToolVisibility: (params) => ipcRenderer.invoke('mcp:set-tool-visibility', params),
  mcpTestConnection: (params) => ipcRenderer.invoke('mcp:test-connection', params),
  mcpRefreshManifest: (params) => ipcRenderer.invoke('mcp:refresh-manifest', params),
  mcpStartOAuth: (params) => ipcRenderer.invoke('mcp:start-oauth', params),
  mcpFinishOAuth: (params) => ipcRenderer.invoke('mcp:finish-oauth', params),
  mcpReadResource: (params) => ipcRenderer.invoke('mcp:read-resource', params),
  mcpGetPrompt: (params) => ipcRenderer.invoke('mcp:get-prompt', params),
  mcpConnectAndRegister: (params) => ipcRenderer.invoke('mcp:connect-and-register', params),
  openProductLink: (kind) => ipcRenderer.invoke('about:open-link', { kind }),
  // ── Updater ──
  updaterGetStatus: () => ipcRenderer.invoke('updater:get-status'),
  updaterCheck: () => ipcRenderer.invoke('updater:check'),
  updaterDownload: () => ipcRenderer.invoke('updater:download'),
  updaterInstall: () => ipcRenderer.invoke('updater:install'),
  updaterOpenReleasePage: () => ipcRenderer.invoke('updater:open-release-page'),
  updaterSetChannel: (preference) => ipcRenderer.invoke('updater:set-channel', preference),
  onUpdaterEvent: (listener) => {
    const handler = (_event, payload) => listener(payload);
    ipcRenderer.on('updater:event', handler);
    return () => ipcRenderer.removeListener('updater:event', handler);
  },
  onOpenConversationFromNotification: (listener) => {
    const handler = (_event, payload) => listener(payload);
    ipcRenderer.on('quick-chat:open-conversation', handler);
    return () => ipcRenderer.removeListener('quick-chat:open-conversation', handler);
  },
  // 上报主窗口当前前台会话，供任务系统通知做同会话抑制 / 已读。
  setActiveConversation: (payload) => ipcRenderer.invoke('conversation:set-active', payload || {}),
  onRuntimeEvent: (listener) => {
    const handler = (_event, payload) => listener(payload);
    ipcRenderer.on('runtime:event', handler);
    return () => ipcRenderer.removeListener('runtime:event', handler);
  },
  onRuntimeInstallProgress: (listener) => {
    const handler = (_event, payload) => listener(payload);
    ipcRenderer.on('runtime:install-progress', handler);
    return () => ipcRenderer.removeListener('runtime:install-progress', handler);
  },
  traySnapshot: () => ipcRenderer.invoke('tray:snapshot'),
  trayAct: (action) => ipcRenderer.invoke('tray:act', action),
  trayLayout: (payload) => ipcRenderer.send('tray:layout', payload),
  onTraySnapshotChanged: (listener) => {
    const handler = (_event, payload) => listener(payload);
    ipcRenderer.on('tray:snapshot-changed', handler);
    return () => ipcRenderer.removeListener('tray:snapshot-changed', handler);
  },
  onTrayNavigate: (listener) => {
    const handler = (_event, payload) => listener(payload);
    ipcRenderer.on('tray:navigate', handler);
    return () => ipcRenderer.removeListener('tray:navigate', handler);
  },
});
