import { isUiSenderReady } from './main-window-recovery.mjs';
import { updateComputerUsePolicy } from './computer-use-hotkey.mjs';
import { PARENT_COORDINATION_VERSION } from '@peer-agent/protocol';
import { randomUUID } from 'node:crypto';
import {
  createRuntimeProjectionFromToolRegistry,
  createRuntimeToolRegistry,
} from './tools/index.mjs';

/**
 * Capability prefixes that remain owned by Desktop (Electron WebView / UI / Preview /
 * Image decoder / Automation scheduler) and are exposed to Rust Peer Core as reverse
 * `ExternalCapabilityManifest` descriptors (`host.capability.execute`).
 *
 * `local.search.aggregate` is intentionally excluded because Rust Core already embeds
 * `BatchSearchProvider`.
 */
export const DESKTOP_EXTERNAL_CAPABILITY_PREFIXES = Object.freeze([
  'local.web.control.',
  'local.desktop_preview.',
  'local.image.',
  'local.automation.propose',
]);

function matchesDesktopExternalPrefix(capabilityId) {
  return typeof capabilityId === 'string'
    && DESKTOP_EXTERNAL_CAPABILITY_PREFIXES.some((prefix) => capabilityId.startsWith(prefix));
}

export function collectDesktopExternalCapabilities({
  createRegistry = createRuntimeToolRegistry,
  projectRegistry = createRuntimeProjectionFromToolRegistry,
} = {}) {
  const registry = createRegistry();
  const projection = projectRegistry(registry, { mode: 'chat' });
  const toolsByName = new Map(registry.listTools().map((tool) => [tool.name, tool]));
  const collected = [];
  const seenAliases = new Set();

  for (const manifest of projection.capabilities ?? []) {
    const capabilityId = manifest?.capabilityId;
    const alias = manifest?.name;
    if (!matchesDesktopExternalPrefix(capabilityId) || !alias || seenAliases.has(alias)) {
      continue;
    }
    seenAliases.add(alias);
    const tool = toolsByName.get(alias);
    const modeScopes = Array.isArray(tool?.availableInModes) && tool.availableInModes.length > 0
      ? [...tool.availableInModes]
      : ['chat', 'plan', 'goal'];
    collected.push({
      alias,
      capabilityId,
      manifest: {
        ...manifest,
        modeScopes,
      },
    });
  }

  return collected;
}

const STREAM_FORWARD_CHANNELS = new Set([
  'chat:stream:delta',
  'chat:stream:thinking',
  'chat:stream:tool-call',
  'chat:stream:tool-progress',
  'chat:stream:tool-result',
  'chat:stream:permission-request',
  'chat:stream:permission-settled',
  'chat:stream:usage',
  'chat:stream:done',
  'chat:stream:error',
  'chat:stream:aborted',
]);

function normalizeHostToolOutcome(executionResult) {
  const rawResult = executionResult?.execution?.result ?? executionResult?.result ?? executionResult ?? {};
  let status = 'success';
  if (typeof rawResult?.status === 'string') {
    status = rawResult.status;
  } else if (executionResult?.ok === false || executionResult?.success === false) {
    status = 'failed';
  }

  let output = rawResult?.output ?? rawResult?.modelContext ?? rawResult;
  if (output === undefined) output = {};

  const error = rawResult?.error ?? executionResult?.error ?? null;
  const artifacts = Array.isArray(rawResult?.evidence?.artifactRefs)
    ? rawResult.evidence.artifactRefs
    : Array.isArray(rawResult?.artifacts)
      ? rawResult.artifacts
      : [];

  return { status, output, error, artifacts };
}

async function writeRuntimeInstance(client, method, params) {
  try {
    return { ok: true, value: await client.request(method, params) };
  } catch (error) {
    if (error?.code !== -32020 && error?.code !== -32021) throw error;
    return { ok: false, code: error.message, ...error.data };
  }
}

