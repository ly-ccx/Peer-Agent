import path from 'node:path';
import { existsSync, readFileSync, statSync } from 'node:fs';
import { createProjectInputDraftStore } from '../host-runtime/project-agent/input-draft-store.mjs';
import { createInteractiveRuntime, createInteractiveTextReader } from '../host-runtime/interactive-results.mjs';
import { readStoredWorkHistory } from '@peer-agent/conversation-store/persisted-history';
import { defaultChromeEndpoint } from './chrome-endpoint-path.mjs';
import { createProjectAgentApplicationService } from './project-agent-application-service.mjs';
import { createEvidenceReader } from './evidence-reader.mjs';
import { createEvidenceDeliveryProjection } from './evidence-deliveries.mjs';
import { createProjectAgentIpcRegistrations } from '../ipc/register-project-agent-ipc.mjs';
import { createBotGitService } from './bot-git-service.mjs';
import { createProjectObjectivesIpcRegistrations } from '../ipc/register-project-objectives-ipc.mjs';
import { createProjectObjectivesService } from './project-objectives-service.mjs';
import { createProjectMemoryIpcRegistrations } from '../ipc/register-project-memory-ipc.mjs';
import { createProjectMemoryService } from './project-memory-service.mjs';
import { resolveArtifactOpenPath } from '../task-overview-aggregator.mjs';
import { createDiagnosticsExport } from './diagnostics-export.mjs';
import { installDesktopInteractiveRuntime } from '../interactive-results/runtime-port.mjs';

/** Per-workspace serialization queue for desktop Git operations. */
function createWorkspaceMutationQueue() {
  const tails = new Map();
  return function withUserDirectoryMutation(workspaceId, fn) {
    const prev = tails.get(workspaceId) ?? Promise.resolve();
    const run = prev.catch(() => {}).then(fn);
    const tail = run.finally(() => { if (tails.get(workspaceId) === tail) tails.delete(workspaceId); });
    tails.set(workspaceId, tail);
    return run;
  };
}

/**
 * Desktop Project Bot host (ADR 133 & ADR 165 Wave 2B: Rust Peer Core owns all Bot
 * execution, turns, sessions, objectives, approvals, profiles, drafts, access policies,
 * model views, attention expiries, and change notifications — ZERO `fs.watch` and ZERO
 * direct disk stores for Project Bot state in Electron Main).
 */
