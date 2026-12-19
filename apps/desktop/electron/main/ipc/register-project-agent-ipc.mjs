import { preparePageCanvas } from '../page-canvas-host.mjs';

function assertFunction(value, label) {
  if (typeof value !== 'function') throw new TypeError(`${label} must be a function`);
  return value;
}

function owner(ownerName, register) {
  return Object.freeze({ owner: ownerName, register });
}

export function createProjectAgentIpcRegistrations({ projectAgent, readGitStatus, botGit } = {}) {
  const ports = {
    list: assertFunction(projectAgent?.list, 'projectAgent.list'),
    listAttention: assertFunction(projectAgent?.listAttention, 'projectAgent.listAttention'),
    get: assertFunction(projectAgent?.get, 'projectAgent.get'),
    readAccessPolicy: assertFunction(projectAgent?.readAccessPolicy, 'projectAgent.readAccessPolicy'),
    updateAccessPolicy: assertFunction(projectAgent?.updateAccessPolicy, 'projectAgent.updateAccessPolicy'),
    readAvatar: assertFunction(projectAgent?.readAvatar, 'projectAgent.readAvatar'),
    create: assertFunction(projectAgent?.create, 'projectAgent.create'),
    updateProfile: assertFunction(projectAgent?.updateProfile, 'projectAgent.updateProfile'),
    rebindFolder: assertFunction(projectAgent?.rebindFolder, 'projectAgent.rebindFolder'),
    deleteBot: assertFunction(projectAgent?.deleteBot, 'projectAgent.deleteBot'),
    actHandoffCard: assertFunction(projectAgent?.actHandoffCard, 'projectAgent.actHandoffCard'),
    submitInput: assertFunction(projectAgent?.submitInput, 'projectAgent.submitInput'),
    readInputDraft: assertFunction(projectAgent?.readInputDraft, 'projectAgent.readInputDraft'),
    writeInputDraft: assertFunction(projectAgent?.writeInputDraft, 'projectAgent.writeInputDraft'),
    matter: assertFunction(projectAgent?.matter, 'projectAgent.matter'),
    readProjectionV1: assertFunction(projectAgent?.readProjectionV1, 'projectAgent.readProjectionV1'),
    retryAttempt: assertFunction(projectAgent?.retryAttempt, 'projectAgent.retryAttempt'),
    reopenFinalization: assertFunction(projectAgent?.reopenFinalization, 'projectAgent.reopenFinalization'),
    answerDecisionGate: assertFunction(projectAgent?.answerDecisionGate, 'projectAgent.answerDecisionGate'),
    reconcileEffectUnknown: assertFunction(projectAgent?.reconcileEffectUnknown, 'projectAgent.reconcileEffectUnknown'),
    resolveLegacyDeepLink: assertFunction(projectAgent?.resolveLegacyDeepLink, 'projectAgent.resolveLegacyDeepLink'),
    readArchivedMatter: assertFunction(projectAgent?.readArchivedMatter, 'projectAgent.readArchivedMatter'),
    readConversation: assertFunction(projectAgent?.readConversation, 'projectAgent.readConversation'),
    readQuietItemDetail: assertFunction(projectAgent?.readQuietItemDetail, 'projectAgent.readQuietItemDetail'),
    readInputImage: assertFunction(projectAgent?.readInputImage, 'projectAgent.readInputImage'),
    stopResponse: assertFunction(projectAgent?.stopResponse, 'projectAgent.stopResponse'),
    readEvidence: assertFunction(projectAgent?.readEvidence, 'projectAgent.readEvidence'),
    listSessions: assertFunction(projectAgent?.listSessions, 'projectAgent.listSessions'),
    getSession: assertFunction(projectAgent?.getSession, 'projectAgent.getSession'),
    readCoordinationLog: assertFunction(projectAgent?.readCoordinationLog, 'projectAgent.readCoordinationLog'),
    submitCoordinationDecision: assertFunction(projectAgent?.submitCoordinationDecision, 'projectAgent.submitCoordinationDecision'),
    cancelSession: assertFunction(projectAgent?.cancelSession, 'projectAgent.cancelSession'),
    listObligationGrants: assertFunction(projectAgent?.listObligationGrants, 'projectAgent.listObligationGrants'),
    decideObligation: assertFunction(projectAgent?.decideObligation, 'projectAgent.decideObligation'),
    requestClaimClosure: assertFunction(projectAgent?.requestClaimClosure, 'projectAgent.requestClaimClosure'),
    readUnknownOutcomePolicy: assertFunction(projectAgent?.readUnknownOutcomePolicy, 'projectAgent.readUnknownOutcomePolicy'),
    setUnknownOutcomePolicy: assertFunction(projectAgent?.setUnknownOutcomePolicy, 'projectAgent.setUnknownOutcomePolicy'),
    resumeSession: assertFunction(projectAgent?.resumeSession, 'projectAgent.resumeSession'),
    verifySession: assertFunction(projectAgent?.verifySession, 'projectAgent.verifySession'),
    listApprovals: assertFunction(projectAgent?.listApprovals, 'projectAgent.listApprovals'),
    decideApproval: assertFunction(projectAgent?.decideApproval, 'projectAgent.decideApproval'),
    markRead: assertFunction(projectAgent?.markRead, 'projectAgent.markRead'),
    search: assertFunction(projectAgent?.search, 'projectAgent.search'),
    listHistory: assertFunction(projectAgent?.listHistory, 'projectAgent.listHistory'),
    continueHistory: assertFunction(projectAgent?.continueHistory, 'projectAgent.continueHistory'),
    startFamiliarize: assertFunction(projectAgent?.startFamiliarize, 'projectAgent.startFamiliarize'),
    confirmResult: assertFunction(projectAgent?.confirmResult, 'projectAgent.confirmResult'),
    acceptReadme: assertFunction(projectAgent?.acceptReadme, 'projectAgent.acceptReadme'),
    takeoverHost: assertFunction(projectAgent?.takeoverHost, 'projectAgent.takeoverHost'),
    controlRecovery: assertFunction(projectAgent?.controlRecovery, 'projectAgent.controlRecovery'),
    retry: assertFunction(projectAgent?.retry, 'projectAgent.retry'),
    diagnostics: assertFunction(projectAgent?.diagnostics, 'projectAgent.diagnostics'),
  };

  async function invalidateGitAfter(payload, operation) {
    const result = await operation;
    if (result?.ok || result?.archived) botGit?.invalidateWorkspace(payload?.workspaceId);
    return result;
  }

  return Object.freeze([
    owner('project-agent-ipc', (ipc) => {
      ipc.handle('project-agent:list-attention', (_event, payload) => ports.listAttention(payload));
      ipc.handle('project-agent:list', (_event, payload) => ports.list(payload));
      ipc.handle('project-agent:get', (_event, payload) => ports.get(payload));
      ipc.handle('project-agent:read-access-policy', (_event, payload) => ports.readAccessPolicy(payload));
      ipc.handle('project-agent:update-access-policy', (_event, payload) => invalidateGitAfter(payload, ports.updateAccessPolicy(payload)));
      ipc.handle('project-agent:read-avatar', (_event, payload) => ports.readAvatar(payload));
      if (typeof projectAgent.newConversation === 'function') {
        ipc.handle('project-agent:new-conversation', (_event, payload) => projectAgent.newConversation(payload));
        ipc.handle('project-agent:set-conversation-runtime', (_event, payload) => projectAgent.setConversationRuntime(payload));
        ipc.handle('project-agent:conversation-handoff-preview', (_event, payload) => projectAgent.conversationHandoffPreview(payload));
        ipc.handle('project-agent:conversation-handoff-commit', (_event, payload) => projectAgent.conversationHandoffCommit(payload));
      }
      if (typeof projectAgent.ensureGlobal === 'function') {
        ipc.handle('project-agent:ensure-global', () => projectAgent.ensureGlobal());
        ipc.handle('project-agent:global-preferences-get', () => projectAgent.globalPreferencesGet());
        ipc.handle('project-agent:global-preferences-update', (_event, payload) => projectAgent.globalPreferencesUpdate(payload));
      }
      if (typeof projectAgent.persistentWorkspaceRequest === 'function') {
        ipc.handle('project-agent:resolve-chrome-endpoint', (event, mode) => projectAgent.resolveChromeEndpoint(mode, event.sender));
        ipc.handle('project-agent:prepare-page-canvas', (event, payload) => preparePageCanvas(event, payload, request => projectAgent.persistentWorkspaceRequest(request)));
        ipc.handle('project-agent:persistent-workspace', (_event, payload) => projectAgent.persistentWorkspaceRequest(payload));
      }
      if (typeof projectAgent.botTeamsGet === 'function') {
        ipc.handle('project-agent:bot-teams-get', () => projectAgent.botTeamsGet());
        ipc.handle('project-agent:bot-teams-update', (_event, payload) => projectAgent.botTeamsUpdate(payload));
      }
      ipc.handle('project-agent:read-inline-canvas', (event, payload) => {
        if (event.senderFrame !== event.sender.mainFrame) return { ok: false, code: 'SCOPE_DENIED' };
        if (typeof payload?.workspaceId !== 'string' || !payload.workspaceId.trim() || typeof payload?.file !== 'string' || !payload.file.trim()) {
          return { ok: false, code: 'INVALID_INPUT' };
        }
        return typeof projectAgent?.readInlineCanvas === 'function'
          ? projectAgent.readInlineCanvas(payload)
          : { ok: false, code: 'RUNTIME_UNAVAILABLE' };
      });
      ipc.handle('project-agent:create', (event, payload) => ports.create(payload, event.sender));
      ipc.handle('project-agent:update-profile', (event, payload) => ports.updateProfile(payload, event.sender));
      ipc.handle('project-agent:rebind-folder', (event, payload) => invalidateGitAfter(payload, ports.rebindFolder(payload, event.sender)));
      ipc.handle('project-agent:delete', (_event, payload) => invalidateGitAfter(payload, ports.deleteBot(payload)));
      ipc.handle('project-agent:act-handoff-card', (_event, payload) => ports.actHandoffCard(payload));
      ipc.handle('project-agent:submit-input', (_event, payload) => ports.submitInput(payload));
      ipc.handle('project-agent:read-input-draft', (_event, payload) => ports.readInputDraft(payload));
      ipc.handle('project-agent:write-input-draft', (_event, payload) => ports.writeInputDraft(payload));
      ipc.handle('project-agent:matter', (_event, payload) => ports.matter(payload));
      ipc.handle('project-agent:read-projection-v1', (_event, payload) => ports.readProjectionV1(payload));
      ipc.handle('project-agent:retry-attempt', (_event, payload) => ports.retryAttempt(payload));
      ipc.handle('project-agent:reopen-finalization', (_event, payload) => ports.reopenFinalization(payload));
      ipc.handle('project-agent:answer-decision-gate', (_event, payload) => ports.answerDecisionGate(payload));
      ipc.handle('project-agent:reconcile-effect-unknown', (_event, payload) => ports.reconcileEffectUnknown(payload));
      ipc.handle('project-agent:resolve-legacy-deep-link', (_event, payload) => ports.resolveLegacyDeepLink(payload));
      ipc.handle('project-agent:read-archived-matter', (_event, payload) => ports.readArchivedMatter(payload));
      ipc.handle('project-agent:read-conversation', (_event, payload) => ports.readConversation(payload));
      ipc.handle('project-agent:read-quiet-item-detail', (_event, payload) => ports.readQuietItemDetail(payload));
      ipc.handle('project-agent:read-input-image', (_event, payload) => ports.readInputImage(payload));
      ipc.handle('project-agent:stop-response', (_event, payload) => ports.stopResponse(payload));
      ipc.handle('project-agent:read-evidence', (_event, payload) => ports.readEvidence(payload));
      if (readGitStatus) ipc.handle('project-agent:read-git-status', (_event, payload) => readGitStatus(payload));
      if (botGit) {
        ipc.handle('project-agent:git-overview', (_event, payload) => botGit.overview(payload));
        ipc.handle('project-agent:git-branches', (_event, payload) => botGit.branches(payload));
        ipc.handle('project-agent:git-switch-branch', (_event, payload) => botGit.switchBranch(payload));
        ipc.handle('project-agent:git-create-branch', (_event, payload) => botGit.createBranch(payload));
        ipc.handle('project-agent:git-set-default-base', (_event, payload) => botGit.setDefaultBase(payload));
      }
      ipc.handle('project-agent:list-sessions', (_event, payload) => ports.listSessions(payload));
      ipc.handle('project-agent:get-session', (_event, payload) => ports.getSession(payload));
      ipc.handle('project-agent:read-coordination-log', (_event, payload) => ports.readCoordinationLog(payload));
      ipc.handle('project-agent:submit-coordination-decision', (_event, payload) => ports.submitCoordinationDecision(payload));
      ipc.handle('project-agent:cancel-session', (_event, payload) => ports.cancelSession(payload));
      ipc.handle('project-agent:list-obligation-grants', (_event, payload) => ports.listObligationGrants(payload));
      ipc.handle('project-agent:decide-obligation', (_event, payload) => ports.decideObligation(payload));
      ipc.handle('project-agent:request-claim-closure', (_event, payload) => ports.requestClaimClosure(payload));
      ipc.handle('project-agent:read-unknown-outcome-policy', (_event, payload) => ports.readUnknownOutcomePolicy(payload));
      ipc.handle('project-agent:set-unknown-outcome-policy', (_event, payload) => ports.setUnknownOutcomePolicy(payload));
      ipc.handle('project-agent:resume-session', (_event, payload) => ports.resumeSession(payload));
      ipc.handle('project-agent:verify-session', (_event, payload) => ports.verifySession(payload));
      ipc.handle('project-agent:list-approvals', (_event, payload) => ports.listApprovals(payload));
      ipc.handle('project-agent:decide-approval', (event, payload) => ports.decideApproval(payload, event.sender));
      ipc.handle('project-agent:mark-read', (_event, payload) => ports.markRead(payload));
      ipc.handle('project-agent:search', (_event, payload) => ports.search(payload));
      ipc.handle('project-agent:list-history', (_event, payload) => ports.listHistory(payload));
      ipc.handle('project-agent:continue-history', (_event, payload) => ports.continueHistory(payload));
      ipc.handle('project-agent:start-familiarize', (_event, payload) => ports.startFamiliarize(payload));
      ipc.handle('project-agent:confirm-result', (_event, payload) => ports.confirmResult(payload));
      ipc.handle('project-agent:accept-readme', (_event, payload) => ports.acceptReadme(payload));
      ipc.handle('project-agent:retry', (_event, payload) => ports.retry(payload));
      ipc.handle('project-agent:takeover-host', (_event, payload) => ports.takeoverHost(payload));
      ipc.handle('project-agent:recovery', (_event, payload) => ports.controlRecovery(payload));
      ipc.handle('project-agent:diagnostics', (event, payload) => ports.diagnostics(payload, event.sender));
    }),
  ]);
}
