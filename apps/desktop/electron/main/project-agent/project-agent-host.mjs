import { syncApprovalConversation } from './approval-conversation.mjs';
import {
  shouldPauseForHostHandoff
} from "@peer-agent/runtime-node/project-agent";
import {
  createProjectAgentHost as createPortableProjectAgentHost
} from "@peer-agent/runtime-node/project-agent";
import {createDesktopObjectiveWatchHost} from './objective-watch-host.mjs';
import path from 'node:path';
import { defaultChromeEndpoint } from './chrome-endpoint-path.mjs';
import { existsSync, readFileSync, statSync, watch } from 'node:fs';
import { projectConversationHistory } from '@peer-agent/runtime-core';
import { createBotSqliteAdapter, createSessionService } from '@peer-agent/conversation-store';

import {
  createApprovalStore,
  applyStartupApprovalRecovery
} from "@peer-agent/runtime-node/storage";
import {
  createObjectiveStore,
  createObjectiveActions,
  createObjectiveService,
  createBotDirectory,
  createBotSummaryHistory,
  createBotSearchHistory,
  createBotConversationHistory,
  createBotLifecycle,
  createBotProfileStore,
  createBotAccessPolicyAuthority,
  createInputQueue,
  createProjectInputDraftStore,
  createDigestQueue,
  createProjectAgentRunner,
  inQuietHours,
  createProjectInbox,
  createAgentEventPublisher,
  createWatchPublisher,
  normalizeProjectAgentSettings,
  createSessionSupervisor,
  createExecutionScheduler,
  createProjectDiagnostics,
  createCircuitBreaker,
  createProjectRecovery,
  supervisorEventId
} from "@peer-agent/runtime-node/project-agent";
import {
  createProjectRegistry
} from "@peer-agent/runtime-node/providers";
import {
  resolveRoleRoute
} from "@peer-agent/runtime-node/models";
import { createProjectAgentApplicationService } from './project-agent-application-service.mjs';
import { createDelegationFactsReader } from './delegation-facts-reader.mjs';
import { createManagedFolder } from './managed-folder.mjs';
import { createEvidenceReader } from './evidence-reader.mjs';
import { createEvidenceDeliveryProjection, createScopedExternalEvidenceReader } from './evidence-deliveries.mjs';
import { createProjectAgentIpcRegistrations } from '../ipc/register-project-agent-ipc.mjs';
import { readFileRevision } from '../file-revision.mjs';
import { createBotModelDirectory } from './model-controls.mjs';
import { createBotGitService } from './bot-git-service.mjs';
import { createProjectObjectivesIpcRegistrations } from '../ipc/register-project-objectives-ipc.mjs';
import { createProjectObjectivesService } from './project-objectives-service.mjs';
import { createProjectMemoryIpcRegistrations } from '../ipc/register-project-memory-ipc.mjs';
import { installSessionVerification, createSessionVerification } from './session-verification.mjs';
import { installProjectProactivity } from './proactivity-port.mjs';
import { installDeliveryFacts } from './delivery-facts-port.mjs';
import { createProjectMemoryService } from './project-memory-service.mjs';
import { resolveArtifactOpenPath } from '../task-overview-aggregator.mjs';
import { installDelegation } from './delegation-port.mjs';
import { readPersistedObligationGrants } from '@peer-agent/runtime-node/execution-obligation';
import { flushObligationLog } from '@peer-agent/runtime-node/obligation-log';
import { workBudgetBinding } from '@peer-agent/runtime-node/work-budget';
import { createDesktopProjectFacts } from './project-facts.mjs';
import { createProjectLifecycleEffects } from './project-lifecycle-effects.mjs';
import { createDiagnosticsExport } from './diagnostics-export.mjs';
import { retryProjectAgentTurn } from './response-retry.mjs';
import { createInteractiveRuntime, createInteractiveTextReader } from '@peer-agent/runtime-node/interactive-results';
import { readStoredWorkHistory } from '@peer-agent/conversation-store/persisted-history';
import { installDesktopInteractiveRuntime } from '../interactive-results/runtime-port.mjs';
import { createDesktopRecoveryController } from './project-recovery-controller.mjs';

/** Current user inputs become the model messages, including bounded image thumbnails. */
export function messagesFromUserInputs(plan) {
  const inputs = Array.isArray(plan?.userInputs) ? plan.userInputs : [];
  if (inputs.length === 0) return null;
  const projected = projectConversationHistory(inputs.map((item) => ({
    role: 'user',
    content: typeof item?.text === 'string' ? item.text : '',
    attachments: Array.isArray(item?.attachments) ? item.attachments : [],
    resourceFeedback: item?.resourceFeedback,
  }))).messages;
  if (projected.length === 0) return null;
  return projected.map((message) => ({ role: message.role, content: message.content }));
}

function fileStamp(file) {
  try {
    const stat = statSync(file);
    return `${stat.mtimeMs}:${stat.size}`;
  } catch {
    return 'missing';
  }
}

/**
 * 桌面装配：只为当前进程持有租约、并且已经有代理对话的项目创建 runner。
 * main / IPC 在 B2-13 接入。输入从 consume() 的返回值入队，不再听 onCommitted。
 */
export function createProjectAgentHost(options = {}) {
  return createPortableProjectAgentHost({ ...options, onActivity: activity => options.broadcast?.('project-agent:activity', activity) });
}