export function registerDesktopProjectAgent({
  validateDesignFeedback,
  enabled,
  dataHome,
  conversationStore,
  goalPlanStore,
  workspace,
  broadcast,
  holdsLease,
  getSettings,
  dialog,
  BrowserWindow,
  shell,
  onReady = null,
  onAppendedMessage = null,
  onViewing = null,
  acquireInteractiveRetentionCompatibility = null,
  classicCoreBridge = null,
} = {}) {
  const runtimeRoot = path.join(dataHome, 'project-runtime');
  // Passive read-only views backed exclusively by Rust Core RPC snapshots & notifications.
  let cachedBotItems = [];
  let botListRefreshInFlight = null;
  const cachedAccessPolicyRevisions = new Map();

  const workspaceEntries = () => {
    const items = classicCoreBridge?.getCachedWorkspaces?.() ?? getSettings?.()?.workspaces ?? [];
    return (Array.isArray(items) ? items : [])
      .filter((w) => w && typeof w.id === 'string' && typeof w.path === 'string')
      .map((w) => ({ workspaceId: w.id, path: w.path, realPath: w.path }));
  };

  function updateCachedBotItems(items) {
    if (Array.isArray(items)) {
      cachedBotItems = items;
    }
    return cachedBotItems;
  }

  function refreshBotCache() {
    if (!classicCoreBridge?.isAvailable?.()) return Promise.resolve(cachedBotItems);
    return botListRefreshInFlight ??= classicCoreBridge.projectBotList({})
      .then((res) => (res?.ok && Array.isArray(res.items) ? updateCachedBotItems(res.items) : cachedBotItems))
      .catch(() => cachedBotItems)
      .finally(() => { botListRefreshInFlight = null; });
  }

  const findBotItem = (workspaceId) => (
    typeof workspaceId === 'string' && workspaceId
      ? cachedBotItems.find((item) => item?.workspaceId === workspaceId) ?? null
      : null
  );
  const getBotProfile = (workspaceId) => findBotItem(workspaceId)?.profile ?? null;
  const resolveConversationId = (workspaceId) => {
    const profile = getBotProfile(workspaceId);
    return profile?.status === 'active' ? profile.agentConversationId : undefined;
  };
  const workspaceIdForConversation = (conversationId) => {
    if (!conversationId) return '';
    const match = cachedBotItems.find((item) => (
      item?.profile?.status === 'active'
      && (item.profile.agentConversationId === conversationId || item.logicalConversationId === conversationId)
    ));
    return match?.workspaceId ?? '';
  };

  const resolveBotWorkspaceRoot = (workspaceId) => {
    const entry = workspaceEntries().find((row) => row.workspaceId === workspaceId);
    if (!entry) return undefined;
    const profile = getBotProfile(workspaceId);
    if (profile && profile.status === 'archived') return undefined;
    return entry.realPath;
  };

  // Wave 3 interactive-results host (dormant until Wave 3 retirement).
  const validateInteractiveFeedback = (row, workspaceId) => interactive.feedback.validate(row, workspaceId);
  const wave3InteractiveDrafts = createProjectInputDraftStore({ rootDir: runtimeRoot, validateInteractiveFeedback });
  const interactive = createInteractiveRuntime({
    rootDir: runtimeRoot,
    goalPlanStore,
    conversationStore,
    readPortableWorkHistory: (scope, readBudget) => readStoredWorkHistory(path.join(dataHome, 'conversations'), scope, readBudget),
    retentionPorts: { drafts: wave3InteractiveDrafts, acquireCompatibility: acquireInteractiveRetentionCompatibility },
    getBotConversationId: (id) => resolveConversationId(id),
    holdsLease: () => false,
    enabled: () => false,
    classifyContext: () => 'D3_private',
    getSession: () => null,
  });
  const uninstallInteractive = installDesktopInteractiveRuntime({ runtime: interactive, enabled: () => false });

  const readEvidenceBody = createEvidenceReader({
    resolveScopedRecord: (ref, context) => interactive.publications.resolveEvidence(ref, context),
    projectDeliveries: createEvidenceDeliveryProjection({
      getConversationId: (id) => getBotProfile(id)?.agentConversationId,
      getPlan: (id) => goalPlanStore.getPlan(id),
      getSession: () => null,
    }),
    findRecords: (refs, context) => {
      const bot = context && getBotProfile(context.workspaceId);
      if (!bot?.agentConversationId) return [];
      if (context.task) {
        const plan = goalPlanStore.getPlan(context.task.planId);
        const origin = plan?.delegationOrigin;
        return origin?.workspaceId === context.workspaceId && origin.sessionId === context.task.sessionId
          && origin.matterId === context.matterId
          ? goalPlanStore.findEvidenceIndexRecords(refs, plan)
          : [];
      }
      if (context.matterId) return [];
      return goalPlanStore.findConversationEvidenceRecords(refs, bot.agentConversationId);
    },
    readMessages: (id) => conversationStore.getPersistedConversationHistory(id)?.messages ?? [],
    readArtifact: (ref, record) => readRegisteredArtifact(dataHome, ref, record),
  });

  // Only project-agent-relevant settings keys should trigger renderer-wide reloads.
  const readRelevantSettingsFingerprint = () => {
    try {
      const s = getSettings?.();
      if (!s || typeof s !== 'object') return null;
      return JSON.stringify({
        memory: s.memory ?? null,
        modelRouting: s.modelRouting ?? null,
        projectAgent: s.projectAgent ?? null,
        workspaces: s.workspaces ?? null,
        activeWorkspace: s.activeWorkspace ?? null,
        llm: s.llm ?? null,
        providers: s.providers ?? null,
        runtimes: s.runtimes ?? null,
        globalBot: s.globalBot ?? null,
        botTeams: s.botTeams ?? null,
      });
    } catch {
      return null;
    }
  };
  let observedSettingsFingerprint = readRelevantSettingsFingerprint();

  function notifyModelChange() {
    void refreshBotCache();
    const workspaceIds = workspaceEntries().map((row) => row.workspaceId);
    if (workspaceIds.length) broadcast?.('project-agent:changed', { workspaceIds, memoryPolicyChanged: true });
  }

  function notifySettingsChanged() {
    const nextFingerprint = readRelevantSettingsFingerprint();
    if (nextFingerprint !== null && observedSettingsFingerprint !== null && nextFingerprint === observedSettingsFingerprint) {
      return;
    }
    observedSettingsFingerprint = nextFingerprint;
    void refreshBotCache();
    void classicCoreBridge?.refreshGlobalBotPreferences?.()?.catch(() => {});
    void classicCoreBridge?.refreshBotTeams?.()?.catch(() => {});
    const workspaceIds = workspaceEntries().map((row) => row.workspaceId);
    if (workspaceIds.length) broadcast?.('project-agent:changed', { workspaceIds, memoryPolicyChanged: true });
  }

  const memoryChanged = (workspaceId) => {
    if (typeof broadcast === 'function') broadcast('project-agent:changed', { workspaceIds: [workspaceId] });
  };

  const objectives = createProjectObjectivesService({
    classicCoreBridge,
    enabled,
    holdsLease: (workspaceId) => classicCoreBridge?.isProjectBotHostActive?.() === true || holdsLease?.(workspaceId) === true,
    onAppendedMessage,
    onChanged: (workspaceId) => broadcast?.('project-agent:changed', { workspaceIds: [workspaceId] }),
  });

  const diagnosticsExport = createDiagnosticsExport({
    readReport: async () => {
      const result = await classicCoreBridge.projectBotDiagnostics();
      if (!result?.ok || !result.report) throw new Error('DIAGNOSTICS_UNAVAILABLE');
      return result.report;
    },
    chooseTarget: async (sender) => {
      if (typeof dialog?.showSaveDialog !== 'function') return { canceled: true };
      const owner = (sender && BrowserWindow?.fromWebContents?.(sender)) ?? BrowserWindow?.getFocusedWindow?.();
      const options = { defaultPath: 'peer-agent-diagnostics.json', filters: [{ name: 'JSON', extensions: ['json'] }] };
      return owner ? dialog.showSaveDialog(owner, options) : dialog.showSaveDialog(options);
    },
  });

  const pickFile = async (sender, options) => {
    if (!dialog || typeof dialog.showOpenDialog !== 'function') return null;
    const owner = (sender && typeof BrowserWindow?.fromWebContents === 'function' ? BrowserWindow.fromWebContents(sender) : null)
      ?? (typeof BrowserWindow?.getFocusedWindow === 'function' ? BrowserWindow.getFocusedWindow() : null)
      ?? undefined;
    const res = await dialog.showOpenDialog(owner, options);
    return res?.canceled || !res?.filePaths?.length ? null : res.filePaths[0];
  };

  const projectAgent = createProjectAgentApplicationService({
    validateDesignFeedback,
    validateInteractiveFeedback,
    resolveConversationId,
    getBotProfile,
    enabled,
    bindWorkspace: (sender) => workspace?.selectWorkspace?.(sender),
    chooseFolder: (sender, defaultPath) => pickFile(sender, {
      properties: ['openDirectory'],
      ...(defaultPath && existsSync(defaultPath) ? { defaultPath } : {}),
    }),
    chooseUploadFile: (sender) => pickFile(sender, { properties: ['openFile'] }),
    chooseAvatar: (sender) => pickFile(sender, {
      properties: ['openFile'],
      filters: [{ name: 'Images', extensions: ['png', 'jpg', 'jpeg', 'webp'] }],
    }),
    defaultChromeEndpoint,
    syncReboundWorkspace: workspace?.syncReboundWorkspace,
    rememberWorkspace: workspace?.rememberWorkspace,
    readManagedRoot: () => path.join(dataHome, 'projects', 'managed'),
    moveToTrash: async (folder) => {
      if (!shell?.trashItem) return { ok: false, code: 'TRASH_UNAVAILABLE' };
      await shell.trashItem(folder);
      return { ok: true };
    },
    removeWorkspace: workspace?.removeWorkspace,
    onViewing,
    onAccessPolicyUpdated: (policy) => {
      if (policy?.workspaceId) {
        cachedAccessPolicyRevisions.set(
          policy.workspaceId,
          `${policy.conversationId}:${policy.revision}:${policy.accessLevel}`,
        );
      }
    },
    broadcast: (channel, payload) => {
      if (channel === 'project-agent:changed') void refreshBotCache();
      broadcast?.(channel, payload);
    },
    readAgentStatus: (workspaceId) => classicCoreBridge?.readProjectBotAgentStatus?.(workspaceId),
    readEvidenceBody,
    readActivity: (workspaceId) => classicCoreBridge?.readProjectBotActivity?.(workspaceId) ?? null,
    readRecovery: (workspaceId) => classicCoreBridge?.readProjectBotRecovery?.(workspaceId) ?? null,
    diagnostics: diagnosticsExport.execute,
    classicCoreBridge,
  });

  const withUserDirectoryMutation = createWorkspaceMutationQueue();
  const botGit = createBotGitService({
    dataHome,
    resolveWorkspaceRoot: resolveBotWorkspaceRoot,
    withUserDirectoryMutation,
    scopeRevision: (workspaceId) => cachedAccessPolicyRevisions.get(workspaceId) ?? '',
  });

  if (typeof onReady === 'function') {
    const readInteractiveResult = createInteractiveTextReader({
      resultStore: interactive.resultStore,
      assertOwner: (owner) => {
        const profile = getBotProfile(owner.workspaceId);
        return profile?.status === 'active' && profile.agentConversationId === owner.conversationId;
      },
    });
    let needsYouRead = null;
    function listNeedsYouBots() {
      return needsYouRead ??= (async () => {
        if (!classicCoreBridge?.isAvailable?.()) return [];
        const result = await classicCoreBridge.projectBotList({ needsYouOnly: true });
        if (!result?.ok || !Array.isArray(result.items)) throw new Error(result?.code || 'bot_attention_unavailable');
        return result.items;
      })().finally(() => { needsYouRead = null; });
    }
    const remoteDirectory = {
      get: (ws) => {
        const item = findBotItem(ws);
        if (!item) return { ok: false, code: 'NOT_FOUND' };
        const entry = workspaceEntries().find((row) => row.workspaceId === ws);
        return { ok: true, item, path: entry?.realPath ?? '', profile: item.profile };
      },
      readIdentity: (ws) => {
        const profile = getBotProfile(ws);
        return profile ? { workspaceId: ws, displayName: profile.displayName, conversationId: profile.agentConversationId } : null;
      },
      getAsync: (ws) => classicCoreBridge?.isAvailable?.()
        ? classicCoreBridge.projectBotGet({ workspaceId: ws })
        : remoteDirectory.get(ws),
      workspaceIds: () => cachedBotItems.map((item) => item.workspaceId).filter(Boolean),
      workspacePaths: () => workspaceEntries().map((row) => row.realPath).filter(Boolean),
      conversationId: (ws) => resolveConversationId(ws),
      list: async () => {
        if (classicCoreBridge?.isAvailable?.()) {
          const res = await classicCoreBridge.projectBotList({});
          if (res?.ok && Array.isArray(res.items)) return updateCachedBotItems(res.items);
        }
        return cachedBotItems;
      },
      readConversation: async (ws, opts = {}) => {
        if (classicCoreBridge?.isAvailable?.()) {
          const res = await classicCoreBridge.projectBotReadConversation({ workspaceId: ws, ...opts });
          if (res && typeof res === 'object' && 'ok' in res) return res;
        }
        return { ok: false, code: 'RUNTIME_UNAVAILABLE' };
      },
      listSessions: async (ws) => {
        if (classicCoreBridge?.isAvailable?.()) {
          const res = await classicCoreBridge.projectBotListSessions({ workspaceId: ws });
          if (res?.ok && Array.isArray(res.sessions)) return res.sessions;
        }
        return [];
      },
      listApprovals: async (ws) => {
        if (classicCoreBridge?.isAvailable?.()) {
          const res = await classicCoreBridge.projectBotListApprovals({ workspaceId: ws });
          if (res?.ok && Array.isArray(res.approvals)) return res.approvals;
        }
        return [];
      },
    };
    const remoteInputQueue = {
      submitInput: async (input) => {
        if (!classicCoreBridge?.isProjectBotHostActive?.()) {
          const err = new Error('RUNTIME_UNAVAILABLE');
          err.code = 'RUNTIME_UNAVAILABLE';
          throw err;
        }
        const res = await classicCoreBridge.projectBotSubmitInput({
          workspaceId: input.workspaceId,
          inputId: input.inputId,
          surface: input.surface || 'remote',
          text: typeof input.text === 'string' ? input.text.trim() : '',
        });
        if (res?.ok && res.input) return res.input;
        const err = new Error(res?.code || 'INPUT_SUBMIT_FAILED');
        err.code = res?.code;
        throw err;
      },
    };
    onReady({
      projectAccess: {
        directory: remoteDirectory,
        inputQueue: remoteInputQueue,
        readInteractiveResult,
        readAccessPolicy: projectAgent.readAccessPolicy,
        readEvidence: projectAgent.readEvidence,
        containsDocumentWorktree: botGit.containsDocumentWorktree,
        getSession: () => null,
        getSessionAsync: async (sessionId) => {
          if (classicCoreBridge?.isAvailable?.()) {
            const res = await classicCoreBridge.projectBotGetSession({ sessionId, detail: 'report' });
            if (res?.ok && res.session) return res.session;
          }
          return null;
        },
        wake: (workspaceId) => {
          if (classicCoreBridge?.isProjectBotHostActive?.()) {
            void classicCoreBridge.projectBotWake(workspaceId).catch(() => {});
          }
        },
      },
      listItems: () => cachedBotItems,
      refreshBotCache,
      listNeedsYouBots,
      listTrayBots: () => remoteDirectory.list(),
      readNeedsYouCount: async () => (await listNeedsYouBots()).reduce((count, bot) => count + (Number(bot.state?.needsYou) || 0), 0),
      submitInput: (input) => projectAgent.submitInput(input),
      botName: (workspaceId) => {
        const profile = getBotProfile(workspaceId);
        return profile && profile.status !== 'archived' ? profile.displayName : '';
      },
      workspaceIdForConversation,
      interactive,
      readInputDraft: projectAgent.readInputDraft,
      notifyModelsChanged: () => notifyModelChange(),
      notifySettingsChanged: () => notifySettingsChanged(),
      dispose: () => {
        uninstallInteractive();
        interactive.close();
        projectAgent.dispose();
      },
    });
  }

  const memory = createProjectMemoryService({
    classicCoreBridge,
    onChanged: memoryChanged,
    showSaveDialog: async (options) => {
      if (!dialog || typeof dialog.showSaveDialog !== 'function') return { canceled: true };
      const parent = typeof BrowserWindow?.getFocusedWindow === 'function' ? BrowserWindow.getFocusedWindow() ?? undefined : undefined;
      return dialog.showSaveDialog(parent, options);
    },
  });

  return [
    ...createProjectAgentIpcRegistrations({
      projectAgent,
      readGitStatus: botGit.readGitStatus,
      botGit,
    }),
    ...createProjectMemoryIpcRegistrations({ memory }),
    ...createProjectObjectivesIpcRegistrations({ objectives }),
  ];
}

function readRegisteredArtifact(dataHome, ref, record) {
  if (typeof ref !== 'string' || !/^local-(?:shell|browser)-artifact:\/\//.test(ref)) return '';
  const target = resolveArtifactOpenPath(ref, {
    shell: path.join(dataHome, 'shell-artifacts'),
    browser: path.join(dataHome, 'browser-artifacts'),
  }, record?.createdAt);
  if (!target) return '';
  try {
    if (statSync(target).isDirectory() || /\.(png|jpe?g|webp|gif)$/i.test(target)) return ref;
    return readFileSync(target, 'utf8');
  } catch {
    return '';
  }
}
