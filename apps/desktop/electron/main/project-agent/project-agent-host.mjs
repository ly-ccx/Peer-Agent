import path from 'node:path';
import { existsSync, readFileSync, statSync, watch } from 'node:fs';
import {
  createBotDirectory,
  createBotProfileStore,
  createBotAccessPolicyAuthority,
  createProjectInputDraftStore,
  readInputImageBlob,
} from '../host-runtime/project-agent.mjs';
import { createProjectRegistry } from '../host-runtime/providers.mjs';
import { createInteractiveRuntime, createInteractiveTextReader } from '../host-runtime/interactive-results.mjs';
import { readStoredWorkHistory } from '@peer-agent/conversation-store/persisted-history';
import { flushObligationLog } from '../host-runtime/project-agent/obligation-log.mjs';
import { defaultChromeEndpoint } from './chrome-endpoint-path.mjs';
import { createProjectAgentApplicationService } from './project-agent-application-service.mjs';
import { createEvidenceReader } from './evidence-reader.mjs';
import { createEvidenceDeliveryProjection } from './evidence-deliveries.mjs';
import { createProjectAgentIpcRegistrations } from '../ipc/register-project-agent-ipc.mjs';
import { readFileRevision } from '../file-revision.mjs';
import { createBotModelDirectory } from './model-controls.mjs';
import { createBotGitService } from './bot-git-service.mjs';
import { createProjectObjectivesIpcRegistrations } from '../ipc/register-project-objectives-ipc.mjs';
import { createProjectObjectivesService } from './project-objectives-service.mjs';
import { createProjectMemoryIpcRegistrations } from '../ipc/register-project-memory-ipc.mjs';
import { createProjectMemoryService } from './project-memory-service.mjs';
import { resolveArtifactOpenPath } from '../task-overview-aggregator.mjs';
import { createDiagnosticsExport } from './diagnostics-export.mjs';
import { installDesktopInteractiveRuntime } from '../interactive-results/runtime-port.mjs';