export function registerDesktopProjectAgent({
  validateDesignFeedback,
  enabled,
  dataHome,
  conversationStore,
  goalPlanStore,
  goalRunner,
  agentTurnExecutor,
  workspace,
  broadcast,
  holdsLease,
  acquireLease = null,
  releaseLease = null,
  hostLeases = null,
  getSettings,
  readRuntimePolicy = getSettings,
  mergeSettings,
  dialog,
  BrowserWindow,
  shell,
  listModels = () => [],
  readUiDelivery = null,
  readLeaseEpoch = null,
  onReady = null,
  onAppendedMessage = null,
  onViewing = null,
  configurePermissions = null,
  acquireInteractiveRetentionCompatibility = null,
  classicCoreBridge = null,
} = {}) {
  const runtimeRoot = path.join(dataHome, 'project-runtime');
  const botHistory = conversationStore.createHistoryProjection?.(history => history.messages, { immutableInput: true, maxEntries: 8, maxBytes: 32 * 1024 * 1024 });
  const messageIds = conversationStore.createHistoryProjection?.(history => history.messages.map(message => message.id), { immutableInput: true });
  const conversationMessages = createBotConversationHistory(conversationStore);
  const inputFacts = conversationStore.createHistoryProjection?.(history => history.messages.filter(message =>
    message.kind === 'agent_reply' || message.kind === 'agent_turn' || message.card === 'agent_stopped'
  ).map(message => ({ id: message.id, role: message.role, kind: message.kind, card: message.card,
    turnId: message.turnId, replyTo: message.replyTo, meta: { replyTo: message.meta?.replyTo },
    userInputs: message.userInputs?.map(input => ({ inputId: input.inputId })) })), { immutableInput: true });
  const readCanonicalMessages = id => botHistory ? botHistory(id) || [] : conversationStore.getPersistedConversationHistory(id)?.messages || [];
  let host = null;
  let objectiveWatches=null;
  const rustBotHostOwned = () => (
    classicCoreBridge?.isProjectBotHostOwnedOrPending?.() === true
    || classicCoreBridge?.isProjectBotHostActive?.() === true
  );
  function isStockProject(workspaceId) {
    const profile = profileStore.read(workspaceId);
    return profile?.status === 'active' && profile.kind !== 'global';
  }
  const ownsProject = workspaceId => enabled() && !rustBotHostOwned() && isStockProject(workspaceId) && holdsLease(workspaceId) === true;
  const executionScheduler = agentTurnExecutor?.executionScheduler ?? goalRunner?.executionScheduler ?? createExecutionScheduler();
  executionScheduler.configure({ rootDir: runtimeRoot, getConcurrency: () => readRuntimePolicy()?.projectAgent?.concurrency, isWorkspaceReady: workspaceId => host?.isReady(workspaceId) === true,
    isPlanRecoveryHeld: plan => host?.sessionHeld(plan?.delegationOrigin?.workspaceId, plan?.delegationOrigin?.sessionId) === true });
  const readEvidenceBody = createEvidenceReader({
    resolveScopedRecord: (ref, context) => interactive.publications.resolveEvidence(ref, context),
    readScopedExternal: createScopedExternalEvidenceReader({ findWatch: ref => objectiveWatches?.resolveEvidence(ref),
      readWatchBody: ref => objectiveWatches?.readEvidenceBody(ref) }),
    projectDeliveries: createEvidenceDeliveryProjection({ getConversationId: id => profileStore.read(id)?.agentConversationId,
      getPlan: id => goalPlanStore.getPlan(id), getSession: id => supervisor.get({ sessionId: id, detail: 'report' }) }),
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
    readExternal: ref => objectiveWatches?.readEvidenceBody(ref) || null,
  });
  const registry = createProjectRegistry({
    filePath: path.join(dataHome, 'projects', 'registry.json'),
  });
  const approvalStore = createApprovalStore({ rootDir: runtimeRoot,
    onChanged: ({ workspaceId, record }) => {
      try { syncApprovalConversation({ record, profile: profileStore.read(workspaceId), conversationStore, appendMessage }); }
      catch (error) { console.warn('[project-agent] approval presentation failed:', error?.message || error); }
      if (workspaceId) broadcast?.('project-agent:changed', { workspaceIds: [workspaceId] });
    },
  });
  const profileStore = createBotProfileStore({ rootDir: dataHome });
  const accessAuthority = createBotAccessPolicyAuthority({ dataHome, profileStore, conversationStore, goalPlanStore,
    legacyAccessLevel: getSettings()?.localAccessLevel });
  accessAuthority.initialize();
  const interactiveEnabled = workspaceId => ownsProject(workspaceId) && readRuntimePolicy()?.projectAgent?.interactiveResults === true;
  const validateInteractiveFeedback = (row, workspaceId) => interactive.feedback.validate(row, workspaceId);
  const inputDrafts = createProjectInputDraftStore({ rootDir: runtimeRoot, validateInteractiveFeedback });
  const inputQueue = createInputQueue({
    rootDir: runtimeRoot,
    validateInteractiveFeedback,
    holdsLease: ownsProject,
    resolveConversationId,
    hasMessage,
    appendMessage,
  });
  const interactive = createInteractiveRuntime({ rootDir: runtimeRoot, goalPlanStore, conversationStore,
    readPortableWorkHistory: (scope, readBudget) => readStoredWorkHistory(path.join(dataHome, 'conversations'), scope, readBudget),
    retentionPorts: { inputQueue, drafts: inputDrafts, acquireCompatibility: acquireInteractiveRetentionCompatibility },
    getBotConversationId(id) {
      const profile = profileStore.read(id);
      return profile?.status === 'active' ? profile.agentConversationId : undefined;
    }, holdsLease: ownsProject, enabled: interactiveEnabled,
    classifyContext: () => 'D3_private', getSession: (id, detail = 'report') => supervisor.get({ sessionId: id, ...(detail === 'report' ? { detail } : {}) }) });
  const uninstallInteractive = installDesktopInteractiveRuntime({ runtime: interactive, enabled: interactiveEnabled });
  configurePermissions?.(approvalStore);
  const memoryChanged = workspaceId => {
    if (typeof broadcast === 'function') broadcast('project-agent:changed', { workspaceIds: [workspaceId] });
  };
  // Observe externally applied CLI/CAS updates, including standalone updates.
  // Decisions and revisions still come from Native Core after invalidation.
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
  const modelDirectory = createBotModelDirectory({
    listModels,
    readRouting: () => readRuntimePolicy()?.modelRouting ?? getSettings?.()?.modelRouting,
    revision: () => {
      // Keep the legacy migration retry path live if its lock is held.
      if (existsSync(`${modelFile}.lock`)) return undefined;
      const models = readFileRevision(modelFile);
      const routing = readFileRevision(settingsFile);
      return models === undefined || routing === undefined ? undefined : `${models}|${routing}`;
    },
  });
  const policyWatchers = [
    [dataHome, false, name => name === 'settings.json' || name === 'llm-providers.json'],
    [path.join(dataHome, 'projects'), true, name => path.basename(name) === 'profile.json'],
    [runtimeRoot, false, name => name === 'memory-format.json'],
  ].flatMap(([directory, recursive, matches]) => {
    try {
      const watcher = watch(directory, { persistent: false, recursive }, (_event, filename) => {
        if (typeof filename !== 'string' || !matches(filename)) return;
        if (directory === dataHome && filename === 'llm-providers.json') {
          const revision = readFileRevision(modelFile);
          if (revision !== undefined && revision === observedModelRevision) return;
          observedModelRevision = revision;
        }
        if (directory === dataHome && filename === 'settings.json') {
          const nextFingerprint = readRelevantSettingsFingerprint();
          if (nextFingerprint !== null && observedSettingsFingerprint !== null && nextFingerprint === observedSettingsFingerprint) {
            return;
          }
          observedSettingsFingerprint = nextFingerprint;
        }
        if (directory === dataHome) modelDirectory.invalidate();
        if (directory === dataHome && filename === 'settings.json') {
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
  const inbox = createProjectInbox({ rootDir: runtimeRoot });
  inbox.append = createAgentEventPublisher({ inbox: { append: inbox.append }, conversationStore,
    findSession: (id, event) => goalPlanStore.getPlan(event.planId || supervisor.get({ sessionId: id })?.planId),
    onChanged: workspaceId => {
      broadcast?.('project-agent:changed', { workspaceIds: [workspaceId] });
      if (!rustBotHostOwned()) void host?.sync([workspaceId]).catch(() => {});
    },
  });
  const verification = createSessionVerification({
    goalPlanStore,
    verifySession: (plan, focus, context) => goalRunner?.verifyDelegatedSession?.({ plan, focus, workId: context?.workId }),
    readReport: plan => supervisor.readReportSummary(plan.delegationOrigin.sessionId, plan),
    completeRecheck: input => goalRunner?.completeRecheck?.(input),
  });
  const objectiveStore = createObjectiveStore({rootDir:dataHome});
  const objectiveActions=createObjectiveActions({rootDir:runtimeRoot});
  let objectiveService;
  const supervisor = createSessionSupervisor({
    objectives: {prepareSpawn:(...args)=>objectiveService.prepareSpawn(...args),linkSession:(...args)=>objectiveService.linkSession(...args)},
    conversationStore,
    goalPlanStore,
    goalRunner,
    executionScheduler,
    canManageWorkspace: ownsProject,
    deferRecovery: true,
    // ADR 127 UO-06: the delegated-closure policy comes from the bot profile (UO-01 seam).
    // An unrecognized stored tier reads as a closed gate, never a silent downgrade to ask.
    unknownOutcomePolicy: workspaceId => {
      const result = profileStore.readUnknownOutcomePolicy(workspaceId);
      if (result.ok) return result.policy;
      return result.code === 'NOT_FOUND' ? null : { tier: result.code };
    },
    readDelegationCapabilities: input => agentTurnExecutor?.readDelegationCapabilities?.(input),
    readResourceFeedback: interactive.feedback.restore,
    projectReportEvidence: interactive.publications.projectReportEvidence,
    recoverStoppedPublications: interactive.recoverWorkspace,
    approvalStore,
    captureMemorySnapshot: false,
    resolveModel: (input) => agentTurnExecutor?.resolveGoalRole?.({
      ...input,
      workerModelProviderId: input.workerModel?.modelProviderId,
      projectPolicy: profileStore.read(input.workspaceId)?.modelPolicy,
    }) ?? { ok: false, missing: 'agent_turn_executor_unavailable' },
    resolveAcceptancePolicy: (workspaceId, plan) => plan?.delegationOrigin?.objectiveId ? objectiveService.acceptancePolicy(workspaceId,plan.delegationOrigin.objectiveId) : profileStore.read(workspaceId)?.acceptancePolicy,
    readSessionFacts: (plan) => ({ autoHandoffOnPolicyAccept: profileStore.read(plan.delegationOrigin.workspaceId)?.autoHandoffOnPolicyAccept === true, hostAuthority: {
      ...(verification.facts(plan.delegationOrigin.sessionId, plan) || {}),
      ...(typeof readUiDelivery === 'function' ? { uiDeliveryRequired: readUiDelivery(plan)?.required === true, uiDelivery: readUiDelivery(plan) } : {}),
    } }),
    emitEvent: (event) => inbox.append(event.workspaceId, [{ ...event, eventId: event.eventId || supervisorEventId(event) }]),
    readPlanApproval: (workspaceId) => profileStore.read(workspaceId)?.planApproval,
    onObligationChanged: fact => broadcast?.('project-agent:obligation-grants', fact),
  });
  objectiveService = createObjectiveService({store:objectiveStore,actions:objectiveActions,readSessions:workspaceId=>supervisor.sessionsForProject(workspaceId),canManageWorkspace:ownsProject,resolveConversationId,
    readConversation: readCanonicalMessages,
    readSession: id => { const session=supervisor.get({sessionId:id,detail:'report'}); return session ? {...session,evidenceRefs:session.report?.evidenceRefs || []} : null; },
    resolveEvidence: (ref, context) => {
      for (const session of context?.sessions ?? []) {
        const plan = goalPlanStore.getPlan(session.planId ?? session.report?.planId);
        const origin = plan?.delegationOrigin;
        if (origin?.workspaceId !== context.workspaceId || origin.sessionId !== session.sessionId) continue;
        const [record] = goalPlanStore.findEvidenceIndexRecords([ref], plan);
        if (record) return { ...record, workspaceId: origin.workspaceId, sessionId: origin.sessionId };
      }
      return objectiveWatches?.resolveEvidence(ref) || null;
    },
    decorateView:(workspaceId,item)=>{const view=objectiveWatches?.decorateView(workspaceId,item)||item;return {...view,usage:{...view.usage,autoSessions:objectiveActions.usage(workspaceId,item.objectiveId)}};},
    onChanged: workspaceId => { if(typeof broadcast==='function')broadcast('project-agent:changed',{workspaceIds:[workspaceId]});objectiveWatches?.changed(workspaceId); },
  });
  objectiveWatches=createDesktopObjectiveWatchHost({rootDir:runtimeRoot,store:objectiveStore,ownsProject,isReady:workspaceId=>host?.isReady(workspaceId)===true,
    resolveWorkspacePath:workspaceId=>registry.get(workspaceId)?.path,readSessions:workspaceId=>supervisor.sessionsForProject(workspaceId).map(row=>({...row,verdict:supervisor.acceptance(row.sessionId)?.verdict})),agentTurnExecutor,projectPolicy:workspaceId=>profileStore.read(workspaceId)?.modelPolicy,inbox,
    wake:workspaceId=>{void host?.sync([workspaceId]).catch(()=>{});},onChanged:workspaceId=>broadcast?.('project-agent:changed',{workspaceIds:[workspaceId]})});
  const objectives = createProjectObjectivesService({service:objectiveService,store:objectiveStore,profileStore,conversationStore,classicCoreBridge,
    enabled:enabled,holdsLease,onAppendedMessage,onChanged:workspaceId=>{if(typeof broadcast==='function')broadcast('project-agent:changed',{workspaceIds:[workspaceId]});objectiveWatches?.changed(workspaceId);},
  });
  const uninstallDelegation = installDelegation({ supervisor, objectives:objectiveService, storeDir: runtimeRoot });
  const uninstallVerification = installSessionVerification(verification);
  const projectFacts = createDesktopProjectFacts({ requirePreparedCoordination: true, supervisor, approvalStore, profileStore, conversationStore, runtimeRoot,objectiveProposals:workspaceId=>objectiveActions.pending(workspaceId).filter(row=>{const item=objectiveStore.get(workspaceId,row.objectiveId);return item?.status==='active'&&!item.pendingConfirmation&&item.autonomy!=='report_only'&&item.version===row.version;}) });
  const uninstallDelivery = installDeliveryFacts({
    readResultReferences: interactive.publications.replyReferences,
    read(view) {
      const settings = normalizeProjectAgentSettings(readRuntimePolicy()?.projectAgent);
      const level = profileStore.read(view?.workspaceId)?.proactivity;
      return {
        ...projectFacts.delivery(view?.workspaceId),
        ...objectiveWatches?.deliveryFacts(view),
        proactivity: settings.proactivity,
        ...(typeof level === 'string' && level !== 'inherit' ? { botLevel: level } : {}),
        quietHours: inQuietHours(new Date(), settings.quietHours),
      };
    },
  });
  const uninstallProactivity = installProjectProactivity({
    set({ workspaceId, level }) {
      const profile = profileStore.read(workspaceId);
      if (!profile || profile.status === 'archived') return { ok: false, error: 'not_found' };
      const saved = profileStore.save({ ...profile, proactivity: level });
      if (!saved?.ok) return { ok: false, error: saved?.code || 'save_failed' };
      return { ok: true, level };
    },
  });
  const summaryHistory = createBotSummaryHistory(conversationStore);
  const botAdapter = createBotSqliteAdapter(conversationStore);
  const botSessions = createSessionService(botAdapter);
  const searchHistory = createBotSearchHistory(conversationStore);
  const directory = createBotDirectory({
    rootDir: dataHome,
    registry,
    readMessages: readCanonicalMessages,
    readConversationMessages: conversationMessages || readCanonicalMessages,
    readInteractionPage: typeof conversationStore.readInteractionPage === 'function'
      ? async (id, params = {}) => {
        const page = await botSessions.getWindow({
          conversationId: id,
          ...(params.limit != null ? { limit: params.limit } : {}),
          ...(params.before ? { before: params.before } : {}),
        });
        if (!page || page.diagnostic === true) return null;
        return {
          messages: page.window,
          nextCursor: page.cursor,
          sourceVersion: page.sourceVersion,
          contentRevision: page.meta?.contentRevision,
          conversationId: id,
        };
      }
      : undefined,
    readInteractionProcess: conversationStore.readInteractionProcess?.bind(conversationStore),
    readSummaryMessages: summaryHistory,
    readSummaryMessagesBatch: (ids) => new Map(ids.map((id) => [id, summaryHistory(id) || []])),
    readMessagesBatch: botHistory ? ids => new Map(ids.map(id => [id, botHistory(id) || []]))
      : typeof conversationStore.getPersistedConversationHistories === 'function'
        ? ids => new Map([...conversationStore.getPersistedConversationHistories(ids)].map(([id, history]) => [id, history?.messages || []])) : null,
    listSessions: (workspaceId) => supervisor.list({ workspaceId }),
    readSessionsBatch: ids => supervisor.listByWorkspaceIds(ids),
    getSession: (sessionId) => supervisor.get({ sessionId }),
    listApprovals: (workspaceId) => approvalStore.list({ workspaceId }),
    readApprovalsBatch: ids => approvalStore.listByWorkspaceIds(ids),
    readCards: (workspaceId) => projectFacts.cards(workspaceId),
    readQuestionCards: (workspaceId, sessions) => projectFacts.questionCards(workspaceId, sessions),
  });
  const lifecycle = createBotLifecycle({
    rootDir: dataHome,
    enabled: enabled,
    registry,
    conversationStore,
    spawn: async (request) => {
      await host.sync([request.workspaceId]);
      if (!host.isReady(request.workspaceId)) return { error: 'recovery_pending' };
      const anchorMessageId = `lifecycle-${request.kind}-${request.workspaceId}`;
      if (!hasMessage(request.conversationId, anchorMessageId)) appendMessage(request.conversationId, {
        id: anchorMessageId, role: 'user', kind: 'user_input', content: request.task.brief,
      });
      return supervisor.spawn({ ...request.task, anchorMessageIds: [anchorMessageId] }, {
        workspaceId: request.workspaceId, parentConversationId: request.conversationId, workspacePath: request.workspacePath,
      });
    },
    removeWorkspace: (folder) => workspace.removeWorkspace(folder),
    moveToTrash: (folder) => shell.trashItem(folder),
    resumeWorkspace: workspaceId => host.restart(workspaceId),
    stopWorkspace: async workspaceId => {
      if (!ownsProject(workspaceId)) return { ok: false, code: 'HOST_OFFLINE' };
      host.stop(workspaceId);
      await objectiveWatches.stopWorkspace(workspaceId);
      const result = await supervisor.cancelWorkspace(workspaceId);
      if (!result.ok) return { ok: false, code: result.error || 'STOP_FAILED' };
      releaseLease?.(workspaceId);
      return { ok: true };
    },
  });
  if (enabled() && !rustBotHostOwned()) {
    try {
      const settings = typeof getSettings === 'function' ? getSettings() : null;
      const workspaces = Array.isArray(settings?.workspaces) ? settings.workspaces : [];
      lifecycle.ensureBots(workspaces);
    } catch (error) {
      console.warn('[project-agent] ensure bots failed:', error);
    }
  }

  function resolveConversationId(workspaceId) {
    return directory.conversationId(workspaceId);
  }

  function hasMessage(conversationId, messageId) {
    return messageIds ? (messageIds(conversationId) || []).includes(messageId)
      : readCanonicalMessages(conversationId).some(message => message?.id === messageId);
  }

  function appendMessage(conversationId, message) {
    botAdapter.append({ conversationId, message });
    if (typeof onAppendedMessage !== 'function') return;
    try {
      onAppendedMessage({ conversationId, message });
    } catch (error) {
      console.warn('[project-agent-notifier] append hook failed:', error);
    }
  }

  function workspaceIdForConversation(conversationId) {
    const id = typeof conversationId === 'string' ? conversationId : '';
    if (!id) return '';
    for (const workspaceId of directory.workspaceIds()) {
      if (directory.conversationId(workspaceId) === id) return workspaceId;
    }
    return '';
  }

  host = createProjectAgentHost({
    rootDir: runtimeRoot,
    readLeaseEpoch,
    holdsLease: ownsProject,
    acquireLease: workspaceId => { if (enabled() && !rustBotHostOwned() && isStockProject(workspaceId)) return acquireLease?.(workspaceId); },
    readMessages: readCanonicalMessages,
    readInputFacts: inputFacts || readCanonicalMessages,
    restoreQueue: workspaceId => { interactive.recoverWorkspace(workspaceId); applyStartupApprovalRecovery({approvalStore, goalPlanStore, canRecover: row => row.workspaceId === workspaceId}); return supervisor.recoverQueue(workspaceId); },
    recoverTasks: workspaceId => goalRunner?.recoverContextCheckpoints?.({ workspaceId, deferPump: true }),
    restoreWatches:objectiveWatches.restore,stopWatches:objectiveWatches.stopWorkspace,
    activateSessions: workspaceId => supervisor.resumeRecovered(workspaceId),
    listWorkspaceIds: () => (rustBotHostOwned() ? [] : directory.workspaceIds().filter(isStockProject)),
    readOwnedWorkspaceIds: ids => (enabled() && !rustBotHostOwned()) ? ids.filter(id => holdsLease(id) === true) : [],
    resolveConversationId,
    hasMessage,
    appendMessage,
    inbox,
    resolveModel: (input) => agentTurnExecutor?.resolveGoalRole?.({ ...input, projectPolicy: profileStore.read(input.workspaceId)?.modelPolicy }) ?? { ok: false, missing: 'agent_turn_executor_unavailable' },
    resolveContext:({workspaceId,...scope})=>({coordination:supervisor.coordinationFacts(workspaceId,resolveConversationId(workspaceId),scope),objectives:objectiveService.list({}, {workspaceId,conversationId:resolveConversationId(workspaceId)}).items?.slice(0,16)||[],objectiveProposals:objectiveActions.list(workspaceId).filter(row=>row.mode==='proposal'&&['proposed','reserved'].includes(row.state)).slice(0,16)}),
    resolveRoster: (workspaceId) => supervisor.list({ workspaceId }),
    resolveTurnRoster: scope => supervisor.summaries(scope),
    reconcileSessions: () => (rustBotHostOwned() ? Promise.resolve() : supervisor.reconcile()),
    reconcileVerification: input => verification.reconcileInterrupted(input),
    findEvidenceRecords: (refs, conversationId, workspaceId) =>
      conversationId === profileStore.read(workspaceId)?.agentConversationId
        ? goalPlanStore.findConversationEvidenceRecords(refs, conversationId)
        : [],
    readResourceClaims: workspaceId => executionScheduler.resourceSnapshot().filter(row => row.workspaceId === workspaceId),
    resourceWaits: supervisor.resourceWaits,
    ...createProjectLifecycleEffects({ objectiveService,profileStore, lifecycle, supervisor, conversationStore, resolveConversationId, broadcast,
      memoryEnabled: () => false,
      resolveEvidence: (ref, { workspaceId, sessionId }) => {
        const session = supervisor.get({ sessionId, detail: 'report' });
        const planId = session?.planId ?? session?.report?.planId;
        return session?.workspaceId === workspaceId && planId
          ? readEvidenceBody(ref, { context: { workspaceId, task: { sessionId, planId } } })?.text || ''
          : '';
      } }),
    executeTurn: async (input) => {
      const history = typeof conversationStore.readInteractionContext === 'function'
        ? (await conversationStore.readInteractionContext(input.conversationId))?.messages || []
        : conversationStore.getPersistedConversationHistory(input.conversationId)?.messages || [];
      const messages = projectConversationHistory(history.filter((message) => message.kind === 'user_input' || message.kind === 'agent_reply' || !message.kind && ['user', 'assistant'].includes(message.role))).messages;
      if (typeof agentTurnExecutor?.runTurn !== 'function') {
        throw new Error('peer_core_not_ready');
      }
      return agentTurnExecutor.runTurn({
        ...input,
        messages,
        ephemeral: true,
        ...(input.plan?.reminder ? { runtimeReminders: [input.plan.reminder] } : {}),
        workspacePath: registry.get(input.workspaceId)?.path,
      });
    },
    onRecoveryStatus: workspaceId => broadcast?.('project-agent:changed', { workspaceIds: [workspaceId] }),
    onStatus: (workspaceId) => {
      if (typeof broadcast === 'function') broadcast('project-agent:changed', { workspaceIds: [workspaceId] });
    },
    broadcast,
    inputQueue,
    readSettings: readRuntimePolicy,
    getWindows: () => BrowserWindow.getAllWindows().filter((window) => !window.isDestroyed()),
    readFacts: createDelegationFactsReader({ conversationStore, goalPlanStore }),
    subscribePlans: (listener) => (
      typeof goalPlanStore?.subscribeChanges === 'function'
        ? goalPlanStore.subscribeChanges((event) => {
          if (rustBotHostOwned()) return;
          // 本进程自己的 runner 计数回写会追加 .changes.jsonl。
          // 那条尾通知不能再排一次全量 sweep，否则大计划每秒写盘就把主进程叫醒。
          if (event?.writerPid === process.pid && event?.changeKind === 'runner-progress') return;
          listener();
        })
        : () => {}
    ),
  });
  const uninstallYield = hostLeases?.setYieldHandler?.(async (workspaceId, reason) => {
    host.drain(workspaceId);
    const sessions = supervisor.sessionsForProject(workspaceId);
    if (reason !== 'lost') for (const session of sessions) {
      if (shouldPauseForHostHandoff(goalPlanStore.getPlan(session.planId))) goalRunner.pause(session.planId, 'host_handoff');
    }
    await agentTurnExecutor?.stop?.(workspaceId);
    await objectiveWatches.stopWorkspace(workspaceId);
    await Promise.allSettled(sessions.map(session => goalRunner.waitForIdle?.(session.planId)));
  });
  objectiveWatches.start(() => (rustBotHostOwned() ? [] : directory.workspaceIds()));
  const diagnosticsReader = createProjectDiagnostics({
    readProjects: () => {
      const active = new Set(directory.workspaceIds());
      return registry.diagnosticSnapshot().filter(project => active.has(project.workspaceId));
    },
    readLease: workspaceId => hostLeases?.diagnosticSnapshot?.(workspaceId) ?? null,
    readInput: inputQueue.diagnosticSnapshot,
    readInbox: inbox.diagnosticSnapshot,
    readApprovals: workspaceId => approvalStore.list({ workspaceId }),
    readObjectives: objectiveStore.list,
    readWatch: objectiveWatches.state.get,
    readTurns: workspaceId => conversationStore.getPersistedConversationHistory(resolveConversationId(workspaceId))?.messages || [],
    readScheduler: executionScheduler.diagnosticSnapshot,
  });
  const diagnostics = createDiagnosticsExport({
    readReport: () => {
      if (classicCoreBridge?.isAvailable?.()) {
        let scheduler = null;
        let schedulerUnavailable = false;
        try {
          scheduler = executionScheduler.diagnosticSnapshot();
        } catch {
          schedulerUnavailable = true;
        }
        return classicCoreBridge
          .projectBotDiagnostics({ scheduler, schedulerUnavailable })
          .then((res) => {
            if (res?.ok && res.report) return res.report;
            throw new Error(res?.code || 'DIAGNOSTICS_UNAVAILABLE');
          });
      }
      return diagnosticsReader.read();
    },
    chooseTarget: sender => {
    const parent = sender ? BrowserWindow.fromWebContents(sender) : undefined;
    const options = { title: 'Export diagnostics / 导出诊断',
      defaultPath: 'peer-agent-diagnostics.json', filters: [{ name: 'JSON', extensions: ['json'] }] };
    return parent ? dialog.showSaveDialog(parent, options) : dialog.showSaveDialog(options);
  } });
  const recoveryControl = createDesktopRecoveryController({ rootDir: runtimeRoot, host, hostLeases, holdsLease: ownsProject,
    readLeaseEpoch, supervisor, goalPlanStore, goalRunner, agentTurnExecutor, objectiveWatches, executionScheduler,
    changed: workspaceId => broadcast?.('project-agent:changed', { workspaceIds: [workspaceId] }) });
  const projectAgent = createProjectAgentApplicationService({
    validateDesignFeedback,
    validateInteractiveFeedback,
    resolveConversationId,
    inputDrafts,
    recoveryControl,
    accessAuthority,
    classicCoreBridge,
    diagnostics: diagnostics.execute,
    enabled: enabled,
    requestTakeover: workspaceId => {
      const result = hostLeases?.requestTakeover?.(workspaceId);
      if (!result) return { reason: 'invalid' };
      if (result.reason === 'free' && acquireLease?.(workspaceId)?.acquired !== true) return { reason: 'invalid' };
      void host.sync([workspaceId]).catch(() => {});
      return result;
    },
    directory,
    lifecycle,
    profileStore,
    inputQueue,
    sessions: supervisor,
    listModels,
    modelDirectory,
    readActivity: workspaceId => (
      classicCoreBridge?.isProjectBotHostActive?.()
        ? classicCoreBridge.readProjectBotActivity(workspaceId)
        : (host.runnerFor(workspaceId)?.activity() || null)
    ),
    readRecovery: workspaceId => (
      classicCoreBridge?.isProjectBotHostActive?.()
        ? classicCoreBridge.readProjectBotRecovery(workspaceId)
        : host.recovery.status(workspaceId)
    ),
    readPersistedObligationGrants: workspaceId => readPersistedObligationGrants({ rootDir: runtimeRoot, workspaceId }),
    obligationBinding: workspaceId => (
      classicCoreBridge?.isProjectBotHostActive?.()
        ? (classicCoreBridge.isProjectBotWorkspaceOnline(workspaceId) ? 'registered' : 'absent')
        : (workBudgetBinding(workspaceId) ? 'registered' : 'absent')
    ),
    openObligationRuntime: async workspaceId => {
      if (rustBotHostOwned()) {
        await classicCoreBridge.projectBotWake?.(workspaceId)?.catch?.(() => {});
        await classicCoreBridge.projectBotHostStatus?.({ workspaceId })?.catch?.(() => {});
        return;
      }
      const synced = await host?.sync?.([workspaceId]);
      const failed = synced?.outcomes?.find(row => row.workspaceId === workspaceId && row.ok === false);
      if (failed) {
        const status = host.recovery.status(workspaceId);
        throw Object.assign(new Error(failed.error || 'obligation_writer_unavailable'), { code: failed.error || 'obligation_writer_unavailable', legacy: status?.legacy || null });
      }
    },
    stopResponseTurn: ({ workspaceId, turnId }) => {
      if (!ownsProject(workspaceId)) return { ok: false, code: 'HOST_OFFLINE' };
      return host.runnerFor(workspaceId)?.stopResponse(turnId) || { ok: false, code: 'STALE_TURN' };
    },
    retryTurn: payload => retryProjectAgentTurn(payload, {
      holdsLease, resolveConversationId, conversationStore, projectFacts, host,
    }),
    approvals: approvalStore,
    readEvidenceBody,
    bindWorkspace: (sender) => workspace.addWorkspace(sender),
    defaultChromeEndpoint,
    chooseUploadFile: async sender => {
      const parent = sender && BrowserWindow.fromWebContents(sender);
      if (!parent || parent.isDestroyed()) return null;
      const { canceled, filePaths } = await dialog.showOpenDialog(parent, { properties: ['openFile'] });
      return canceled || filePaths.length !== 1 ? null : filePaths[0];
    },
    chooseFolder: async (sender, currentPath) => {
      const parent = sender ? BrowserWindow.fromWebContents(sender) : undefined;
      const defaultPath = currentPath && existsSync(currentPath)
        ? currentPath
        : (currentPath && existsSync(path.dirname(currentPath)) ? path.dirname(currentPath) : undefined);
      const options = {
        title: '选择绑定文件夹',
        properties: ['openDirectory'],
        ...(defaultPath ? { defaultPath } : {}),
      };
      const { canceled, filePaths } = await (parent
        ? dialog.showOpenDialog(parent, options)
        : dialog.showOpenDialog(options));
      return canceled ? null : (filePaths?.[0] ?? null);
    },
    relinkWorkspace: (workspaceId, nextPath) => registry.relinkWorkspace(workspaceId, nextPath),
    syncReboundWorkspace({ workspaceId, previousPath, path: nextPath, name }) {
      const norm = (value) => {
        if (typeof value !== 'string') return '';
        const trimmed = value.trim();
        return trimmed.length > 1 ? trimmed.replace(/[\\/]+$/, '') : trimmed;
      };
      const nextNorm = norm(nextPath);
      const prevNorm = norm(previousPath);
      if (!nextNorm) return;
      const settings = getSettings?.() || {};
      const workspaces = Array.isArray(settings.workspaces) ? [...settings.workspaces] : [];
      const existingIdx = workspaces.findIndex((item) => (
        item?.id === workspaceId || (prevNorm && norm(item?.path) === prevNorm)
      ));
      if (existingIdx >= 0) {
        const existing = workspaces[existingIdx];
        workspaces[existingIdx] = {
          ...existing,
          id: workspaceId,
          path: nextNorm,
          linkedFolders: Array.isArray(existing?.linkedFolders)
            ? existing.linkedFolders.filter((folder) => norm(folder?.path) !== nextNorm)
            : [],
        };
      } else if (!workspaces.some((item) => norm(item?.path) === nextNorm)) {
        workspaces.push({
          id: workspaceId,
          path: nextNorm,
          name: (typeof name === 'string' && name.trim()) ? name.trim() : path.basename(nextNorm),
          addedAt: new Date().toISOString(),
          linkedFolders: [],
        });
      }
      const activeChanged = Boolean(prevNorm) && norm(settings.activeWorkspace) === prevNorm;
      mergeSettings?.({
        workspaces,
        ...(activeChanged ? { activeWorkspace: nextNorm } : {}),
      });
      if (activeChanged) {
        workspace?.setActiveWorkspace?.(nextNorm);
      }
      broadcast?.('workspaces:changed', { workspacePath: nextNorm });
    },
    removeWorkspace: (folder) => workspace.removeWorkspace(folder),
    moveToTrash: (folder) => shell.trashItem(folder),
    rememberWorkspace({ workspaceId, path: folder, name }) {
      const settings = getSettings() || {};
      const workspaces = Array.isArray(settings.workspaces) ? [...settings.workspaces] : [];
      if (workspaces.some((item) => item?.path === folder || item?.id === workspaceId)) return;
      mergeSettings({
        workspaces: [...workspaces, {
          id: workspaceId,
          path: folder,
          name,
          addedAt: new Date().toISOString(),
          linkedFolders: [],
        }],
        activeWorkspace: folder,
      });
    },
    readManagedRoot: () => {
      const root = getSettings()?.projectAgent?.managedRoot;
      return typeof root === 'string' && root.trim() ? path.resolve(root.trim()) : null;
    },
    createManaged: (name) => createManagedFolder({
      name,
      managedRoot: getSettings()?.projectAgent?.managedRoot || null,
      registry,
    }),
    chooseAvatar: async (sender) => {
      const parent = sender ? BrowserWindow.fromWebContents(sender) : undefined;
      const { canceled, filePaths } = await dialog.showOpenDialog(parent, {
        title: '选择头像',
        properties: ['openFile'],
        filters: [{ name: '图片', extensions: ['png', 'jpg', 'jpeg', 'webp'] }],
      });
      return canceled ? null : (filePaths?.[0] ?? null);
    },
    wake: (workspaceId) => {
      if (rustBotHostOwned()) {
        void classicCoreBridge.projectBotWake?.(workspaceId)?.catch?.(() => {});
        return;
      }
      void host.sync([workspaceId]).catch(() => {});
    },
    agentOnline: (workspaceId) => (
      classicCoreBridge?.isProjectBotHostActive?.()
        ? classicCoreBridge.isProjectBotWorkspaceOnline(workspaceId)
        : (typeof holdsLease === 'function' && holdsLease(workspaceId) === true)
    ),
    readAgentStatus: (workspaceId) => (
      classicCoreBridge?.isProjectBotHostActive?.()
        ? classicCoreBridge.readProjectBotAgentStatus(workspaceId)
        : host.runnerFor(workspaceId)?.status()
    ),
    onViewing,
    broadcast,
    conversationStore,
    goalPlanStore,
    readSearchCorpus(catalog) {
      const bots = Array.isArray(catalog) ? catalog : (typeof directory.list === 'function' ? directory.list() : []);
      const messages = [];
      for (const bot of bots) {
        const workspaceId = bot.workspaceId;
        const conversationId = bot.profile?.agentConversationId;
        if (!conversationId) continue;
        let history = [];
        try {
          history = searchHistory(conversationId) || [];
        } catch {
          history = [];
        }
        for (const message of history) messages.push({ workspaceId, message });
      }
      const tasks = [];
      try {
        const plans = typeof goalPlanStore?.listPlans === 'function' ? goalPlanStore.listPlans() : [];
        for (const plan of Array.isArray(plans) ? plans : []) {
          const origin = plan?.delegationOrigin;
          const title = typeof plan?.title === 'string' ? plan.title.trim() : '';
          if (!origin?.workspaceId || !origin?.sessionId || !title) continue;
          tasks.push({
            workspaceId: origin.workspaceId,
            sessionId: origin.sessionId,
            title,
            updatedAt: typeof plan.updatedAt === 'string' ? plan.updatedAt : '',
          });
        }
      } catch {
        // 计划读失败时搜索仍返回机器人和消息。
      }
      return { bots, messages, tasks, memories: [] };
    },
    corpusStamp(catalog) {
      const parts = [];
      const sources = Array.isArray(catalog)
        ? catalog.map(item => ({ workspaceId: item.workspaceId, conversationId: item.profile?.agentConversationId }))
        : (typeof directory.workspaceIds === 'function' ? directory.workspaceIds() : [])
          .map(workspaceId => ({ workspaceId, conversationId: directory.conversationId(workspaceId) }));
      for (const { workspaceId, conversationId } of sources) {
        if (conversationId) parts.push(fileStamp(path.join(dataHome, 'conversations', `${conversationId}.jsonl`)));
        parts.push(fileStamp(path.join(dataHome, 'projects', workspaceId, 'profile.json')));
      }
      parts.push(fileStamp(path.join(dataHome, 'goal-plans', 'index.jsonl')));
      parts.push(fileStamp(path.join(dataHome, 'goal-plans', '.changes.jsonl')));
      return parts.join('|');
    },
  });
  const resolveBotWorkspaceRoot = workspaceId => {
    const workspace = registry.get(workspaceId);
    if (!workspace) return undefined;
    const profile = profileStore.read(workspace.workspaceId);
    return profile && profile.status !== 'archived' ? workspace.realPath : undefined;
  };
  const botGit = createBotGitService({
    dataHome,
    resolveWorkspaceRoot: resolveBotWorkspaceRoot,
    withUserDirectoryMutation: executionScheduler.withUserDirectoryMutation,
    scopeRevision: workspaceId => {
      const result = accessAuthority.read(workspaceId);
      const policy = result.ok ? result.policy : undefined;
      return policy ? `${policy.conversationId}:${policy.revision}:${policy.accessLevel}` : null;
    },
  });
  if (typeof onReady === 'function') {
    const readInteractiveResult = createInteractiveTextReader({ resultStore: interactive.resultStore, assertOwner: owner => {
      const profile = profileStore.read(owner.workspaceId);
      return profile?.status === 'active' && profile.agentConversationId === owner.conversationId;
    } });
    let needsYouRead = null;
    function listNeedsYouBots() {
      return needsYouRead ??= (async () => {
        if (classicCoreBridge?.isAvailable?.()) {
          const result = await classicCoreBridge.projectBotList({ needsYouOnly: true });
          if (!result?.ok || !Array.isArray(result.items)) throw new Error(result?.code || 'bot_attention_unavailable');
          return result.items;
        }
        return directory.listNeedsYou(ids => supervisor.listAttentionSessions(ids));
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
        return directory.readConversation(ws, opts);
      },
      listSessions: async (ws) => {
        if (classicCoreBridge?.isAvailable?.()) {
          const res = await classicCoreBridge.projectBotListSessions({ workspaceId: ws });
          if (res?.ok && Array.isArray(res.sessions)) return res.sessions;
        }
        return directory.listSessions(ws);
      },
      listApprovals: async (ws) => {
        if (classicCoreBridge?.isAvailable?.()) {
          const res = await classicCoreBridge.projectBotListApprovals({ workspaceId: ws });
          if (res?.ok && Array.isArray(res.approvals)) return res.approvals;
        }
        return directory.listApprovals(ws);
      },
    };
    const remoteInputQueue = {
      submitInput: async (input) => {
        if (classicCoreBridge?.isProjectBotHostActive?.()) {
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
        }
        return inputQueue.submitInput(input);
      },
    };
    onReady({
      projectAccess: {
        directory: classicCoreBridge ? remoteDirectory : directory,
        inputQueue: classicCoreBridge ? remoteInputQueue : inputQueue,
        readInteractiveResult,
        readAccessPolicy: projectAgent.readAccessPolicy,
        readEvidence: projectAgent.readEvidence,
        containsDocumentWorktree: botGit.containsDocumentWorktree,
        getSession: (sessionId) => supervisor.get({ sessionId, detail: 'report' }),
        ...(classicCoreBridge ? {
          getSessionAsync: async (sessionId) => {
            if (classicCoreBridge.isAvailable?.()) {
              const res = await classicCoreBridge.projectBotGetSession({ sessionId, detail: 'report' });
              if (res?.ok && res.session) return res.session;
              if (res?.code === 'NOT_FOUND') return null;
            }
            return supervisor.get({ sessionId, detail: 'report' });
          },
        } : {}),
        wake: (workspaceId) => {
          if (classicCoreBridge?.isProjectBotHostActive?.()) {
            void classicCoreBridge.projectBotWake(workspaceId).catch(() => {});
          } else {
            void host.sync([workspaceId]).catch(() => {});
          }
        },
      },
      listItems: () => directory.list(),
      listNeedsYouBots,
      listTrayBots: () => remoteDirectory.list(),
      readNeedsYouCount: async () => (await listNeedsYouBots()).reduce((count, bot) => count + (Number(bot.state?.needsYou) || 0), 0),
      submitInput: (input) => {
        try {
          const saved = inputQueue.submitInput(input);
          if (classicCoreBridge?.isProjectBotHostActive?.()) {
            void classicCoreBridge.projectBotSubmitInput({
              workspaceId: saved.workspaceId,
              inputId: saved.inputId,
              surface: saved.surface || 'desktop',
              text: saved.text || '',
              ...(saved.attachments?.length ? { attachments: saved.attachments } : {}),
              ...(saved.attachmentRefs?.length ? { attachmentRefs: saved.attachmentRefs } : {}),
            }).catch(() => {});
          } else {
            void host.sync([saved.workspaceId]).catch(() => {});
          }
          return saved;
        } catch (error) {
          return { ok: false, message: error instanceof Error ? error.message : String(error) };
        }
      },
      botName: (workspaceId) => {
        const profile = profileStore.read(workspaceId);
        return profile && profile.status !== 'archived' ? profile.displayName : '';
      },
      workspaceIdForConversation,
      host,
      supervisor,
      objectives,
      objectiveWatches,
      interactive,
      readInputDraft: projectAgent.readInputDraft,
      dispose: () => {
        for (const watcher of policyWatchers) watcher.close();
        uninstallInteractive();
        interactive.close();
        accessAuthority.close();
        projectAgent.dispose();
        uninstallYield?.();
        host.dispose();
        void objectiveWatches.dispose();
        uninstallDelegation();
        uninstallVerification();
        uninstallDelivery();
        uninstallProactivity();
        return flushObligationLog();
      },
    });
  }
  const memory = createProjectMemoryService({
    classicCoreBridge,
    onChanged: memoryChanged,
    showSaveDialog: async (options) => {
      if (!dialog || typeof dialog.showSaveDialog !== 'function') return { canceled: true };
      const parent = typeof BrowserWindow?.getFocusedWindow === 'function'
        ? BrowserWindow.getFocusedWindow() ?? undefined
        : undefined;
      return dialog.showSaveDialog(parent, options);
    },
  });
  return [
    ...createProjectAgentIpcRegistrations({ projectAgent,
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