export function createClassicCoreBridge({
  getClient,
  getStartupBlock = () => null,
  computerUseHotkeyStatus = () => false,
  getLocalToolHost = () => null,
  broadcast: publish = null,
  hasUi = () => true,
  onBackgroundChange = null,
  onGoalPlanChanged = null,
  onProjectBotConversationChanged = null,
  onProjectBotHostStateChanged = null,
  onConversationsChanged = null,
  onRoutineChanged = null,
  onLlmProvidersChanged = null,
  onSettingsChanged = null,
  onWorkspacesChanged = null,
  onFsDirChanged = null,
  onResourceEditChanged = null,
  openExternal = null,
  writeClipboard = null,
  sendOAuthEvent = null,
  prepareGoalWorkspace = null,
  runVisualVerification = null,
  compactionRegistry = null,
  logger = console,
} = {}) {
  const broadcast = (channel, payload) => {
    if (hasUi()) publish?.(channel, payload);
  };

  const activeStreams = new Map();
  const pendingPermissions = new Map();
  const activeGoals = new Set();
  const activeCompactions = new Map();
  let cachedLlmProviders = [];
  let cachedLlmProvidersRefreshSeq = 0;
  const DEFAULT_SETTINGS_SYNC_MIRROR = Object.freeze({
    appearance: null,
    locale: 'zh-CN',
    shortcuts: Object.freeze({}),
  });
  let settingsSyncMirror = DEFAULT_SETTINGS_SYNC_MIRROR;
  let cachedSettings = {};
  let cachedWorkspaces = [];
  let cachedActiveWorkspace = null;

  function projectSettingsSyncMirror(settings, explicitMirror = null) {
    const src = explicitMirror && typeof explicitMirror === 'object' && !Array.isArray(explicitMirror)
      ? explicitMirror
      : (settings && typeof settings === 'object' && !Array.isArray(settings) ? settings : {});
    const appearance = src.appearance && typeof src.appearance === 'object' && !Array.isArray(src.appearance)
      ? structuredClone(src.appearance)
      : (typeof src.appearance === 'string' && src.appearance.trim() ? src.appearance.trim() : null);
    return Object.freeze({
      appearance,
      locale: typeof src.locale === 'string' && src.locale.trim() ? src.locale.trim() : 'zh-CN',
      shortcuts: src.shortcuts && typeof src.shortcuts === 'object' && !Array.isArray(src.shortcuts)
        ? Object.freeze(structuredClone(src.shortcuts))
        : Object.freeze({}),
    });
  }

  function applySettingsSnapshot(settings, explicitMirror = null) {
    if (settings && typeof settings === 'object' && !Array.isArray(settings)) {
      cachedSettings = structuredClone(settings);
      if (Array.isArray(settings.workspaces)) {
        cachedWorkspaces = structuredClone(settings.workspaces);
      }
      if (typeof settings.activeWorkspace === 'string' && settings.activeWorkspace.trim()) {
        cachedActiveWorkspace = settings.activeWorkspace.trim();
      } else if (settings.activeWorkspace === null) {
        cachedActiveWorkspace = null;
      }
    }
    settingsSyncMirror = projectSettingsSyncMirror(cachedSettings, explicitMirror);
    return settingsSyncMirror;
  }
  let activeOAuthCaller = null;
  let activeOAuthPromptUrl = null;
  const pendingOAuthWaiters = new Map();
  const earlyOAuthResults = new Map();
  const pendingMcpOAuthWaiters = new Map();
  const earlyMcpOAuthResults = new Map();
  let projectBotHostActive = false;
  let projectBotHostDesiredEnabled = false;
  let botHostConfigureSeq = 0;
  let botHostConfigureQueue = Promise.resolve();
  let hostStatusRequestSeq = 0;
  let hostStatusAppliedSeq = 0;
  let fullHostStatusAppliedSeq = 0;
  let hostStatusGeneration = 0;
  const scopedHostStatusAppliedSeq = new Map();
  const pendingBotChanges = new Set();
  let pendingMemoryPolicyChange = false;
  let hostStatusRefresh = null;
  const botOwnedWorkspaces = new Set();
  const botActivities = new Map();
  const botAgentStatuses = new Map();
  const botRecoveryStatus = new Map();
  const botRecoveryAttention = new Map();

  function activeClient() {
    const client = typeof getClient === 'function' ? getClient() : null;
    if (!client) return null;
    if (typeof client.isReady === 'function') {
      return client.isReady() ? client : null;
    }
    return client.status?.().state === 'ready' ? client : null;
  }

  function isAvailable() {
    return activeClient() !== null;
  }

  function clearBotHostCaches() {
    botOwnedWorkspaces.clear();
    botActivities.clear();
    botAgentStatuses.clear();
    botRecoveryStatus.clear();
    botRecoveryAttention.clear();
  }

  function applyMapSnapshot(target, sourceObj, scopedWorkspaceId, requestSeq) {
    const source = Object.entries(sourceObj && typeof sourceObj === 'object' ? sourceObj : {});
    const keys = scopedWorkspaceId ? [scopedWorkspaceId] : new Set([...target.keys(), ...source.map(([id]) => id)]);
    const values = new Map(source);
    for (const id of keys) {
      if ((scopedHostStatusAppliedSeq.get(id) ?? 0) > requestSeq) continue;
      if (values.has(id)) target.set(id, values.get(id));
      else target.delete(id);
    }
  }

  function normalizeBotActivity(raw) {
    if (!raw || typeof raw !== 'object') return null;
    return {
      ...raw,
      replyTo: Array.isArray(raw.replyTo) ? raw.replyTo : [],
      replyText: typeof raw.replyText === 'string' ? raw.replyText : '',
      segments: Array.isArray(raw.segments) ? raw.segments : [],
    };
  }

  function applyProjectBotHostStatus(snapshot, scopedWorkspaceId, requestSeq, generation) {
    if (!snapshot || typeof snapshot !== 'object' || generation !== hostStatusGeneration) return;
    if (requestSeq >= hostStatusAppliedSeq) {
      hostStatusAppliedSeq = requestSeq;
      projectBotHostActive = snapshot.enabled === true;
      if (Array.isArray(snapshot.ownedWorkspaces)) {
        const owned = new Set(snapshot.ownedWorkspaces);
        for (const id of new Set([...botOwnedWorkspaces, ...owned])) {
          if (typeof id !== 'string' || !id || (scopedHostStatusAppliedSeq.get(id) ?? 0) > requestSeq) continue;
          if (owned.has(id)) botOwnedWorkspaces.add(id);
          else botOwnedWorkspaces.delete(id);
        }
      }
    }
    if (requestSeq < fullHostStatusAppliedSeq) return;
    const normalizedActivities = snapshot.activities && typeof snapshot.activities === 'object'
      ? Object.fromEntries(
        Object.entries(snapshot.activities).flatMap(([key, value]) => {
          const normalized = normalizeBotActivity(value);
          return normalized ? [[key, normalized]] : [];
        }),
      )
      : snapshot.activities;
    applyMapSnapshot(botActivities, normalizedActivities, scopedWorkspaceId, requestSeq);
    applyMapSnapshot(botAgentStatuses, snapshot.agentStatuses, scopedWorkspaceId, requestSeq);
    applyMapSnapshot(botRecoveryStatus, snapshot.recoveryStatus, scopedWorkspaceId, requestSeq);
    applyMapSnapshot(botRecoveryAttention, snapshot.recoveryAttention, scopedWorkspaceId, requestSeq);
    if (scopedWorkspaceId) {
      if ((scopedHostStatusAppliedSeq.get(scopedWorkspaceId) ?? 0) <= requestSeq) {
        scopedHostStatusAppliedSeq.set(scopedWorkspaceId, requestSeq);
      }
    } else {
      fullHostStatusAppliedSeq = requestSeq;
      for (const [id, applied] of scopedHostStatusAppliedSeq) {
        if (applied <= requestSeq) scopedHostStatusAppliedSeq.delete(id);
      }
    }
  }

  let globalPreferencesRevision;
  let globalPreferencesRead = 0;
  async function refreshGlobalBotPreferences({ force = false } = {}) {
    if (!hasUi()) return;
    const request = ++globalPreferencesRead;
    if (!isAvailable()) return;
    const result = await projectBotGlobalPreferencesGet();
    if (request !== globalPreferencesRead || !result?.ok || !force && result.revision === globalPreferencesRevision) return;
    globalPreferencesRevision = result.revision;
    const { visible, pinned, revision } = result;
    broadcast?.('project-agent:global-preferences-changed', { visible, pinned, revision });
  }

  let botTeamsRevision;
  let botTeamsRead = 0;
  async function refreshBotTeams({ force = false } = {}) {
    if (!hasUi()) return;
    const request = ++botTeamsRead;
    if (!isAvailable()) return;
    const result = await botTeamsGet();
    if (request !== botTeamsRead || !result?.ok || !force && result.revision === botTeamsRevision) return;
    botTeamsRevision = result.revision;
    const { revision, groups } = result;
    broadcast?.('project-agent:bot-teams-changed', { revision, groups });
  }

  function clearProjectBotHostState(reason = 'reset') {
    hostStatusGeneration++;
    pendingBotChanges.clear();
    pendingMemoryPolicyChange = false;
    scopedHostStatusAppliedSeq.clear();
    const wasActive = projectBotHostActive || projectBotHostDesiredEnabled;
    projectBotHostActive = false;
    projectBotHostDesiredEnabled = false;
    clearBotHostCaches();
    if (wasActive) {
      onProjectBotHostStateChanged?.({ active: false, reason });
    }
  }

  function pushBotChanges(workspaceIds, memoryPolicyChanged = false) {
    if (!hasUi()) {
      if (workspaceIds.length || pendingBotChanges.size) onBackgroundChange?.();
      pendingBotChanges.clear();
      pendingMemoryPolicyChange = false;
      return;
    }
    for (const id of workspaceIds) pendingBotChanges.add(id);
    pendingMemoryPolicyChange ||= memoryPolicyChanged;
    if (hostStatusRefresh || pendingBotChanges.size === 0) return;
    const generation = hostStatusGeneration;
    hostStatusRefresh = Promise.resolve().then(async () => {
      while (generation === hostStatusGeneration && pendingBotChanges.size > 0 && hasUi()) {
        const ids = [...pendingBotChanges];
        const memory = pendingMemoryPolicyChange;
        pendingBotChanges.clear();
        pendingMemoryPolicyChange = false;
        if (isAvailable()) await projectBotHostStatus(ids.length === 1 ? { workspaceId: ids[0] } : {}).catch(() => {});
        if (generation === hostStatusGeneration && pendingBotChanges.size > 0) {
          // A newer change landed during the read. Keep this batch for the next snapshot.
          for (const id of ids) pendingBotChanges.add(id);
          pendingMemoryPolicyChange ||= memory;
        } else if (generation === hostStatusGeneration) {
          broadcast?.('project-agent:changed', { workspaceIds: ids, ...(memory ? { memoryPolicyChanged: true } : {}) });
        }
      }
    }).finally(() => {
      hostStatusRefresh = null;
      pushBotChanges([]);
    });
  }

  function isProjectBotHostActive() {
    return Boolean(isAvailable() && projectBotHostActive);
  }

  function isProjectBotHostOwnedOrPending() {
    return Boolean(isAvailable() && (projectBotHostActive || projectBotHostDesiredEnabled));
  }

  function isProjectBotWorkspaceOnline(workspaceId) {
    return Boolean(isProjectBotHostActive() && typeof workspaceId === 'string' && botOwnedWorkspaces.has(workspaceId));
  }

  function readProjectBotActivity(workspaceId) {
    return typeof workspaceId === 'string' ? normalizeBotActivity(botActivities.get(workspaceId) ?? null) : null;
  }

  function readProjectBotAgentStatus(workspaceId) {
    return typeof workspaceId === 'string' ? botAgentStatuses.get(workspaceId) : undefined;
  }

  function readProjectBotRecovery(workspaceId) {
    return typeof workspaceId === 'string' ? (botRecoveryStatus.get(workspaceId) ?? null) : null;
  }

  function needsProjectBotRecoveryAttention(workspaceId) {
    return typeof workspaceId === 'string' && botRecoveryAttention.get(workspaceId) === true;
  }

  function canHandleChatSend({ mode = 'chat', hasResourceFeedback = false } = {}) {
    if (!isAvailable() || hasResourceFeedback) return false;
    const normalized = mode || 'chat';
    return normalized === 'chat' || normalized === 'plan' || normalized === 'goal';
  }

  function canHandleGoalPlan(plan) {
    return Boolean(
      isAvailable()
      && plan
      && !plan.delegationOrigin
      && !plan.parentPlanId,
    );
  }

  function ownsGoalPlan(planId) {
    return typeof planId === 'string' && activeGoals.has(planId);
  }

  function ownsStream(streamId) {
    return typeof streamId === 'string' && activeStreams.has(streamId);
  }

  function ownsPermission(toolCallId) {
    return typeof toolCallId === 'string' && pendingPermissions.has(toolCallId);
  }

  function sendToStreamSurface(record, method, params) {
    const wc = record?.webContents;
    if (wc && typeof wc.send === 'function' && isUiSenderReady(wc)) {
      wc.send(method, params);
      return;
    }
    broadcast?.(method, params);
  }

  function clearStreamPermissions(streamId) {
    for (const [toolCallId, ownerStreamId] of pendingPermissions.entries()) {
      if (ownerStreamId === streamId) {
        pendingPermissions.delete(toolCallId);
      }
    }
  }

  function settleStream(streamId, outcome) {
    const record = activeStreams.get(streamId);
    if (!record) return;
    activeStreams.delete(streamId);
    clearStreamPermissions(streamId);
    record.resolve?.(outcome);
  }

  const workspaceNotificationChannels = new Map([
    ['presence.changed', 'project-agent:presence-changed'],
    ['vault.changed', 'project-agent:vault-changed'],
    ['page.updated', 'project-agent:page-updated'],
    ['group.chat.changed', 'project-agent:group-chat-changed'],
    ['routine.changed', 'project-agent:routine-changed'],
  ]);

  function handleNotification(method, params) {
    const workspaceChannel = workspaceNotificationChannels.get(method);
    if (workspaceChannel) {
      if (params && typeof params === 'object') broadcast?.(workspaceChannel, params);
      if (method === 'routine.changed') {
        onRoutineChanged?.(params ?? {});
      }
      return;
    }
    if (method === 'fs.dir_changed') {
      if (typeof onFsDirChanged === 'function') {
        onFsDirChanged(params ?? {});
      } else {
        const dirPath = typeof params?.dirPath === 'string' && params.dirPath
          ? params.dirPath
          : (typeof params?.dir === 'string' ? params.dir : '');
        if (dirPath) broadcast?.('fs:dir-changed', { dirPath });
      }
      return;
    }
    if (method === 'resource_edit.changed') {
      if (typeof onResourceEditChanged === 'function') {
        onResourceEditChanged(params ?? {});
      } else if (params && typeof params === 'object') {
        const { senderIds: _senderIds, ...notice } = params;
        broadcast?.('resource-edit:changed', notice);
      }
      return;
    }
    if (method === 'classic.conversations.changed') {
      onConversationsChanged?.(params ?? {});
      return;
    }
    if (method === 'project.matter.changed') {
      const { workspaceId, matterId, revision } = params ?? {};
      if (typeof workspaceId === 'string' && workspaceId && typeof matterId === 'string' && matterId
        && Number.isSafeInteger(revision) && revision > 0) {
        broadcast?.('project-agent:matter-changed', { workspaceId, matterId, revision });
      }
      return;
    }
    if (method === 'project.bot.globalPreferences.changed') {
      void refreshGlobalBotPreferences().catch(() => {});
      return;
    }
    if (method === 'workspace.botTeams.changed') {
      void refreshBotTeams().catch(() => {});
      return;
    }

    if (method === 'project.bot.changed') {
      const workspaceIds = Array.isArray(params?.workspaceIds)
        ? params.workspaceIds.filter((id) => typeof id === 'string' && id)
        : [];
      pushBotChanges(workspaceIds, params?.memoryPolicyChanged === true);
      return;
    }

    if (method === 'project.bot.conversationChanged') {
      const workspaceIds = Array.isArray(params?.workspaceIds)
        ? params.workspaceIds.filter((id) => typeof id === 'string' && id)
        : (typeof params?.workspaceId === 'string' && params.workspaceId ? [params.workspaceId] : []);
      if (workspaceIds.length > 0) {
        broadcast?.('project-agent:conversation-changed', { workspaceIds });
      }
      onProjectBotConversationChanged?.({
        workspaceId: typeof params?.workspaceId === 'string' ? params.workspaceId : (workspaceIds[0] ?? ''),
        conversationId: typeof params?.conversationId === 'string' ? params.conversationId : null,
      });
      return;
    }

    if (method === 'project.bot.activity') {
      const rawActivity = params?.activity && typeof params.activity === 'object'
        ? params.activity
        : (params && typeof params === 'object' && typeof params.workspaceId === 'string' ? params : null);
      const activity = normalizeBotActivity(rawActivity);
      const workspaceId = typeof params?.workspaceId === 'string'
        ? params.workspaceId
        : (typeof activity?.workspaceId === 'string' ? activity.workspaceId : '');
      if (workspaceId && activity) {
        if (activity.phase === 'disposed') {
          botActivities.delete(workspaceId);
        } else {
          botActivities.set(workspaceId, activity);
        }
      }
      if (workspaceId && typeof params?.status === 'string') {
        botAgentStatuses.set(workspaceId, params.status);
      }
      if (activity) {
        broadcast?.('project-agent:activity', activity);
      }
      return;
    }

    if (method === 'runtime.install.progress') {
      broadcast?.('runtime:install-progress', params ?? {});
      return;
    }

    if (method === 'project.bot.obligationGrants') {
      broadcast?.('project-agent:obligation-grants', params ?? {});
      return;
    }

    if (method === 'llm.providers.changed') {
      broadcast?.('llm:providers:changed', params ?? {});
      void warmLlmProvidersCache().catch(() => {});
      onLlmProvidersChanged?.(params ?? {});
      return;
    }

    if (method === 'settings.changed') {
      const nextSettings = params?.settings && typeof params.settings === 'object' ? params.settings : null;
      const mirror = applySettingsSnapshot(nextSettings, params?.mirror ?? null);
      onSettingsChanged?.({
        partial: params?.partial && typeof params.partial === 'object' ? params.partial : {},
        settings: getCachedSettings(),
        mirror,
      });
      return;
    }

    if (method === 'workspaces.changed') {
      if (Array.isArray(params?.workspaces)) {
        cachedWorkspaces = structuredClone(params.workspaces);
      }
      if (params && Object.prototype.hasOwnProperty.call(params, 'activeWorkspace')) {
        cachedActiveWorkspace = typeof params.activeWorkspace === 'string' && params.activeWorkspace.trim()
          ? params.activeWorkspace.trim()
          : null;
      }
      broadcast?.('workspaces:changed', params ?? {});
      onWorkspacesChanged?.(params ?? {});
      return;
    }

    if (method === 'llm.oauth.refreshed') {
      broadcast?.('llm:oauth:refreshed', params ?? {});
      void warmLlmProvidersCache().catch(() => {});
      return;
    }

    if (method === 'llm.oauth.prompt') {
      const prompt = params && typeof params === 'object' ? params : null;
      const authUrl = typeof prompt?.authorizationUrl === 'string' ? prompt.authorizationUrl : null;
      if (authUrl && isAllowedExternalOAuthUrl(authUrl)) {
        activeOAuthPromptUrl = authUrl;
        void Promise.resolve(openExternal?.(authUrl)).catch(() => {});
      }
      if (prompt?.flow === 'device' && typeof prompt.userCode === 'string' && prompt.userCode) {
        try { writeClipboard?.(prompt.userCode); } catch { /* best-effort */ }
        const pendingPayload = {
          userCode: prompt.userCode,
          verificationUrl: authUrl,
          expiresAt: prompt.expiresAt ?? null,
        };
        if (sendOAuthEvent && activeOAuthCaller) {
          sendOAuthEvent(activeOAuthCaller, 'llm:oauth:pending', pendingPayload);
        } else {
          broadcast?.('llm:oauth:pending', pendingPayload);
        }
      }
      broadcast?.('llm:oauth:prompt', prompt ?? {});
      return;
    }

    if (method === 'llm.oauth.authorized') {
      if (sendOAuthEvent && activeOAuthCaller) {
        sendOAuthEvent(activeOAuthCaller, 'llm:oauth:authorized');
      } else {
        broadcast?.('llm:oauth:authorized');
      }
      return;
    }

    if (method === 'llm.oauth.completed') {
      const sessionId = typeof params?.sessionId === 'string' ? params.sessionId : null;
      const result = {
        success: true,
        provider: params?.provider ?? null,
        models: Array.isArray(params?.models) ? params.models : null,
      };
      activeOAuthPromptUrl = null;
      broadcast?.('llm:oauth:completed', params ?? {});
      void warmLlmProvidersCache().catch(() => {});
      if (sessionId) {
        const waiter = pendingOAuthWaiters.get(sessionId);
        if (waiter) {
          pendingOAuthWaiters.delete(sessionId);
          if (waiter.caller === activeOAuthCaller) activeOAuthCaller = null;
          waiter.resolve(result);
        } else {
          earlyOAuthResults.set(sessionId, result);
        }
      }
      return;
    }

    if (method === 'llm.oauth.failed') {
      const sessionId = typeof params?.sessionId === 'string' ? params.sessionId : null;
      const result = {
        success: false,
        error: typeof params?.message === 'string' && params.message
          ? params.message
          : (typeof params?.code === 'string' && params.code ? params.code : 'oauth_login_failed'),
      };
      activeOAuthPromptUrl = null;
      broadcast?.('llm:oauth:failed', params ?? {});
      if (sessionId) {
        const waiter = pendingOAuthWaiters.get(sessionId);
        if (waiter) {
          pendingOAuthWaiters.delete(sessionId);
          if (waiter.caller === activeOAuthCaller) activeOAuthCaller = null;
          waiter.resolve(result);
        } else {
          earlyOAuthResults.set(sessionId, result);
        }
      }
      return;
    }

    if (method === 'mcp.oauth.prompt') {
      const prompt = params && typeof params === 'object' ? params : null;
      const authUrl = typeof prompt?.authorizationUrl === 'string' ? prompt.authorizationUrl : null;
      if (authUrl && isAllowedExternalOAuthUrl(authUrl)) {
        void Promise.resolve(openExternal?.(authUrl)).catch(() => {});
      }
      return;
    }

    if (method === 'mcp.oauth.completed') {
      const sessionId = typeof params?.sessionId === 'string' ? params.sessionId : null;
      const payload = params && typeof params === 'object' ? params : { ok: true, oauth: 'connected' };
      if (sessionId) {
        const waiter = pendingMcpOAuthWaiters.get(sessionId);
        if (waiter) {
          pendingMcpOAuthWaiters.delete(sessionId);
          waiter.resolve(payload);
        } else {
          earlyMcpOAuthResults.set(sessionId, { ok: true, payload });
        }
      }
      return;
    }

    if (method === 'mcp.oauth.failed') {
      const sessionId = typeof params?.sessionId === 'string' ? params.sessionId : null;
      const message = typeof params?.message === 'string' && params.message
        ? params.message
        : (typeof params?.code === 'string' && params.code ? params.code : 'mcp_oauth_failed');
      if (sessionId) {
        const waiter = pendingMcpOAuthWaiters.get(sessionId);
        if (waiter) {
          pendingMcpOAuthWaiters.delete(sessionId);
          waiter.reject(new Error(message));
        } else {
          earlyMcpOAuthResults.set(sessionId, { ok: false, error: message });
        }
      }
      return;
    }

    if (method === 'goalPlans:changed') {
      if (typeof onGoalPlanChanged === 'function') {
        onGoalPlanChanged(params);
      } else {
        broadcast?.(method, params);
      }
      return;
    }

    if (method === 'goalRunner:changed') {
      const planId = typeof params?.planId === 'string' ? params.planId : '';
      const eventType = params?.type;
      if (eventType === 'goalRunner:streamStarted' && typeof params?.streamId === 'string' && params.streamId) {
        if (planId) activeGoals.add(planId);
        if (!activeStreams.has(params.streamId)) {
          let resolveTick;
          const tickPromise = new Promise((resolve) => {
            resolveTick = resolve;
          });
          activeStreams.set(params.streamId, {
            streamId: params.streamId,
            conversationId: params?.conversationId ?? null,
            webContents: null,
            startedAt: typeof params?.startedAt === 'number' ? params.startedAt : Date.now(),
            accumulatedText: '',
            isGoalTick: true,
            promise: tickPromise,
            resolve: resolveTick,
          });
        }
      } else if (planId) {
        if (eventType === 'goalRunner:started' || eventType === 'goalRunner:resumed') {
          activeGoals.add(planId);
        } else if (
          eventType === 'goalRunner:completed'
          || eventType === 'goalRunner:paused'
          || eventType === 'goalRunner:cleared'
          || eventType === 'goalRunner:failed'
          || eventType === 'goalRunner:blocked'
        ) {
          activeGoals.delete(planId);
        }
      }
      broadcast?.(method, params);
      return;
    }

    if (method === 'chat:stream:active-changed') {
      broadcast?.(method, params);
      return;
    }

    if (method === 'chat:stream:compaction' || method === 'chat:compaction') {
      const conversationId = typeof params?.conversationId === 'string' ? params.conversationId : '';
      const streamId = typeof params?.streamId === 'string' ? params.streamId : '';
      const manual = params?.manual ?? true;
      const normalizedPayload = {
        ...(params && typeof params === 'object' ? params : {}),
        manual,
      };
      if (conversationId && streamId) {
        if (params?.stage === 'start') {
          activeCompactions.set(conversationId, streamId);
          compactionRegistry?.beginCompaction?.({ conversationId, streamId, manual });
        } else if (params?.stage === 'progress') {
          compactionRegistry?.updateCompactionProgress?.({
            conversationId,
            streamId,
            percent: params?.percent ?? null,
          });
        } else if (params?.stage === 'failed') {
          activeCompactions.delete(conversationId);
          compactionRegistry?.failCompaction?.({
            conversationId,
            streamId,
            errorCode: params?.errorCode,
            message: params?.message,
            budget: params?.budget ?? null,
          });
        } else if (params?.stage === 'done' || params?.stage === 'idle') {
          activeCompactions.delete(conversationId);
          compactionRegistry?.endCompaction?.({ conversationId, streamId });
        }
      }
      broadcast?.('chat:compaction', normalizedPayload);
      return;
    }

    if (!STREAM_FORWARD_CHANNELS.has(method)) return;

    const streamId = params?.streamId;
    const record = typeof streamId === 'string' ? activeStreams.get(streamId) : null;

    if (method === 'chat:stream:delta' && record && typeof params?.content === 'string') {
      record.accumulatedText += params.content;
    } else if (method === 'chat:stream:tool-result' && record && Array.isArray(params?.evidenceRefs)) {
      for (const ref of params.evidenceRefs) {
        if (typeof ref === 'string' && ref && !record.evidenceRefs.includes(ref)) {
          record.evidenceRefs.push(ref);
        }
      }
    } else if (method === 'chat:stream:permission-request') {
      const toolCallId = params?.call?.toolCallId;
      if (typeof toolCallId === 'string' && typeof streamId === 'string') {
        pendingPermissions.set(toolCallId, streamId);
      }
    } else if (method === 'chat:stream:permission-settled') {
      const toolCallIds = Array.isArray(params?.toolCallIds) ? params.toolCallIds : [];
      for (const toolCallId of toolCallIds) {
        pendingPermissions.delete(toolCallId);
      }
    }

    if (record) {
      sendToStreamSurface(record, method, params);
    } else {
      broadcast?.(method, params);
    }

    if (method === 'chat:stream:done') {
      settleStream(streamId, {
        ok: true,
        status: params?.reason === 'requested_user_input' ? 'requested_user_input' : 'completed',
        terminalStatus: 'done',
        streamId,
        conversationId: params?.conversationId ?? record?.conversationId ?? null,
        text: record?.accumulatedText ?? '',
        evidenceRefs: [...(record?.evidenceRefs ?? [])],
        usage: params?.usage ?? null,
        lifetimeUsage: params?.lifetimeUsage ?? null,
        contextAccounting: params?.contextAccounting ?? null,
        reason: params?.reason ?? null,
        requestedUserInput: params?.reason === 'requested_user_input',
        aborted: false,
      });
    } else if (method === 'chat:stream:error') {
      settleStream(streamId, {
        ok: false,
        status: 'error',
        terminalStatus: 'error',
        streamId,
        conversationId: params?.conversationId ?? record?.conversationId ?? null,
        text: record?.accumulatedText ?? '',
        evidenceRefs: [...(record?.evidenceRefs ?? [])],
        usage: params?.usage ?? null,
        lifetimeUsage: params?.lifetimeUsage ?? null,
        error: params?.error ?? 'peer_core_stream_error',
        streamFailure: params?.streamFailure ?? null,
        aborted: false,
      });
    } else if (method === 'chat:stream:aborted') {
      settleStream(streamId, {
        ok: false,
        status: 'aborted',
        terminalStatus: 'aborted',
        streamId,
        conversationId: params?.conversationId ?? record?.conversationId ?? null,
        text: record?.accumulatedText ?? '',
        evidenceRefs: [...(record?.evidenceRefs ?? [])],
        aborted: true,
      });
    }
  }

  function handleUnexpectedExit() {
    clearProjectBotHostState('unexpected_exit');
    activeGoals.clear();
    activeOAuthPromptUrl = null;
    activeOAuthCaller = null;
    if (pendingOAuthWaiters.size > 0) {
      const waiters = [...pendingOAuthWaiters.values()];
      pendingOAuthWaiters.clear();
      earlyOAuthResults.clear();
      for (const waiter of waiters) {
        waiter.resolve({ success: false, error: 'peer_core_exited_unexpectedly' });
      }
    }
    if (pendingMcpOAuthWaiters.size > 0) {
      const waiters = [...pendingMcpOAuthWaiters.values()];
      pendingMcpOAuthWaiters.clear();
      earlyMcpOAuthResults.clear();
      for (const waiter of waiters) {
        waiter.reject(new Error('peer_core_exited_unexpectedly'));
      }
    }
    for (const [conversationId, streamId] of activeCompactions.entries()) {
      compactionRegistry?.endCompaction?.({ conversationId, streamId });
    }
    activeCompactions.clear();
    if (activeStreams.size === 0) return;
    const entries = [...activeStreams.entries()];
    activeStreams.clear();
    pendingPermissions.clear();

    for (const [streamId, record] of entries) {
      const payload = {
        streamId,
        conversationId: record.conversationId,
        error: 'peer_core_exited_unexpectedly',
        streamFailure: { code: 'peer_core_exited_unexpectedly' },
      };
      sendToStreamSurface(record, 'chat:stream:error', payload);
      record.resolve?.({
        ok: false,
        status: 'error',
        terminalStatus: 'error',
        streamId,
        conversationId: record.conversationId,
        text: record.accumulatedText,
        error: 'peer_core_exited_unexpectedly',
        streamFailure: payload.streamFailure,
        aborted: false,
      });
    }

    broadcast?.('chat:stream:active-changed', {
      conversationIds: [],
      streams: [],
    });
  }

  function createHostHandlers() {
    return {
      'host.capability.execute': async (params = {}) => {
        const toolHost = typeof getLocalToolHost === 'function'
          ? getLocalToolHost(params.workspacePath)
          : null;
        if (!toolHost || typeof toolHost.execute !== 'function') {
          return {
            status: 'failed',
            output: { error: 'local_tool_host_not_ready' },
            error: { code: 'local_tool_host_not_ready', message: 'Local tool host is not ready' },
            artifacts: [],
          };
        }
        const toolCallId = params.toolCallId || `ext-${randomUUID()}`;
        const localApproval = {
          grantId: `peer-core-${randomUUID()}`,
          toolCallId,
          granted: true,
          duration: 'once',
          scope: params.capabilityId || params.alias || 'external',
          reason: 'peer_core_authorized',
          decidedAt: new Date().toISOString(),
        };
        const executionResult = await toolHost.execute(
          {
            call: {
              id: toolCallId,
              toolCallId,
              name: params.alias || params.capabilityId,
              capabilityId: params.capabilityId,
              arguments: params.arguments ?? {},
            },
          },
          {
            conversationId: params.conversationId,
            workspaceRoot: params.workspacePath,
            toolContext: {
              conversationId: params.conversationId,
              workspacePath: params.workspacePath,
            },
            localApproval,
            requestPermission: async () => ({
              granted: true,
              grant: localApproval,
              reason: 'peer_core_authorized',
            }),
            source: 'peer_core_external_provider',
          },
        );
        return normalizeHostToolOutcome(executionResult);
      },
      'host.goal.prepareWorkspace': async (params = {}) => (
        typeof prepareGoalWorkspace === 'function'
          ? await prepareGoalWorkspace(params)
          : { workspacePath: null }
      ),
      'host.goal.runVisualVerification': async (params = {}) => (
        typeof runVisualVerification === 'function'
          ? await runVisualVerification(params)
          : { required: false, passed: true, report: null }
      ),
    };
  }

  async function send(params = {}, webContents = null) {
    const client = activeClient();
    if (!client) {
      throw new Error('peer_core_not_ready');
    }
    const streamId = params.streamId;
    const conversationId = params.conversationId;
    if (!streamId || !conversationId || !params.assistantMessageId) {
      throw new Error('classic_core_bridge_invalid_send_params');
    }

    let resolveOutcome;
    const outcomePromise = new Promise((resolve) => {
      resolveOutcome = resolve;
    });

    const record = {
      streamId,
      conversationId,
      assistantMessageId: params.assistantMessageId ?? null,
      webContents,
      startedAt: Date.now(),
      accumulatedText: '',
      evidenceRefs: [],
      promise: outcomePromise,
      resolve: resolveOutcome,
    };
    activeStreams.set(streamId, record);

    try {
      const reminders = Array.isArray(params.runtimeReminders)
        ? params.runtimeReminders
            .map((r, index) => {
              if (typeof r === 'string' && r.trim()) {
                return { id: `runtime-reminder-${index + 1}`, content: r.trim() };
              }
              if (typeof r?.id === 'string' && typeof r?.content === 'string') {
                return { id: r.id, content: r.content };
              }
              return null;
            })
            .filter(Boolean)
        : [];
      await client.request('classic.chat.send', {
        conversationId,
        streamId,
        assistantMessageId: params.assistantMessageId,
        workspacePath: params.workspacePath,
        mode: params.mode || 'chat',
        ...(params.modelProviderId ? { modelProviderId: params.modelProviderId } : {}),
        ...(params.effort ? { effort: params.effort } : {}),
        fastMode: Boolean(params.fastMode),
        persistModelSelection: Boolean(params.persistModelSelection),
        resumeInterruptedReply: Boolean(params.resumeInterruptedReply),
        ...(reminders.length > 0 ? { runtimeReminders: reminders } : {}),
        ...(params.permissionPolicy && typeof params.permissionPolicy === 'object'
          ? { permissionPolicy: params.permissionPolicy }
          : {}),
        ...(Array.isArray(params.configInstructions) ? { configInstructions: params.configInstructions } : {}),
        ...(Array.isArray(params.contextAttachments) && params.contextAttachments.length > 0
          ? { contextAttachments: params.contextAttachments }
          : {}),
        ...(Array.isArray(params.attachmentContext) && params.attachmentContext.length > 0
          ? { attachmentContext: params.attachmentContext }
          : {}),
        ...(Array.isArray(params.contextExtensions) && params.contextExtensions.length > 0
          ? { contextExtensions: params.contextExtensions }
          : {}),
        ...(Array.isArray(params.allowlist) ? { allowlist: params.allowlist } : {}),
        ...(Number.isInteger(params.maxTurns) ? { maxTurns: params.maxTurns } : {}),
      });
    } catch (error) {
      const errorMessage = error instanceof Error ? error.message : String(error);
      if (activeStreams.has(streamId)) {
        const errPayload = {
          streamId,
          conversationId,
          error: errorMessage,
          streamFailure: { code: errorMessage },
        };
        sendToStreamSurface(record, 'chat:stream:error', errPayload);
        settleStream(streamId, {
          ok: false,
          status: 'error',
          terminalStatus: 'error',
          streamId,
          conversationId,
          text: '',
          error: errorMessage,
          streamFailure: errPayload.streamFailure,
          aborted: false,
        });
      }
    }

    return outcomePromise;
  }

  async function abort(streamId) {
    const client = activeClient();
    if (!client) return { aborted: false };
    try {
      return await client.request('classic.chat.abort', { streamId });
    } catch (error) {
      logger?.warn?.('[peer-core] abort failed:', error?.message || error);
      return { aborted: false };
    }
  }

  async function reattach(input = {}) {
    const client = activeClient();
    if (!client) return null;
    try {
      return await client.request('classic.chat.reattach', {
        ...(input.streamId ? { streamId: input.streamId } : {}),
        ...(input.conversationId ? { conversationId: input.conversationId } : {}),
      });
    } catch (error) {
      logger?.warn?.('[peer-core] reattach failed:', error?.message || error);
      return null;
    }
  }

  function listActiveSync() {
    const conversationIds = [];
    const seen = new Set();
    const streams = [];
    for (const [streamId, record] of activeStreams.entries()) {
      if (record.conversationId && !seen.has(record.conversationId)) {
        seen.add(record.conversationId);
        conversationIds.push(record.conversationId);
      }
      streams.push({
        streamId,
        conversationId: record.conversationId,
        startedAt: record.startedAt,
      });
    }
    return { conversationIds, streams };
  }

  function getActiveStreamsForConversation(conversationId) {
    if (typeof conversationId !== 'string' || !conversationId) return [];
    const matching = [];
    for (const [streamId, record] of activeStreams.entries()) {
      if (record.conversationId === conversationId) {
        matching.push({
          streamId,
          conversationId: record.conversationId,
          assistantMessageId: record.assistantMessageId ?? null,
          startedAt: record.startedAt,
        });
      }
    }
    return matching;
  }

  async function compact(params = {}) {
    const client = activeClient();
    if (!client) {
      throw new Error('peer_core_not_ready');
    }
    return client.request('classic.chat.compact', {
      conversationId: params.conversationId,
      ...(params.streamId ? { streamId: params.streamId } : {}),
      ...(params.workspacePath ? { workspacePath: params.workspacePath } : {}),
      ...(params.modelProviderId ? { modelProviderId: params.modelProviderId } : {}),
      ...(params.effort ? { effort: params.effort } : {}),
    }, { timeoutMs: 120_000 });
  }

  function resolvePermissionGrant(toolCallId, grant) {
    if (!ownsPermission(toolCallId)) return false;
    const client = activeClient();
    if (!client) return false;
    const decision = grant?.granted
      ? (grant?.duration === 'session' ? 'approve_session' : 'approve')
      : 'deny';
    pendingPermissions.delete(toolCallId);
    void client.request('classic.permission.decide', {
      toolCallId,
      decision,
    }).catch((error) => {
      logger?.warn?.('[peer-core] permission decide failed:', error?.message || error);
    });
    return true;
  }

  async function setLocalAccessLevel(accessLevel) {
    const client = activeClient();
    if (!client) return null;
    try {
      return await client.request('classic.access.set', { accessLevel });
    } catch (error) {
      logger?.warn?.('[peer-core] access sync failed:', error?.message || error);
      return null;
    }
  }

  function forceCompleteConversationStreams(conversationId) {
    if (!conversationId) return { released: Promise.resolve() };
    const waiters = [];
    for (const [streamId, record] of activeStreams.entries()) {
      if (record.conversationId === conversationId) {
        if (record.promise) waiters.push(record.promise);
        void abort(streamId);
      }
    }
    return {
      released: Promise.all(waiters.map((promise) => promise.catch(() => null))),
    };
  }

  async function startGoalRunner(planId, options = {}) {
    const client = activeClient();
    if (!client) throw new Error('peer_core_not_ready');
    const timeoutMs = options?.awaitIdle ? 600_000 : 60_000;
    return client.request('classic.goal.start', {
      planId,
      ...(options && Object.keys(options).length > 0 ? { options } : {}),
    }, { timeoutMs });
  }

  async function resumeGoalRunner(planId, options = {}) {
    const client = activeClient();
    if (!client) throw new Error('peer_core_not_ready');
    const timeoutMs = options?.awaitIdle ? 600_000 : 60_000;
    return client.request('classic.goal.resume', {
      planId,
      ...(options && Object.keys(options).length > 0 ? { options } : {}),
    }, { timeoutMs });
  }

  async function pauseGoalRunner(planId, reason) {
    const client = activeClient();
    if (!client) throw new Error('peer_core_not_ready');
    return client.request('classic.goal.pause', {
      planId,
      ...(typeof reason === 'string' && reason.trim() ? { reason: reason.trim() } : {}),
    });
  }

  async function clearGoalRunner(planId, reason) {
    const client = activeClient();
    if (!client) throw new Error('peer_core_not_ready');
    return client.request('classic.goal.clear', {
      planId,
      ...(typeof reason === 'string' && reason.trim() ? { reason: reason.trim() } : {}),
    });
  }

  async function getGoalRunnerState(planId) {
    const client = activeClient();
    if (!client) throw new Error('peer_core_not_ready');
    return client.request('classic.goal.getState', { planId });
  }

  function requireClient() {
    const client = activeClient();
    if (!client) throw new Error('peer_core_not_ready');
    return client;
  }

  async function listConversations(params = {}) {
    const wantsPage = params?.paginated === true || params?.limit != null || params?.cursor != null;
    return requireClient().request('classic.conversations.list', {
      ...(params?.workspacePath !== undefined ? { workspacePath: params.workspacePath } : {}),
      ...(params?.status !== undefined ? { status: params.status } : {}),
      ...(Array.isArray(params?.roles) ? { roles: params.roles } : {}),
      ...(params?.includeMessageCount !== undefined ? { includeMessageCount: params.includeMessageCount } : {}),
      ...(params?.limit != null ? { limit: params.limit } : {}),
      ...(params?.cursor != null ? { cursor: params.cursor } : {}),
      paginated: wantsPage,
    });
  }

  async function searchConversations(params = {}) {
    return requireClient().request('classic.conversations.search', {
      ...(params?.query !== undefined ? { query: params.query } : {}),
      ...(params?.workspacePath !== undefined ? { workspacePath: params.workspacePath } : {}),
      ...(params?.status !== undefined ? { status: params.status } : {}),
      ...(Array.isArray(params?.roles) ? { roles: params.roles } : {}),
      ...(params?.limit != null ? { limit: params.limit } : {}),
      includeWorkspaceNameMatch: Boolean(params?.includeWorkspaceNameMatch),
    });
  }

  async function createConversation(params = {}) {
    return requireClient().request('classic.conversations.create', params || {});
  }

  async function getConversation({ id, limit, before, full } = {}) {
    return requireClient().request('classic.conversations.get', {
      id,
      ...(limit != null ? { limit } : {}),
      ...(typeof before === 'string' && before ? { before } : {}),
      ...(full === true ? { full: true } : {}),
    });
  }

  async function updateConversationTitle({ id, title, source } = {}) {
    return requireClient().request('classic.conversations.updateTitle', {
      id,
      title,
      ...(typeof source === 'string' ? { source } : {}),
    });
  }

  async function updateConversationMode({ id, mode } = {}) {
    return requireClient().request('classic.conversations.updateMode', { id, mode });
  }

  async function updateConversationFastMode({ id, fastMode } = {}) {
    return requireClient().request('classic.conversations.updateFastMode', {
      id,
      fastMode: Boolean(fastMode),
    });
  }

  async function updateConversationPreferredExecutionIsolation({ id, preferredExecutionIsolation } = {}) {
    return requireClient().request('classic.conversations.updatePreferredExecutionIsolation', {
      id,
      preferredExecutionIsolation,
    });
  }

  async function updateConversationModelEffort({ id, effort, modelProviderId, model } = {}) {
    return requireClient().request('classic.conversations.updateModelEffort', {
      id,
      ...(effort !== undefined ? { effort } : {}),
      ...(modelProviderId !== undefined ? { modelProviderId } : {}),
      ...(model !== undefined ? { model } : {}),
    });
  }

  async function appendConversationMessage({ id, message } = {}) {
    return requireClient().request('classic.conversations.appendMessage', { id, message });
  }

  async function updateConversationLastMessage({ id, content } = {}) {
    return requireClient().request('classic.conversations.updateLastMessage', { id, content });
  }

  async function replaceConversationMessages({ id, messages, allowEmpty = false } = {}) {
    return requireClient().request('classic.conversations.replaceMessages', {
      id,
      messages,
      allowEmpty: Boolean(allowEmpty),
    });
  }

  async function archiveConversation({ id } = {}) {
    return requireClient().request('classic.conversations.archive', { id });
  }

  async function restoreConversation({ id } = {}) {
    return requireClient().request('classic.conversations.restore', { id });
  }

  async function pinConversation({ id } = {}) {
    return requireClient().request('classic.conversations.pin', { id });
  }

  async function unpinConversation({ id } = {}) {
    return requireClient().request('classic.conversations.unpin', { id });
  }

  async function reorderPinnedConversations({ ids } = {}) {
    return requireClient().request('classic.conversations.reorderPinned', { ids: ids || [] });
  }

  async function autoArchiveConversations({ before, excludeIds = [] } = {}) {
    return requireClient().request('classic.conversations.autoArchive', {
      before: before || '',
      excludeIds: Array.isArray(excludeIds) ? excludeIds : [],
    });
  }

  async function deleteConversation(payload) {
    const id = typeof payload === 'string' ? payload : payload?.id;
    return requireClient().request('classic.conversations.delete', { id });
  }

  async function addConversationUsage({ id, usage } = {}) {
    return requireClient().request('classic.conversations.addUsage', { id, usage: usage || {} });
  }

  async function markConversationRead(conversationId) {
    if (!isAvailable() || typeof conversationId !== 'string' || !conversationId) return null;
    return requireClient().request('classic.conversations.markRead', { id: conversationId });
  }

  async function chatContextRestored(params = {}) {
    return requireClient().request('classic.chat.context_restored', params || {}, { timeoutMs: 30_000 });
  }

  async function conversationBrowserPartition(conversationId) {
    return requireClient().request('conversation.browser_partition', { conversationId });
  }

  async function routineBootstrap() {
    return requireClient().request('routine.bootstrap', {});
  }

  async function routineList(params = {}) {
    const res = await requireClient().request('routine.list_compatibility', params || {});
    if (res && res.ok === false) throw new Error(res.code || 'automation_list_failed');
    return Array.isArray(res?.items) ? res.items : [];
  }

  async function routineGet(params = {}) {
    const res = await requireClient().request('routine.get_compatibility', params || {});
    if (res && res.ok === false) throw new Error(res.code || 'automation_get_failed');
    return res?.item ?? null;
  }

  async function routineCreate(params = {}) {
    const req = params && typeof params === 'object' && params.definition && typeof params.definition === 'object'
      ? params
      : { definition: params || {} };
    const res = await requireClient().request('routine.create_compatibility', req);
    if (res && res.ok === false) throw new Error(res.code || 'automation_create_failed');
    return res?.definition ?? res;
  }

  async function routineUpdate(params = {}) {
    const res = await requireClient().request('routine.update_compatibility', params || {});
    if (res && res.ok === false) throw new Error(res.code || 'automation_update_failed');
    return res?.definition ?? res;
  }

  async function routineListRuns(params = {}) {
    const res = await requireClient().request('routine.runs_compatibility', params || {});
    if (res && res.ok === false) throw new Error(res.code || 'automation_runs_list_failed');
    return Array.isArray(res?.items) ? res.items : [];
  }

  async function routineGetRun(params = {}) {
    const res = await requireClient().request('routine.get_run_compatibility', params || {});
    if (res && res.ok === false) throw new Error(res.code || 'automation_run_get_failed');
    return res?.item ?? null;
  }

  async function routineRunNow(params = {}) {
    const res = await requireClient().request('routine.run_now_compatibility', params || {});
    if (res && res.ok === false) throw new Error(res.code || 'automation_run_now_failed');
    return res?.run ?? res;
  }

  async function routineRetryRun(params = {}) {
    const res = await requireClient().request('routine.retry_run_compatibility', params || {});
    if (res && res.ok === false) throw new Error(res.code || 'automation_run_retry_failed');
    return res?.run ?? res;
  }

  async function routineCancelRun(params = {}) {
    const res = await requireClient().request('routine.cancel_compatibility', params || {});
    if (res && res.ok === false) throw new Error(res.code || 'automation_run_cancel_failed');
    return res?.run ?? res;
  }

  async function routineSetPaused(params = {}) {
    const res = await requireClient().request('routine.set_runtime_paused', params || {});
    if (res && res.ok === false) throw new Error(res.code || 'automation_pause_failed');
    return routineRuntimeState();
  }

  async function routineRuntimeState() {
    return requireClient().request('routine.runtime_state', {});
  }

  async function routineProposalPropose(params = {}) {
    return requireClient().request('routine.proposal.propose', params || {});
  }

  async function routineProposalAct(params = {}) {
    return requireClient().request('routine.proposal.act', params || {});
  }

  async function projectInlineCanvasRead(params = {}) {
    return requireClient().request('project.inline_canvas.read', params || {});
  }

  async function projectBotReadInputImage(params = {}) {
    return requireClient().request('project.bot.read_input_image', params || {});
  }

  async function attachmentsIngestPath(params = {}) {
    return requireClient().request('attachments.ingest_path', params || {}, { timeoutMs: 60_000 });
  }

  async function projectMemoryExport(params = {}) {
    return requireClient().request('project.memory.export', params || {});
  }

  async function getUsageStats(params = {}) {
    return requireClient().request('classic.usage.stats', params || {});
  }

  async function getUsageDaily(params = {}) {
    return requireClient().request('classic.usage.daily', {
      ...(params?.range ? { range: params.range } : {}),
      ...(params?.now ? { now: params.now } : {}),
      localOffsetMinutes: params?.localOffsetMinutes ?? -new Date().getTimezoneOffset(),
    });
  }

  async function getUsageDay(params = {}) {
    return requireClient().request('classic.usage.day', {
      ...(params?.date ? { date: params.date } : {}),
      ...(params?.now ? { now: params.now } : {}),
      localOffsetMinutes: params?.localOffsetMinutes ?? -new Date().getTimezoneOffset(),
    });
  }

  async function getChannelBudget(params) {
    return requireClient().request('classic.usage.channelBudget', params);
  }

  async function saveChannelBudget(params) {
    return requireClient().request('classic.usage.saveChannelBudget', params);
  }

  async function getUsageCacheHitRate() {
    return requireClient().request('classic.usage.cacheHitRate', {});
  }

  async function listSkills(workspacePaths, { activeWorkspace = null } = {}) {
    return requireClient().request('classic.skills.list', {
      ...(Array.isArray(workspacePaths) ? { workspacePaths } : {}),
      ...(activeWorkspace ? { activeWorkspace } : {}),
    });
  }

  async function getSkillDetail(skillId, workspacePath, { activeWorkspace = null } = {}) {
    return requireClient().request('classic.skills.getDetail', {
      skillId,
      ...(workspacePath !== undefined ? { workspacePath } : {}),
      ...(activeWorkspace ? { activeWorkspace } : {}),
    });
  }

  async function saveSkillFromPrompt(request) {
    return requireClient().request('classic.skills.saveFromPrompt', request);
  }

  async function enableSkill(skillId, workspacePath, { activeWorkspace = null } = {}) {
    return requireClient().request('classic.skills.enable', {
      skillId,
      ...(workspacePath !== undefined ? { workspacePath } : {}),
      ...(activeWorkspace ? { activeWorkspace } : {}),
    });
  }

  async function disableSkill(skillId, workspacePath, { activeWorkspace = null } = {}) {
    return requireClient().request('classic.skills.disable', {
      skillId,
      ...(workspacePath !== undefined ? { workspacePath } : {}),
      ...(activeWorkspace ? { activeWorkspace } : {}),
    });
  }

  async function listAvailableSkills({ sourceRoots = [] } = {}) {
    return requireClient().request('classic.skills.listAvailable', { sourceRoots });
  }

  async function linkSkill(skillId, { sourceRoots = [] } = {}) {
    return requireClient().request('classic.skills.link', { skillId, sourceRoots });
  }

  async function unlinkSkill(skillId) {
    return requireClient().request('classic.skills.unlink', { skillId });
  }

  async function uninstallSkill(skillId, workspacePath, { activeWorkspace = null } = {}) {
    return requireClient().request('classic.skills.uninstall', {
      skillId,
      ...(workspacePath !== undefined ? { workspacePath } : {}),
      ...(activeWorkspace ? { activeWorkspace } : {}),
    });
  }

  async function listInstalledMcp() {
    return requireClient().request('classic.mcp.listInstalled', {});
  }

  async function listMcpCapabilities() {
    return requireClient().request('classic.mcp.listCapabilities', {});
  }

  async function listMcpCredentials() {
    return requireClient().request('classic.mcp.listCredentials', {});
  }

  async function putMcpCredential(item) {
    return requireClient().request('classic.mcp.credential_put', item || {});
  }

  async function deleteMcpCredential(credentialRef) {
    const params = typeof credentialRef === 'string'
      ? { credentialRef }
      : (credentialRef && typeof credentialRef === 'object' ? credentialRef : {});
    return requireClient().request('classic.mcp.credential_delete', params);
  }

  async function upsertMcpServer(item) {
    return requireClient().request('classic.mcp.upsertServer', item || {});
  }

  async function installMcpServer(item) {
    return requireClient().request('classic.mcp.install', item || {});
  }

  async function uninstallMcpServer(serverId) {
    return requireClient().request('classic.mcp.uninstall', { serverId });
  }

  async function setMcpEnabled(serverId, enabled) {
    return requireClient().request('classic.mcp.setEnabled', {
      serverId,
      enabled: Boolean(enabled),
    });
  }

  async function setMcpToolVisibility(serverId, toolName, visible) {
    return requireClient().request('classic.mcp.setToolVisibility', {
      serverId,
      toolName,
      visible: Boolean(visible),
    });
  }

  async function testMcpConnection(params) {
    return requireClient().request('classic.mcp.test_connection', params || {}, { timeoutMs: 45_000 });
  }

  async function refreshMcpManifest(serverId) {
    return requireClient().request('classic.mcp.refresh_manifest', { serverId }, { timeoutMs: 45_000 });
  }

  async function connectAndRegisterMcp(serverUrl, serverName) {
    return requireClient().request(
      'classic.mcp.connect_and_register',
      { serverUrl, serverName },
      { timeoutMs: 45_000 },
    );
  }

  async function readMcpResource(serverId, uri) {
    return requireClient().request(
      'classic.mcp.read_resource',
      { serverId, uri },
      { timeoutMs: 45_000 },
    );
  }

  async function getMcpPrompt(serverId, name, args = {}) {
    return requireClient().request(
      'classic.mcp.get_prompt',
      { serverId, name, arguments: args || {} },
      { timeoutMs: 45_000 },
    );
  }

  async function startMcpOAuth(serverId) {
    const started = await requireClient().request(
      'classic.mcp.oauth_start',
      { serverId },
      { timeoutMs: 45_000 },
    );
    const sessionId = typeof started?.sessionId === 'string' ? started.sessionId : null;
    if (!sessionId) {
      throw new Error('mcp_oauth_session_invalid');
    }
    if (earlyMcpOAuthResults.has(sessionId)) {
      const early = earlyMcpOAuthResults.get(sessionId);
      earlyMcpOAuthResults.delete(sessionId);
      if (early.ok) return early.payload;
      throw new Error(early.error || 'mcp_oauth_failed');
    }
    return new Promise((resolve, reject) => {
      pendingMcpOAuthWaiters.set(sessionId, { resolve, reject });
    });
  }

  async function finishMcpOAuth(serverId, authorizationCode) {
    return requireClient().request(
      'classic.mcp.oauth_finish',
      { serverId, authorizationCode },
      { timeoutMs: 45_000 },
    );
  }

  async function cancelMcpOAuth(params = {}) {
    if (!isAvailable()) return { success: true };
    try {
      return await requireClient().request('classic.mcp.oauth_cancel', params || {});
    } catch {
      return { success: true };
    }
  }

  function isAllowedExternalOAuthUrl(raw) {
    try {
      const parsed = new URL(String(raw ?? ''));
      return parsed.protocol === 'https:';
    } catch {
      return false;
    }
  }

  function updateCachedLlmProviders(list) {
    if (Array.isArray(list)) {
      cachedLlmProviders = list;
    }
    return cachedLlmProviders;
  }

  function getCachedLlmProviders() {
    return [...cachedLlmProviders];
  }

  async function warmLlmProvidersCache() {
    if (!isAvailable()) return cachedLlmProviders;
    const seq = ++cachedLlmProvidersRefreshSeq;
    const list = await requireClient().request('classic.llm.providers.list', {});
    if (seq === cachedLlmProvidersRefreshSeq && Array.isArray(list)) {
      cachedLlmProviders = list;
    }
    return cachedLlmProviders;
  }

  async function listLlmChannels() {
    return requireClient().request('classic.llm.channels.list', {});
  }

  async function listLlmServiceTemplates() {
    return requireClient().request('classic.llm.service_templates.list', {});
  }

  async function listLlmProviders() {
    const seq = ++cachedLlmProvidersRefreshSeq;
    const list = await requireClient().request('classic.llm.providers.list', {});
    if (seq === cachedLlmProvidersRefreshSeq) {
      updateCachedLlmProviders(list);
    }
    return list;
  }

  async function listLlmGroups() {
    return requireClient().request('classic.llm.providers.groups', {});
  }

  async function addLlmProvider(config) {
    const provider = await requireClient().request('classic.llm.providers.add', config || {});
    void warmLlmProvidersCache().catch(() => {});
    return provider;
  }

  async function updateLlmProvider(id, patch) {
    const provider = await requireClient().request('classic.llm.providers.update', { id, patch: patch || {} });
    void warmLlmProvidersCache().catch(() => {});
    return provider;
  }

  async function duplicateLlmProvider(id) {
    const list = await requireClient().request('classic.llm.providers.duplicate', { id });
    return updateCachedLlmProviders(list);
  }

  async function addLlmModel(groupId, patch) {
    const list = await requireClient().request('classic.llm.providers.add_model', { groupId, patch: patch || {} });
    return updateCachedLlmProviders(list);
  }

  async function duplicateLlmModel(id) {
    const list = await requireClient().request('classic.llm.providers.duplicate_model', { id });
    return updateCachedLlmProviders(list);
  }

  async function removeLlmProvider(id) {
    const list = await requireClient().request('classic.llm.providers.remove', { id });
    return updateCachedLlmProviders(list);
  }

  async function removeLlmGroup(groupId) {
    const list = await requireClient().request('classic.llm.providers.remove_group', { groupId });
    return updateCachedLlmProviders(list);
  }

  async function setDefaultLlmProvider(id) {
    const list = await requireClient().request('classic.llm.providers.set_default', { id });
    return updateCachedLlmProviders(list);
  }

  async function testLlmProvider(id) {
    const result = await requireClient().request('classic.llm.providers.test', { id }, { timeoutMs: 30_000 });
    void warmLlmProvidersCache().catch(() => {});
    return result;
  }

  async function listLlmModels(id, force = false) {
    return requireClient().request('classic.llm.models.list', { id, force: Boolean(force) }, { timeoutMs: 45_000 });
  }

  async function fetchLlmModels(config) {
    return requireClient().request('classic.llm.models.fetch', config || {}, { timeoutMs: 45_000 });
  }

  async function backfillLlmPricing() {
    const result = await requireClient().request('classic.llm.pricing.backfill', {}, { timeoutMs: 30_000 });
    if (result?.updated) void warmLlmProvidersCache().catch(() => {});
    return result;
  }

  async function fetchLlmAccountUsage(id, force = false) {
    return requireClient().request('classic.llm.account_usage', { id, force: Boolean(force) }, { timeoutMs: 30_000 });
  }

  async function startLlmOAuth(caller, params = {}) {
    activeOAuthCaller = caller ?? null;
    let started;
    try {
      started = await requireClient().request('classic.llm.oauth.start', params || {}, { timeoutMs: 30_000 });
    } catch (error) {
      if (activeOAuthCaller === caller) activeOAuthCaller = null;
      return { success: false, error: error?.message || 'oauth_login_failed' };
    }
    const sessionId = typeof started?.sessionId === 'string' ? started.sessionId : null;
    if (!sessionId) {
      if (activeOAuthCaller === caller) activeOAuthCaller = null;
      return { success: false, error: 'oauth_session_invalid' };
    }
    if (typeof started.authorizationUrl === 'string' && isAllowedExternalOAuthUrl(started.authorizationUrl)) {
      activeOAuthPromptUrl = started.authorizationUrl;
    }
    if (earlyOAuthResults.has(sessionId)) {
      const result = earlyOAuthResults.get(sessionId);
      earlyOAuthResults.delete(sessionId);
      if (activeOAuthCaller === caller) activeOAuthCaller = null;
      return result;
    }
    return new Promise((resolve) => {
      pendingOAuthWaiters.set(sessionId, { caller: caller ?? null, resolve });
    });
  }

  async function openPendingLlmOAuth() {
    let url = activeOAuthPromptUrl;
    if (!url && isAvailable()) {
      try {
        const pending = await requireClient().request('classic.llm.oauth.pending', {});
        if (typeof pending?.authorizationUrl === 'string') url = pending.authorizationUrl;
      } catch { /* ignore */ }
    }
    if (!url || !isAllowedExternalOAuthUrl(url)) {
      return { success: false, error: 'oauth_pending_url_unavailable' };
    }
    try {
      await openExternal?.(url);
      return { success: true };
    } catch (error) {
      return { success: false, error: error?.message || 'oauth_open_browser_failed' };
    }
  }

  async function cancelLlmOAuth(sessionId = null) {
    activeOAuthPromptUrl = null;
    activeOAuthCaller = null;
    if (!isAvailable()) return { success: true };
    try {
      return await requireClient().request('classic.llm.oauth.cancel', sessionId ? { sessionId } : {});
    } catch {
      return { success: true };
    }
  }

  async function inferLlm(params = {}) {
    return requireClient().request('classic.llm.infer', params || {}, { timeoutMs: 120_000 });
  }

  async function countLlmTokens(params = {}) {
    return requireClient().request('classic.llm.countTokens', params || {}, { timeoutMs: 20_000 });
  }

  async function listLlmCatalog() {
    return requireClient().request('classic.llm.catalog', {});
  }

  async function completeLlmPrompt(params = {}) {
    return requireClient().request('classic.llm.complete', params || {}, { timeoutMs: 60_000 });
  }

  async function fetchLlmQuota(id) {
    return requireClient().request('classic.llm.quota', { id }, { timeoutMs: 25_000 });
  }

  async function projectMemoryPolicy(params = {}) {
    return requireClient().request('project.memory.policy', params || {});
  }

  async function projectMemoryList(params = {}) {
    return requireClient().request('project.memory.list', params || {});
  }

  async function projectMemoryPin(params = {}) {
    return requireClient().request('project.memory.pin', params || {});
  }

  async function projectMemoryCandidatesList(params = {}) {
    return requireClient().request('memory.candidates.list', params);
  }

  async function projectMemoryCandidatesResolve(params = {}) {
    return requireClient().request('memory.candidates.resolve', params);
  }

  async function projectMemoryProposeUndo(params = {}) {
    return requireClient().request('memory.propose.undo', params);
  }
  async function projectMemoryProposeRescope(params = {}) {
    return requireClient().request('memory.propose.rescope', params);
  }

  async function projectMemoryLearnedReceipt(params = {}) {
    return requireClient().request('memory.learned.receipt', params);
  }

  async function projectMemoryPurge(params = {}) {
    return requireClient().request('project.memory.purge', params);
  }
  async function projectMemoryConsolidate(params = {}) {
    return requireClient().request('memory.consolidate', params);
  }
  async function projectMemoryForget(params = {}) {
    return requireClient().request('project.memory.forget', params || {});
  }

  async function projectMemoryRestore(params = {}) {
    return requireClient().request('project.memory.restore', params || {});
  }

  async function projectMemoryEdit(params = {}) {
    return requireClient().request('project.memory.edit', params || {});
  }

  async function projectMemorySetSwitches(params = {}) {
    return requireClient().request('project.memory.setSwitches', params || {});
  }

  async function projectObjectivesList(params = {}) {
    return requireClient().request('project.objectives.list', params || {});
  }

  async function projectObjectivesUpdate(params = {}) {
    return requireClient().request('project.objectives.update', params || {});
  }

  async function projectObjectivesPause(params = {}) {
    return requireClient().request('project.objectives.pause', params || {});
  }

  async function projectObjectivesResume(params = {}) {
    return requireClient().request('project.objectives.resume', params || {});
  }

  async function projectObjectivesDelete(params = {}) {
    return requireClient().request('project.objectives.delete', params || {});
  }

  async function projectProfileReadUnknownOutcomePolicy(params = {}) {
    return requireClient().request('project.profile.readUnknownOutcomePolicy', params || {});
  }

  async function projectProfileSetUnknownOutcomePolicy(params = {}) {
    return requireClient().request('project.profile.setUnknownOutcomePolicy', params || {});
  }

  async function projectProfileReadAvatar(params = {}) {
    return requireClient().request('project.profile.readAvatar', params || {});
  }

  async function projectProfileUpdate(params = {}) {
    return requireClient().request('project.profile.update', params || {});
  }

  async function projectAccessRead(params = {}) {
    return requireClient().request('project.access.read', params || {});
  }

  async function projectAccessUpdate(params = {}) {
    return requireClient().request('project.access.update', params || {});
  }

  async function projectBotMarkRead(params = {}) {
    return requireClient().request('project.bot.markRead', params || {});
  }

  async function projectBotListApprovals(params = {}) {
    return requireClient().request('project.bot.listApprovals', params || {});
  }

  async function projectBotListHistory(params = {}) {
    return requireClient().request('project.bot.listHistory', params || {});
  }

  async function projectBotSearch(params = {}) {
    return requireClient().request('project.bot.search', params || {});
  }

  async function projectBotDiagnostics(params = {}) {
    return requireClient().request('project.bot.diagnostics', params || {});
  }

  async function projectBotContinueHistory(params = {}) {
    return requireClient().request('project.bot.continueHistory', params || {});
  }

  async function projectBotReadInputDraft(params = {}) {
    return requireClient().request('project.bot.readInputDraft', params || {});
  }

  async function projectBotWriteInputDraft(params = {}) {
    return requireClient().request('project.bot.writeInputDraft', params || {}, { timeoutMs: 60_000 });
  }

  async function projectBotReadEvidence(params = {}) {
    return requireClient().request('project.bot.readEvidence', params || {});
  }

  async function projectBotList(params = {}) {
    return requireClient().request('project.bot.list', params || {});
  }

  async function projectBotListAttention(params = {}) {
    return requireClient().request('project.bot.listAttention', params || {});
  }

  async function projectBotGet(params = {}) {
    return requireClient().request('project.bot.get', params || {});
  }

  async function projectBotListObligationGrants(params = {}) {
    return requireClient().request('project.bot.listObligationGrants', params || {});
  }

  async function projectMatter(payload) {
    if (!payload || typeof payload !== 'object' || Array.isArray(payload)) return { ok: false, code: 'INVALID_INPUT' };
    const { method, ...params } = payload;
    switch (method) {
      case 'list': case 'get': case 'create': case 'update': case 'comment':
      case 'read_artifact': case 'events': case 'request_revision':
      case 'ask_gate': case 'answer_gate': case 'answer_decision': case 'reopen': case 'cancel': case 'claim_session': case 'export_markdown':
      case 'resolve_deliverable': case 'set_waiting': case 'link_external':
      case 'close_preview': case 'close': case 'force_close': case 'retry_finalization':
      case 'handoff_runtime_preview': case 'handoff_runtime':
        return requireClient().request(`project.matter.${method}`, { version: 1, ...params });
      default:
        return { ok: false, code: 'INVALID_INPUT' };
    }
  }

  async function projectBotReadQuietItemDetail(params = {}) {
    return requireClient().request('project.bot.readQuietItemDetail', params || {});
  }

  async function projectBotReadConversation(params = {}) {
    return requireClient().request('project.bot.readConversation', params || {});
  }

  async function projectBotListSessions(params = {}) {
    return requireClient().request('project.bot.listSessions', params || {});
  }

  async function projectBotGetSession(params = {}) {
    return requireClient().request('project.bot.getSession', params || {});
  }

  function coordinationRequest(method, params) {
    const client = activeClient();
    if (client?.status?.().projectSessionCoordinationVersion !== PARENT_COORDINATION_VERSION) {
      return { ok: false, code: 'coordination_unavailable' };
    }
    return client.request(method, params).catch(() => ({ ok: false, code: 'coordination_unavailable' }));
  }

  function projectSessionCoordinationLog(params) {
    return coordinationRequest('project.session.coordination_log', params);
  }

  function projectSessionSubmitCoordinationDecision(params) {
    return coordinationRequest('project.session.submit_coordination_decision', params);
  }

  function configureProjectBotHost(params = {}) {
    const mySeq = ++botHostConfigureSeq;
    projectBotHostDesiredEnabled = params?.enabled === true;
    const run = async () => {
      try {
        // Enabling includes lease acquisition and cold recovery for every Bot.
        // Keep the bridge alive for recovery of a large existing profile set.
        const requestSeq = ++hostStatusRequestSeq;
        const generation = hostStatusGeneration;
        const res = await requireClient().request('project.bot.hostConfigure', params || {}, {
          timeoutMs: params.enabled ? 120_000 : 60_000,
        });
        applyProjectBotHostStatus(res, null, requestSeq, generation);
        if (res?.enabled !== true) {
          if (mySeq === botHostConfigureSeq) {
            projectBotHostDesiredEnabled = false;
          }
          clearBotHostCaches();
        }
        onProjectBotHostStateChanged?.({ active: projectBotHostActive, reason: 'configure' });
        if (res?.enabled) {
          void refreshGlobalBotPreferences({ force: true }).catch(() => {});
          void refreshBotTeams({ force: true }).catch(() => {});
        }
        return res;
      } catch (err) {
        if (mySeq === botHostConfigureSeq) {
          projectBotHostDesiredEnabled = projectBotHostActive;
        }
        throw err;
      }
    };
    const next = botHostConfigureQueue.then(run, run);
    botHostConfigureQueue = next.catch(() => {});
    return next;
  }

  async function projectBotHostStatus(params = {}) {
    const requestSeq = ++hostStatusRequestSeq;
    const generation = hostStatusGeneration;
    const res = await requireClient().request('project.bot.hostStatus', params || {});
    applyProjectBotHostStatus(res, typeof params?.workspaceId === 'string' ? params.workspaceId : null, requestSeq, generation);
    return res;
  }

  async function projectConversationSetRuntime(params) {
    return requireClient().request('project.conversation.setRuntime', params, { timeoutMs: 30_000 });
  }

  async function projectConversationHandoffPreview(params) {
    return requireClient().request('project.conversation.handoff.preview', params, { timeoutMs: 60_000 });
  }

  async function projectConversationHandoffCommit(params) {
    return requireClient().request('project.conversation.handoff.commit', params, { timeoutMs: 60_000 });
  }

  async function projectBotNewConversation(params) {
    return requireClient().request('project.bot.newConversation', params);
  }

  async function projectBotEnsureGlobal() {
    return requireClient().request('project.bot.ensureGlobal', {}, { timeoutMs: 60_000 });
  }

  async function projectBotGlobalPreferencesGet() {
    return requireClient().request('project.bot.globalPreferences.get', {});
  }

  async function projectBotGlobalPreferencesUpdate(params) {
    globalPreferencesRead++;
    const result = await requireClient().request('project.bot.globalPreferences.update', params);
    if (result?.ok) void refreshGlobalBotPreferences().catch(() => {});
    return result;
  }

  const workspaceMethods = new Set([
    'presence.snapshot', 'presence.markRead',
    'vault.summary', 'vault.global_rules.get', 'vault.global_rules.set',
    'vault.templates.list', 'vault.templates.get', 'vault.templates.save', 'vault.templates.delete',
    'vault.rules.list', 'vault.rules.upsert', 'vault.rules.revoke', 'browser.control',
    'page.list', 'page.get', 'page.create', 'page.update', 'page.revisions', 'page.pin', 'page.archive',
    'group.chat.list', 'group.chat.get', 'group.chat.create', 'group.chat.update',
    'group.chat.archive', 'group.chat.window', 'group.chat.send', 'group.chat.cancel',
    'group.chat.newConversation',
    'routine.list', 'routine.create', 'routine.update', 'routine.toggle', 'routine.run_now',
    'routine.runs', 'routine.get_run', 'routine.delete', 'routine.set_runtime_paused',
    'routine.create_compatibility', 'routine.update_compatibility',
    'routine.cancel',
  ]);

  function persistentWorkspaceRequest(method, params) {
    if (!workspaceMethods.has(method)) return { ok: false, code: 'INVALID_INPUT' };
    return requireClient().request(method, params ?? {});
  }

  function attestAutomationCutover(params) {
    return requireClient().request('routine.cutover_legacy', params);
  }

  function botTeamsGet() {
    return requireClient().request('workspace.botTeams.get', {});
  }

  function botTeamsUpdate(params) {
    return requireClient().request('workspace.botTeams.update', params);
  }

  async function projectBotCreate(params = {}) {
    const res = await requireClient().request('project.bot.create', params || {}, { timeoutMs: 60_000 });
    if (res?.ok && res?.workspaceId && projectBotHostActive) {
      botOwnedWorkspaces.add(res.workspaceId);
      botRecoveryStatus.set(res.workspaceId, { status: 'ready' });
      void projectBotHostStatus({ workspaceId: res.workspaceId }).catch(() => {});
    }
    return res;
  }

  async function projectBotDelete(params = {}) {
    const generation = hostStatusGeneration;
    const res = await requireClient().request('project.bot.delete', params || {}, { timeoutMs: 60_000 });
    if (generation === hostStatusGeneration && (res?.ok || res?.archived) && typeof params?.workspaceId === 'string') {
      // A status request already in flight can still report the pre-delete lease.
      scopedHostStatusAppliedSeq.set(params.workspaceId, ++hostStatusRequestSeq);
      botOwnedWorkspaces.delete(params.workspaceId);
      botActivities.delete(params.workspaceId);
      botAgentStatuses.delete(params.workspaceId);
      botRecoveryStatus.delete(params.workspaceId);
      botRecoveryAttention.delete(params.workspaceId);
    }
    return res;
  }

  async function projectBotRebindFolder(params = {}) {
    return requireClient().request('project.bot.rebindFolder', params || {}, { timeoutMs: 60_000 });
  }

  async function projectBotActHandoffCard(params) {
    return requireClient().request('project.bot.actHandoffCard', params, { timeoutMs: 60_000 });
  }

  async function projectBotSubmitInput(params = {}) {
    return requireClient().request('project.bot.submitInput', params || {}, { timeoutMs: 60_000 });
  }

  async function projectBotStopResponse(params = {}) {
    return requireClient().request('project.bot.stopResponse', params || {});
  }

  async function projectBotCancelSession(params = {}) {
    return requireClient().request('project.bot.cancelSession', params || {});
  }

  async function projectBotResumeSession(params = {}) {
    return requireClient().request('project.bot.resumeSession', params || {});
  }

  async function projectBotVerifySession(params = {}) {
    return requireClient().request('project.bot.verifySession', params || {}, { timeoutMs: 320_000 });
  }

  async function projectBotDecideObligation(params = {}) {
    return requireClient().request('project.bot.decideObligation', params || {}, { timeoutMs: 60_000 });
  }

  async function projectBotRequestClaimClosure(params = {}) {
    return requireClient().request('project.bot.requestClaimClosure', params || {}, { timeoutMs: 60_000 });
  }

  async function projectBotDecideApproval(params = {}) {
    return requireClient().request('project.bot.decideApproval', params || {}, { timeoutMs: 60_000 });
  }

  async function projectBotStartFamiliarize(params = {}) {
    return requireClient().request('project.bot.startFamiliarize', params || {}, { timeoutMs: 60_000 });
  }

  async function projectBotConfirmResult(params = {}) {
    return requireClient().request('project.bot.confirmResult', params || {});
  }

  async function projectBotAcceptReadme(params = {}) {
    return requireClient().request('project.bot.acceptReadme', params || {}, { timeoutMs: 60_000 });
  }

  async function projectBotRetry(params = {}) {
    return requireClient().request('project.bot.retry', params || {}, { timeoutMs: 60_000 });
  }

  async function projectBotTakeoverHost(params = {}) {
    const res = await requireClient().request('project.bot.takeoverHost', params || {});
    if (res?.ok && typeof params?.workspaceId === 'string') {
      if (res.acquired || res.alreadyHost) {
        botOwnedWorkspaces.add(params.workspaceId);
      }
      pushBotChanges([params.workspaceId]);
    }
    return res;
  }

  async function projectBotRecovery(params = {}) {
    const res = await requireClient().request('project.bot.recovery', params || {}, { timeoutMs: 60_000 });
    if (res?.ok && typeof params?.workspaceId === 'string' && params?.action !== 'inspect') {
      botRecoveryStatus.set(params.workspaceId, { status: 'ready' });
      botRecoveryAttention.set(params.workspaceId, false);
    }
    return res;
  }

  async function projectBotWake(workspaceId) {
    return requireClient().request('project.bot.wake', { workspaceId });
  }

  async function getDaemonStatus() {
    return requireClient().request('core.daemon.status', {});
  }

  async function remoteAccess(method, params = {}) {
    try {
      return await requireClient().request(method, params);
    } catch (error) {
      const code = error?.data?.code;
      const knownCodes = [
        'REMOTE_ACCESS_DISABLED', 'REMOTE_ACCESS_CONFLICT', 'REMOTE_PAIRING_REJECTED',
        'REMOTE_ACCESS_DENIED', 'REMOTE_ACCESS_UNAVAILABLE',
      ];
      return {
        ok: false,
        code: error?.code === -32602 ? 'INVALID_INPUT'
          : knownCodes.includes(code) ? code : 'REMOTE_ACCESS_UNAVAILABLE',
      };
    }
  }

  // -------------------------------------------------------------------------
  // Wave 2A: Settings / PendingTask / Workspace / ModelRouting / Skills / InputPrediction
  // -------------------------------------------------------------------------

  function getSettingsSyncMirror() {
    return settingsSyncMirror;
  }

  function getCachedSettings() {
    return structuredClone(cachedSettings);
  }

  function getCachedWorkspaces() {
    return structuredClone(cachedWorkspaces);
  }

  function getCachedActiveWorkspace() {
    return cachedActiveWorkspace;
  }

  async function warmSettingsCache() {
    const client = activeClient();
    if (!client) return settingsSyncMirror;
    const [settings, wsList] = await Promise.all([
      client.request('settings.get', {}).catch(() => null),
      client.request('workspace.list', {}).catch(() => null),
    ]);
    if (settings && typeof settings === 'object') {
      applySettingsSnapshot(settings);
    }
    if (wsList && typeof wsList === 'object') {
      if (Array.isArray(wsList.workspaces)) cachedWorkspaces = structuredClone(wsList.workspaces);
      cachedActiveWorkspace = typeof wsList.activeWorkspace === 'string' && wsList.activeWorkspace.trim()
        ? wsList.activeWorkspace.trim()
        : null;
    }
    return settingsSyncMirror;
  }

  async function getSettings() {
    const settings = await requireClient().request('settings.get', {});
    applySettingsSnapshot(settings);
    return settings;
  }

  async function updateSettings(partial) {
    const next = await requireClient().request('settings.update', { partial: partial ?? {} });
    applySettingsSnapshot(next);
    return next;
  }

  async function exportSettings(targetDirectory) {
    return requireClient().request('settings.export', { targetDirectory }, { timeoutMs: 60_000 });
  }

  async function importSettings(sourceDirectory) {
    const result = await requireClient().request('settings.import', { sourceDirectory }, { timeoutMs: 60_000 });
    void warmSettingsCache().catch(() => {});
    return result;
  }

  async function getDeveloperSettings() {
    return requireClient().request('developer_settings.get', {});
  }

  async function updateDeveloperSettings(partial) {
    return requireClient().request('developer_settings.update', { partial: partial ?? {} });
  }

  async function resetDeveloperSettings() {
    return requireClient().request('developer_settings.reset', {});
  }

  async function getDeveloperDiagnostics(hostMeta = {}) {
    return requireClient().request('developer_settings.diagnostics', hostMeta ?? {});
  }

  async function setLocale(payload = {}) {
    const locale = typeof payload === 'string' ? payload : payload?.locale;
    return requireClient().request('locale.set', {
      locale,
      ...(payload?.resourcesRoot ? { resourcesRoot: payload.resourcesRoot } : {}),
      ...(payload?.workspaceRoot ? { workspaceRoot: payload.workspaceRoot } : {}),
    });
  }

  async function getBootstrap(options = {}) {
    const result = await requireClient().request('core.bootstrap', options ?? {});
    if (result?.settings && typeof result.settings === 'object') {
      applySettingsSnapshot(result.settings, result.settingsMirror ?? null);
    }
    if (Array.isArray(result?.llmProviders)) {
      cachedLlmProviders = result.llmProviders;
    }
    return result;
  }

  async function getSession(options = {}) {
    return requireClient().request('session.get', options ?? {});
  }

  async function listCapabilities(options = {}) {
    return requireClient().request('capabilities.list', options ?? {});
  }

  async function getRuntimeProjection(options = {}) {
    return requireClient().request('runtime.projection.get', options ?? {});
  }

  async function pendingTaskWrite(task = {}, workspaceRoot = undefined) {
    return requireClient().request('pending_task.write', {
      task,
      ...(workspaceRoot ? { workspaceRoot } : {}),
    });
  }

  async function pendingTaskConsume(workspaceRoot = undefined) {
    return requireClient().request('pending_task.consume', workspaceRoot ? { workspaceRoot } : {});
  }

  async function pendingTaskPeek(workspaceRoot = undefined) {
    return requireClient().request('pending_task.peek', workspaceRoot ? { workspaceRoot } : {});
  }

  async function pendingTaskClear() {
    return requireClient().request('pending_task.clear', {});
  }

  async function workspaceList() {
    const result = await requireClient().request('workspace.list', {});
    if (result && typeof result === 'object') {
      if (Array.isArray(result.workspaces)) cachedWorkspaces = structuredClone(result.workspaces);
      cachedActiveWorkspace = typeof result.activeWorkspace === 'string' && result.activeWorkspace.trim()
        ? result.activeWorkspace.trim()
        : null;
    }
    return result;
  }

  async function workspaceEnsureDefault() {
    return requireClient().request('workspace.ensure_default', {});
  }

  async function workspacePreviewDefault(defaultPath = undefined) {
    return requireClient().request('workspace.preview_default', defaultPath ? { defaultPath } : {});
  }

  async function workspaceAdd(dirPath) {
    return requireClient().request('workspace.add', { path: dirPath });
  }

  async function workspaceSetActive(dirPath) {
    return requireClient().request('workspace.set_active', { path: dirPath ?? null });
  }

  async function workspaceRemove(dirPath) {
    return requireClient().request('workspace.remove', { path: dirPath });
  }

  async function workspaceUpdate(payload = {}) {
    return requireClient().request('workspace.update', payload ?? {});
  }

  async function workspaceAddLinkedFolder(payload = {}) {
    return requireClient().request('workspace.add_linked_folder', payload ?? {});
  }

  async function workspaceRemoveLinkedFolder(payload = {}) {
    return requireClient().request('workspace.remove_linked_folder', payload ?? {});
  }

  async function workspaceSetPrimary(payload = {}) {
    return requireClient().request('workspace.set_primary', payload ?? {});
  }

  async function workspaceInfo(dirPath) {
    return requireClient().request('workspace.info', { path: dirPath ?? null });
  }

  async function workspaceSearchFiles(payload = {}) {
    return requireClient().request('workspace.search_files', payload ?? {});
  }

  async function projectsList(options = {}) {
    return requireClient().request('projects.list', options ?? {});
  }

  async function modelRoutingGet() {
    return requireClient().request('model_routing.get', {});
  }

  async function modelRoutingUpdate(partial = {}) {
    return requireClient().request('model_routing.update', { partial: partial ?? {} });
  }

  async function modelRoutingPreview() {
    return requireClient().request('model_routing.preview', {});
  }

  async function refreshSkills(workspacePaths = undefined, options = {}) {
    const params = {};
    if (Array.isArray(workspacePaths)) params.workspacePaths = workspacePaths;
    if (options?.activeWorkspace) params.activeWorkspace = options.activeWorkspace;
    return requireClient().request('classic.skills.refresh', params);
  }

  async function listSkillInstallTargets(options = {}) {
    return requireClient().request('classic.skills.install_targets', options ?? {});
  }

  async function uploadSkillZip(payload = {}) {
    return requireClient().request('classic.skills.upload_zip', payload ?? {}, { timeoutMs: 60_000 });
  }

  async function marketplaceList(options = {}) {
    return requireClient().request('classic.skills.marketplace_list', options ?? {});
  }

  async function marketplaceGetDetail(catalogId, options = {}) {
    return requireClient().request('classic.skills.marketplace_detail', { ...(options ?? {}), catalogId });
  }

  async function marketplaceInstall(catalogId, options = {}) {
    return requireClient().request('classic.skills.marketplace_install', { ...(options ?? {}), catalogId }, { timeoutMs: 60_000 });
  }

  async function skillHubQuery(query = {}) {
    return requireClient().request('classic.skills.skillhub_query', query ?? {}, { timeoutMs: 30_000 });
  }

  async function skillHubGetDetail(identity = {}) {
    return requireClient().request('classic.skills.skillhub_detail', identity ?? {}, { timeoutMs: 30_000 });
  }

  async function skillHubGetStatus() {
    return requireClient().request('classic.skills.skillhub_status', {});
  }

  async function skillHubSync(options = {}) {
    return requireClient().request('classic.skills.skillhub_sync', options ?? {});
  }

  async function skillHubInstall(identity = {}) {
    return requireClient().request('classic.skills.skillhub_install', identity ?? {}, { timeoutMs: 90_000 });
  }

  async function skillHubListCategories() {
    return requireClient().request('classic.skills.skillhub_categories', {}, { timeoutMs: 30_000 });
  }

  async function qoderQuery(query = {}) {
    return requireClient().request('classic.skills.qoder_query', query ?? {}, { timeoutMs: 30_000 });
  }

  async function qoderGetDetail(identity = {}) {
    return requireClient().request('classic.skills.qoder_detail', identity ?? {}, { timeoutMs: 30_000 });
  }

  async function qoderInstall(identity = {}) {
    return requireClient().request('classic.skills.qoder_install', identity ?? {}, { timeoutMs: 90_000 });
  }

  async function qoderListTaxonomies() {
    return requireClient().request('classic.skills.qoder_taxonomies', {}, { timeoutMs: 30_000 });
  }

  async function inputPredictionRequest(request, ownerId = undefined) {
    return requireClient().request('input_prediction.request', {
      request,
      ...(ownerId !== undefined ? { ownerId: String(ownerId) } : {}),
    }, { timeoutMs: 15_000 });
  }

  async function inputPredictionCancel(reference = {}, ownerId = undefined) {
    return requireClient().request('input_prediction.cancel', {
      reference,
      ...(ownerId !== undefined ? { ownerId: String(ownerId) } : {}),
    });
  }

  async function inputPredictionCancelOwner(ownerId) {
    if (!isAvailable()) return { kind: 'cancelled' };
    return requireClient().request('input_prediction.cancel', {
      cancelOwner: true,
      ownerId: String(ownerId),
    });
  }

  async function inputPredictionValidate(reference = {}, ownerId = undefined) {
    return requireClient().request('input_prediction.validate', {
      reference,
      ...(ownerId !== undefined ? { ownerId: String(ownerId) } : {}),
    });
  }

  async function inputPredictionStatus(ownerId = undefined) {
    return requireClient().request('input_prediction.status', ownerId !== undefined ? { ownerId: String(ownerId) } : {});
  }

  return Object.freeze({
    isAvailable,
    getStartupBlock,
    isProjectBotHostActive,
    isProjectBotHostOwnedOrPending,
    isProjectBotWorkspaceOnline,
    readProjectBotActivity,
    readProjectBotAgentStatus,
    readProjectBotRecovery,
    needsProjectBotRecoveryAttention,
    canHandleChatSend,
    canHandleGoalPlan,
    ownsGoalPlan,
    ownsStream,
    ownsPermission,
    send,
    abort,
    reattach,
    listActiveSync,
    getActiveStreamsForConversation,
    forceCompleteConversationStreams,
    compact,
    resolvePermissionGrant,
    setLocalAccessLevel,
    startGoalRunner,
    resumeGoalRunner,
    pauseGoalRunner,
    clearGoalRunner,
    getGoalRunnerState,
    listConversations,
    searchConversations,
    createConversation,
    getConversation,
    updateConversationTitle,
    updateConversationMode,
    updateConversationFastMode,
    updateConversationPreferredExecutionIsolation,
    updateConversationModelEffort,
    appendConversationMessage,
    updateConversationLastMessage,
    replaceConversationMessages,
    archiveConversation,
    restoreConversation,
    pinConversation,
    unpinConversation,
    reorderPinnedConversations,
    autoArchiveConversations,
    deleteConversation,
    addConversationUsage,
    markConversationRead,
    chatContextRestored,
    conversationBrowserPartition,
    routineBootstrap,
    routineList,
    routineGet,
    routineCreate,
    routineUpdate,
    routineListRuns,
    routineGetRun,
    routineRunNow,
    routineRetryRun,
    routineCancelRun,
    routineSetPaused,
    routineRuntimeState,
    routineProposalPropose,
    routineProposalAct,
    projectInlineCanvasRead,
    projectBotReadInputImage,
    attachmentsIngestPath,
    projectMemoryExport,
    runtimeList: async () => isAvailable()
      ? requireClient().request('runtime.list', {})
      : { schemaVersion: 1, kinds: [], instances: [], diagnostic: 'peer_core_not_ready' },
    runtimeManifestsList: async () => requireClient().request('runtime.manifests.list', {}),
    remoteAccessStatus: () => remoteAccess('remoteAccess.status'),
    remoteAccessSetConfig: params => remoteAccess('remoteAccess.setConfig', params),
    remoteAccessCreatePairing: () => remoteAccess('remoteAccess.createPairing'),
    remoteAccessConfirmPairing: params => remoteAccess('remoteAccess.confirmPairing', params),
    remoteAccessListDevices: () => remoteAccess('remoteAccess.listDevices'),
    remoteAccessRevokeDevice: params => remoteAccess('remoteAccess.revokeDevice', params),

    runtimeInstancesList: async () => requireClient().request('runtime.instances.list', {}),
    runtimeInstancesUpsert: async params => writeRuntimeInstance(requireClient(), 'runtime.instances.upsert', params),
    runtimeInstancesDelete: async params => writeRuntimeInstance(requireClient(), 'runtime.instances.delete', params),
    runtimeInstancesSetDefault: async params => writeRuntimeInstance(requireClient(), 'runtime.instances.setDefault', params),
    subscriptionModels: params => requireClient().request('classic.llm.subscriptionModels', params, { timeoutMs: 60_000 }),
    runtimeInstancesProbe: async params => requireClient().request('runtime.instances.probe', params),
    runtimeInstall: async params => requireClient().request('runtime.install', params),
    runtimeProbe: async params => requireClient().request('runtime.probe', params),
    computerUsePolicyGet: async () => requireClient().request('computerUse.policy.get', { version: 1 }),
    computerUseHotkeyStatus,
    computerUsePolicyUpdate: async ({ expectedRevision, policy }) => updateComputerUsePolicy({
      client: requireClient(), hotkeyReady: computerUseHotkeyStatus, expectedRevision, policy,
    }),
    sandboxStatus: async () => requireClient().request('sandbox.status', {}),
    sandboxHooksList: async () => requireClient().request('sandbox.hooks.list', {}),
    computerUsePreflight: async () => requireClient().request('computerUse.preflight', { version: 1 }),
    computerUseEmergencyStop: async () => requireClient().request('computerUse.emergencyStop', { version: 1 }),
    computerUseActionExecute: async ({ callId, input }) => requireClient().request(
      'computerUse.action.execute', { version: 1, callId, input },
    ),
    runtimePoolStatus: async () => requireClient().request('runtime.pool.status', {}),
    runtimePoolRelease: async params => requireClient().request('runtime.pool.release', params),
    usageGetSnapshot: async query => requireClient().request('usage.snapshot', query, { timeoutMs: 60_000 }),
    getUsageStats,
    getUsageDaily,
    getUsageDay,
    getUsageCacheHitRate,
    getChannelBudget,
    saveChannelBudget,
    listSkills,
    saveSkillFromPrompt,
    getSkillDetail,
    enableSkill,
    disableSkill,
    listAvailableSkills,
    linkSkill,
    unlinkSkill,
    uninstallSkill,
    listInstalledMcp,
    listMcpCapabilities,
    listMcpCredentials,
    putMcpCredential,
    deleteMcpCredential,
    upsertMcpServer,
    installMcpServer,
    uninstallMcpServer,
    setMcpEnabled,
    setMcpToolVisibility,
    testMcpConnection,
    refreshMcpManifest,
    connectAndRegisterMcp,
    readMcpResource,
    getMcpPrompt,
    startMcpOAuth,
    finishMcpOAuth,
    cancelMcpOAuth,
    listLlmCatalog,
    completeLlmPrompt,
    fetchLlmQuota,
    projectMemoryPolicy,
    projectMemoryList,
    projectMemoryPin,
    projectMemoryCandidatesList,
    projectMemoryCandidatesResolve,
    projectMemoryProposeUndo,
    projectMemoryProposeRescope,
    projectMemoryLearnedReceipt,
    projectMemoryForget,
    projectMemoryPurge,
    projectMemoryConsolidate,
    projectMemoryRestore,
    projectMemoryEdit,
    projectMemorySetSwitches,
    projectObjectivesList,
    projectObjectivesUpdate,
    projectObjectivesPause,
    projectObjectivesResume,
    projectObjectivesDelete,
    projectProfileReadUnknownOutcomePolicy,
    projectProfileSetUnknownOutcomePolicy,
    projectProfileReadAvatar,
    projectProfileUpdate,
    projectAccessRead,
    projectAccessUpdate,
    projectBotMarkRead,
    projectBotListApprovals,
    projectBotListHistory,
    projectBotSearch,
    projectBotDiagnostics,
    projectBotContinueHistory,
    projectBotReadInputDraft,
    projectBotWriteInputDraft,
    projectBotReadEvidence,
    projectBotList,
    projectBotListAttention,
    projectBotGet,
    projectBotListObligationGrants,
    projectBotReadProjectionV1: params => requireClient().request('project.bot.readProjectionV1', params),
    projectBotRetryAttempt: params => requireClient().request('project.bot.retryAttempt', params),
    projectBotReopenFinalization: params => requireClient().request('project.bot.reopenFinalization', params),
    projectBotAnswerDecisionGate: params => requireClient().request('project.bot.answerDecisionGate', params),
    projectBotReconcileEffectUnknown: params => requireClient().request('project.bot.reconcileEffectUnknown', params),
    projectBotResolveLegacyDeepLink: params => requireClient().request('project.bot.resolveLegacyDeepLink', params),
    projectBotReadArchivedMatter: params => requireClient().request('project.bot.readArchivedMatter', params),
    projectBotReadConversation,
    projectBotReadQuietItemDetail,
    projectMatter,
    projectBotListSessions,
    projectBotGetSession,
    projectSessionCoordinationLog,
    projectSessionSubmitCoordinationDecision,
    configureProjectBotHost,
    projectBotHostStatus,
    projectBotCreate,
    projectBotEnsureGlobal,
    projectBotNewConversation,
    projectConversationSetRuntime,
    projectConversationHandoffPreview,
    projectConversationHandoffCommit,
    projectBotGlobalPreferencesGet,
    projectBotGlobalPreferencesUpdate,
    refreshGlobalBotPreferences,
    botTeamsGet,
    botTeamsUpdate,
    refreshBotTeams,
    persistentWorkspaceRequest,
    attestAutomationCutover,
    projectBotDelete,
    projectBotRebindFolder,
    projectBotActHandoffCard,
    projectBotSubmitInput,
    projectBotStopResponse,
    projectBotCancelSession,
    projectBotResumeSession,
    projectBotVerifySession,
    projectBotDecideObligation,
    projectBotRequestClaimClosure,
    projectBotDecideApproval,
    projectBotStartFamiliarize,
    projectBotConfirmResult,
    projectBotAcceptReadme,
    projectBotRetry,
    projectBotTakeoverHost,
    projectBotRecovery,
    projectBotWake,
    getDaemonStatus,
    getSettingsSyncMirror,
    getCachedSettings,
    getCachedWorkspaces,
    getCachedActiveWorkspace,
    warmSettingsCache,
    getSettings,
    updateSettings,
    exportSettings,
    importSettings,
    getDeveloperSettings,
    updateDeveloperSettings,
    resetDeveloperSettings,
    getDeveloperDiagnostics,
    setLocale,
    getBootstrap,
    getSession,
    listCapabilities,
    getRuntimeProjection,
    pendingTaskWrite,
    pendingTaskConsume,
    pendingTaskPeek,
    pendingTaskClear,
    workspaceList,
    workspaceEnsureDefault,
    workspacePreviewDefault,
    workspaceAdd,
    workspaceSetActive,
    workspaceRemove,
    workspaceUpdate,
    workspaceAddLinkedFolder,
    workspaceRemoveLinkedFolder,
    workspaceSetPrimary,
    workspaceInfo,
    workspaceSearchFiles,
    projectsList,
    modelRoutingGet,
    modelRoutingUpdate,
    modelRoutingPreview,
    refreshSkills,
    listSkillInstallTargets,
    uploadSkillZip,
    marketplaceList,
    marketplaceGetDetail,
    marketplaceInstall,
    skillHubQuery,
    skillHubGetDetail,
    skillHubGetStatus,
    skillHubSync,
    skillHubInstall,
    skillHubListCategories,
    qoderQuery,
    qoderGetDetail,
    qoderInstall,
    qoderListTaxonomies,
    inputPredictionRequest,
    inputPredictionCancel,
    inputPredictionCancelOwner,
    inputPredictionValidate,
    inputPredictionStatus,
    getCachedLlmProviders,
    warmLlmProvidersCache,
    listLlmChannels,
    listLlmServiceTemplates,
    listLlmProviders,
    listLlmGroups,
    addLlmProvider,
    updateLlmProvider,
    duplicateLlmProvider,
    addLlmModel,
    duplicateLlmModel,
    removeLlmProvider,
    removeLlmGroup,
    setDefaultLlmProvider,
    testLlmProvider,
    listLlmModels,
    fetchLlmModels,
    backfillLlmPricing,
    fetchLlmAccountUsage,
    startLlmOAuth,
    openPendingLlmOAuth,
    cancelLlmOAuth,
    inferLlm,
    countLlmTokens,
    // Wave 3A Pillar 1: FileAccess / FS (`notify`) / Document Preview / Git / Project-Git (21 channels)
    fileRequestPreview: (params = {}) => requireClient().request('file.request_preview', params),
    fileRevokePreview: (params = {}) => requireClient().request('file.revoke_preview', params),
    fileResolveDocument: (params = {}) => requireClient().request('file.resolve_document', params),
    fileRead: (params = {}) => requireClient().request('file.read', params),
    fileReadImageDataUrl: (params = {}) => requireClient().request('file.read_image_data_url', params),
    fileWrite: (params = {}) => requireClient().request('file.write', params),
    resourceWindowRead: (params = {}) => requireClient().request('resource_window.read', params),
    fsExists: (params = {}) => requireClient().request('fs.exists', params),
    fsMkdir: (params = {}) => requireClient().request('fs.mkdir', params),
    fsReadDir: (params = {}) => requireClient().request('fs.read_dir', params),
    fsWatchDirs: (params = {}) => requireClient().request('fs.watch_dirs', params),
    gitDiff: (params = {}) => requireClient().request('git.diff', params),
    gitDiffRange: (params = {}) => requireClient().request('git.diff_range', params),
    gitListBranches: (params = {}) => requireClient().request('git.list_branches', params),
    gitCreateBranch: (params = {}) => requireClient().request('git.create_branch', params),
    projectGitStatus: (params = {}) => requireClient().request('project.git.status', params),
    projectGitOverview: (params = {}) => requireClient().request('project.git.overview', params),
    projectGitBranches: (params = {}) => requireClient().request('project.git.branches', params),
    projectGitSwitchBranch: (params = {}) => requireClient().request('project.git.switch_branch', params),
    projectGitCreateBranch: (params = {}) => requireClient().request('project.git.create_branch', params),
    projectGitSetDefaultBase: (params = {}) => requireClient().request('project.git.set_default_base', params),
    // Wave 3A Pillar 2: ResourceEdit (22 channels + sender cleanup)
    resourceEditOpen: (params = {}) => requireClient().request('resource_edit.open', params),
    resourceEditResume: (params = {}) => requireClient().request('resource_edit.resume', params),
    resourceEditCancelOpen: (params = {}) => requireClient().request('resource_edit.cancel_open', params),
    resourceEditRead: (params = {}) => requireClient().request('resource_edit.read', params),
    resourceEditAcquire: (params = {}) => requireClient().request('resource_edit.acquire', params),
    resourceEditSave: (params = {}) => requireClient().request('resource_edit.save', params),
    resourceEditDiscard: (params = {}) => requireClient().request('resource_edit.discard', params),
    resourceEditClose: (params = {}) => requireClient().request('resource_edit.close', params),
    resourceEditList: (params = {}) => requireClient().request('resource_edit.list', params),
    resourceEditHistory: (params = {}) => requireClient().request('resource_edit.history', params),
    resourceEditSnapshot: (params = {}) => requireClient().request('resource_edit.snapshot', params),
    resourceEditCleanup: (params = {}) => requireClient().request('resource_edit.cleanup', params),
    resourceEditArchive: (params = {}) => requireClient().request('resource_edit.archive', params),
    resourceEditClearDelivery: (params = {}) => requireClient().request('resource_edit.clear_delivery', params),
    resourceEditSubmit: (params = {}) => requireClient().request('resource_edit.submit', params),
    resourceEditContinueSubmission: (params = {}) => requireClient().request('resource_edit.continue_submission', params),
    resourceEditOperationStatus: (params = {}) => requireClient().request('resource_edit.operation_status', params),
    resourceEditReconcileSubmission: (params = {}) => requireClient().request('resource_edit.reconcile_submission', params),
    resourceEditCancelSubmission: (params = {}) => requireClient().request('resource_edit.cancel_submission', params),
    resourceEditDecideSubmissionPermission: (params = {}) => requireClient().request('resource_edit.decide_submission_permission', params),
    resourceEditExecution: (params = {}) => requireClient().request('resource_edit.execution', params),
    resourceEditSubmission: (params = {}) => requireClient().request('resource_edit.submission', params),
    resourceEditReleaseSender: (params = {}) => requireClient().request('resource_edit.release_sender', params),
    // Wave 3A Pillar 3: InteractiveResults / OpenUI & ResourcePresentation (12 channels + helpers)
    interactiveResultsOpen: (params = {}) => requireClient().request('interactive_results.open', params),
    interactiveResultsCancelOpen: (params = {}) => requireClient().request('interactive_results.cancel_open', params),
    interactiveResultsAcquire: (params = {}) => requireClient().request('interactive_results.acquire', params),
    interactiveResultsRelease: (params = {}) => requireClient().request('interactive_results.release', params),
    interactiveResultsReadState: (params = {}) => requireClient().request('interactive_results.read_state', params),
    interactiveResultsReadVersions: (params = {}) => requireClient().request('interactive_results.read_versions', params),
    interactiveResultsOpenVersion: (params = {}) => requireClient().request('interactive_results.open_version', params),
    interactiveResultsPrepareDraft: (params = {}) => requireClient().request('interactive_results.prepare_draft', params),
    interactiveResultsSave: (params = {}) => requireClient().request('interactive_results.save', params),
    interactiveResultsPrepareFollowup: (params = {}) => requireClient().request('interactive_results.prepare_followup', params),
    resourcePresentationReadLayout: (params = {}) => requireClient().request('resource_presentation.read_layout', params),
    resourcePresentationWriteLayout: (params = {}) => requireClient().request('resource_presentation.write_layout', params),
    interactiveResultsPrepareResource: (params = {}) => requireClient().request('interactive_results.prepare_resource', params),
    interactiveResultsWindowHistoryList: (params = {}) => requireClient().request('interactive_results.window_history_list', params),
    interactiveResultsWindowHistoryFind: (params = {}) => requireClient().request('interactive_results.window_history_find', params),
    interactiveResultsWindowHistorySave: (params = {}) => requireClient().request('interactive_results.window_history_save', params),
    interactiveResultsWindowHistoryRemove: (params = {}) => requireClient().request('interactive_results.window_history_remove', params),
    interactiveResultsReleaseSender: (params = {}) => requireClient().request('interactive_results.release_sender', params),
    interactiveResultsValidateDraft: (params = {}) => requireClient().request('interactive_results.validate_draft', params),
    handleNotification,
    handleUnexpectedExit,
    createHostHandlers,
  });
}