/** Per-workspace serialization queue for desktop Git operations (replaces dormant executionScheduler). */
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
 * Desktop Project Bot host (ADR 133: Rust Peer Core owns all Bot execution, turns, sessions,
 * objectives, approvals, and memory). Electron retains only lightweight read-only identity
 * metadata, UI-filtered config watchers, desktop Git/dialog/interactive hosts, and IPC routing.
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
  readRuntimePolicy = getSettings,
  dialog,
  BrowserWindow,
  shell,
  listModels = () => [],
  onReady = null,
  onAppendedMessage = null,
  onViewing = null,
  acquireInteractiveRetentionCompatibility = null,
  classicCoreBridge = null,
} = {}) {
  const runtimeRoot = path.join(dataHome, 'project-runtime');
  const registry = createProjectRegistry({
    filePath: path.join(dataHome, 'projects', 'registry.json'),
  });
  const profileStore = createBotProfileStore({ rootDir: dataHome });
  const accessAuthority = createBotAccessPolicyAuthority({
    dataHome,
    profileStore,
    conversationStore,
    goalPlanStore,
    legacyAccessLevel: getSettings()?.localAccessLevel,
  });
  accessAuthority.initialize();

  const validateInteractiveFeedback = (row, workspaceId) => interactive.feedback.validate(row, workspaceId);
  const inputDrafts = createProjectInputDraftStore({ rootDir: runtimeRoot, validateInteractiveFeedback });
  const interactive = createInteractiveRuntime({
    rootDir: runtimeRoot,
    goalPlanStore,
    conversationStore,
    readPortableWorkHistory: (scope, readBudget) => readStoredWorkHistory(path.join(dataHome, 'conversations'), scope, readBudget),
    retentionPorts: { drafts: inputDrafts, acquireCompatibility: acquireInteractiveRetentionCompatibility },
    getBotConversationId(id) {
      const profile = profileStore.read(id);
      return profile?.status === 'active' ? profile.agentConversationId : undefined;
    },
    holdsLease: () => false,
    enabled: () => false,
    classifyContext: () => 'D3_private',
    getSession: () => null,
  });
  const uninstallInteractive = installDesktopInteractiveRuntime({ runtime: interactive, enabled: () => false });

  const readEvidenceBody = createEvidenceReader({
    resolveScopedRecord: (ref, context) => interactive.publications.resolveEvidence(ref, context),
    projectDeliveries: createEvidenceDeliveryProjection({
      getConversationId: id => profileStore.read(id)?.agentConversationId,
      getPlan: id => goalPlanStore.getPlan(id),
      getSession: () => null,
    }),
    findRecords: (refs, context) => {
      const bot = context && profileStore.read(context.workspaceId);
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
    readMessages: id => conversationStore.getPersistedConversationHistory(id)?.messages ?? [],
    readArtifact: (ref, record) => readRegisteredArtifact(dataHome, ref, record),
  });

  const modelFile = path.join(dataHome, 'llm-providers.json');
  const settingsFile = path.join(dataHome, 'settings.json');
  let observedModelRevision = readFileRevision(modelFile);
  // Only project-agent-relevant settings keys should trigger model/team invalidation
  // and renderer-wide project-agent:changed reloads. UI-only workbench/sidebar writes
  // (openByConversation, width, activeTab, documentSessions, etc.) must NOT cause a storm.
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
  function notifyModelChange(revision) {
    if (revision !== undefined && revision === observedModelRevision) return;
    observedModelRevision = revision;
    modelDirectory.invalidate();
    const workspaceIds = registry.list().map(row => row.workspaceId);
    if (workspaceIds.length) broadcast?.('project-agent:changed', { workspaceIds, memoryPolicyChanged: true });
  }
  const modelDirectory = createBotModelDirectory({
    listModels,
    readRouting: () => readRuntimePolicy()?.modelRouting ?? getSettings?.()?.modelRouting,
    revision: () => {
      if (existsSync(`${modelFile}.lock`)) return undefined;
      const models = readFileRevision(modelFile);
      // A synchronous migration during the first list can precede delivery
      // of directory events. Use the same revision fence on both paths.
      if (models !== undefined) notifyModelChange(models);
      const routing = readFileRevision(settingsFile);
      return models === undefined || routing === undefined ? undefined : `${models}|${routing}`;
    },
  });

  const policyWatchers = [
    [dataHome, false, name => name === 'settings.json' || name === 'llm-providers.json'],
    [path.join(dataHome, 'projects'), true, name => path.basename(name) === 'profile.json'],
    [runtimeRoot, false, name => name === 'memory-format.json'],
  ].flatMap(([directoryPath, recursive, matches]) => {
    try {
      const watcher = watch(directoryPath, { persistent: false, recursive }, (_event, filename) => {
        if (typeof filename !== 'string' || !matches(filename)) return;
        if (directoryPath === dataHome && filename === 'llm-providers.json') {
          notifyModelChange(readFileRevision(modelFile));
          return;
        }
        if (directoryPath === dataHome && filename === 'settings.json') {
          const nextFingerprint = readRelevantSettingsFingerprint();
          if (nextFingerprint !== null && observedSettingsFingerprint !== null && nextFingerprint === observedSettingsFingerprint) {
            return;
          }
          observedSettingsFingerprint = nextFingerprint;
        }
        if (directoryPath === dataHome) modelDirectory.invalidate();
        if (directoryPath === dataHome && filename === 'settings.json') {
          void classicCoreBridge?.refreshGlobalBotPreferences?.()?.catch(() => {});
          void classicCoreBridge?.refreshBotTeams?.()?.catch(() => {});
        }
        const workspaceIds = recursive ? [path.dirname(filename)] : registry.list().map(row => row.workspaceId);
        if (workspaceIds.length) broadcast?.('project-agent:changed', { workspaceIds, memoryPolicyChanged: true });
      });
      watcher.on('error', () => watcher.close());
      return [watcher];
    } catch {
      return [];
    }
  });

  const directory = createBotDirectory({
    registry,
    profileStore,
    conversationStore,
    listSessions: () => [],
    listApprovals: () => [],
    listPendingInputs: () => [],
    readAttention: () => [],
  });

  const workspaceIdForConversation = conversationId => {
    if (!conversationId) return '';
    for (const row of registry.list()) {
      const profile = profileStore.read(row.workspaceId);
      if (profile?.status === 'active' && profile.agentConversationId === conversationId) return row.workspaceId;
    }
    return '';
  };

  const resolveConversationId = workspaceId => {
    const profile = profileStore.read(workspaceId);
    return profile?.status === 'active' ? profile.agentConversationId : undefined;
  };

  const memoryChanged = workspaceId => {
    if (typeof broadcast === 'function') broadcast('project-agent:changed', { workspaceIds: [workspaceId] });
  };

  const objectives = createProjectObjectivesService({
    classicCoreBridge,
    enabled,
    holdsLease: workspaceId => classicCoreBridge?.isProjectBotHostActive?.() === true || holdsLease?.(workspaceId) === true,
    onAppendedMessage,
    onChanged: workspaceId => broadcast?.('project-agent:changed', { workspaceIds: [workspaceId] }),
  });

  const diagnosticsExport = createDiagnosticsExport({
    readReport: async () => {
      const result = await classicCoreBridge.projectBotDiagnostics();
      if (!result?.ok || !result.report) throw new Error('DIAGNOSTICS_UNAVAILABLE');
      return result.report;
    },
    chooseTarget: async sender => {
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
    enabled,
    directory,
    profileStore,
    inputDrafts,
    readInputImageBlob: (workspaceId, blobDigest, mimeType) => readInputImageBlob(runtimeRoot, workspaceId, blobDigest, mimeType),
    bindWorkspace: sender => workspace?.selectWorkspace?.(sender),
    chooseFolder: (sender, defaultPath) => pickFile(sender, {
      properties: ['openDirectory'],
      ...(defaultPath && existsSync(defaultPath) ? { defaultPath } : {}),
    }),
    chooseUploadFile: sender => pickFile(sender, { properties: ['openFile'] }),
    chooseAvatar: sender => pickFile(sender, {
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
    broadcast,
    readAgentStatus: workspaceId => classicCoreBridge?.readProjectBotAgentStatus?.(workspaceId),
    readEvidenceBody,
    listModels,
    readModelRouting: () => readRuntimePolicy()?.modelRouting ?? getSettings?.()?.modelRouting,
    modelDirectory,
    readActivity: workspaceId => classicCoreBridge?.readProjectBotActivity?.(workspaceId) ?? null,
    readRecovery: workspaceId => classicCoreBridge?.readProjectBotRecovery?.(workspaceId) ?? null,
    obligationBinding: workspaceId => classicCoreBridge?.isProjectBotWorkspaceOnline?.(workspaceId) ? 'registered' : 'absent',
    diagnostics: diagnosticsExport.execute,
    accessAuthority,
    classicCoreBridge,
    draftRootDir: runtimeRoot,
  });

  const resolveBotWorkspaceRoot = workspaceId => {
    const entry = registry.get(workspaceId);
    if (!entry) return undefined;
    const profile = profileStore.read(entry.workspaceId);
    return profile && profile.status !== 'archived' ? entry.realPath : undefined;
  };
  const withUserDirectoryMutation = createWorkspaceMutationQueue();
  const botGit = createBotGitService({
    dataHome,
    resolveWorkspaceRoot: resolveBotWorkspaceRoot,
    withUserDirectoryMutation,
    scopeRevision: workspaceId => {
      const result = accessAuthority.read(workspaceId);
      const policy = result.ok ? result.policy : undefined;
      return policy ? `${policy.conversationId}:${policy.revision}:${policy.accessLevel}` : null;
    },
  });

  if (typeof onReady === 'function') {
    const readInteractiveResult = createInteractiveTextReader({
      resultStore: interactive.resultStore,
      assertOwner: owner => {
        const profile = profileStore.read(owner.workspaceId);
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
      get: (ws) => directory.get(ws),
      readIdentity: (ws) => directory.readIdentity(ws),
      getAsync: (ws) => classicCoreBridge?.isAvailable?.()
        ? classicCoreBridge.projectBotGet({ workspaceId: ws })
        : directory.get(ws),
      workspaceIds: () => directory.workspaceIds(),
      workspacePaths: () => directory.workspacePaths(),
      conversationId: (ws) => directory.conversationId(ws),
      list: async () => {
        if (classicCoreBridge?.isAvailable?.()) {
          const res = await classicCoreBridge.projectBotList({});
          if (res?.ok && Array.isArray(res.items)) return res.items;
        }
        return directory.list();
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
      listItems: () => directory.list(),
      listNeedsYouBots,
      listTrayBots: () => remoteDirectory.list(),
      readNeedsYouCount: async () => (await listNeedsYouBots()).reduce((count, bot) => count + (Number(bot.state?.needsYou) || 0), 0),
      submitInput: (input) => projectAgent.submitInput(input),
      botName: (workspaceId) => {
        const profile = profileStore.read(workspaceId);
        return profile && profile.status !== 'archived' ? profile.displayName : '';
      },
      workspaceIdForConversation,
      interactive,
      readInputDraft: projectAgent.readInputDraft,
      dispose: () => {
        for (const watcher of policyWatchers) watcher.close();
        uninstallInteractive();
        interactive.close();
        accessAuthority.close();
        projectAgent.dispose();
        return flushObligationLog();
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
