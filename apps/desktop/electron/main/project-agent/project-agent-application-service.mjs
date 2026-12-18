import { validProjectionRequest, projectionError } from './projection-rpc.mjs';
import { globalConciergeSteps, globalCreationCards } from './global-concierge-presentation.mjs';
import { createHash } from 'node:crypto';
import { existsSync, statSync } from 'node:fs';
import { encodeResourceFeedbackTransport, projectBotRecoveryStatus, restoreResourceFeedbackTransport } from '@peer-agent/protocol';
import { parseCoordinationDecision, parseCoordinationLogQuery } from './coordination-requests.mjs';
import { evidenceRefAllowed, presentEvidence } from './evidence-presenter.mjs';

function isExistingDirectory(candidate) {
  try {
    return Boolean(candidate) && statSync(candidate).isDirectory();
  } catch {
    return false;
  }
}

function disabled() {
  return { ok: false, code: 'PROJECT_AGENT_DISABLED' };
}

function unavailable(code = 'RUNTIME_UNAVAILABLE') {
  return { ok: false, code };
}

function defaultSchedule(fn, ms) {
  const timer = setTimeout(fn, ms);
  timer.unref?.();
  return timer;
}

/**
 * Project Bot desktop application service (ADR 133 & ADR 165 Wave 2B: Rust Peer Core authoritative).
 * All business state, execution, drafts, attachments, inline canvas, model views, attention expiry,
 * access policy, approvals, obligations, history and search route 100% through `classicCoreBridge`.
 * Electron retains only OS dialogs, Wave-3 interactive evidence projection, and batched notifications.
 */
export function createProjectAgentApplicationService({
  validateDesignFeedback,
  validateInteractiveFeedback,
  resolveConversationId,
  getBotProfile = null,
  enabled = () => false,
  bindWorkspace = null,
  chooseFolder = null,
  chooseUploadFile = null,
  defaultChromeEndpoint = null,
  syncReboundWorkspace = null,
  rememberWorkspace = null,
  readManagedRoot = () => null,
  moveToTrash = null,
  removeWorkspace = null,
  chooseAvatar = null,
  onViewing = null,
  onAccessPolicyUpdated = null,
  broadcast = () => {},
  schedule = defaultSchedule,
  debounceMs = 100,
  readAgentStatus = () => undefined,
  readEvidenceBody = null,
  readActivity = () => null,
  readRecovery = () => null,
  diagnostics = null,
  classicCoreBridge = null,
} = {}) {
  const retrying = new Map();
  const pendingChanged = new Set();
  const pendingConversation = new Set();
  let changedTimer = null;
  let conversationTimer = null;

  function flush(bucket, timerSlot, channel) {
    const workspaceIds = [...bucket];
    bucket.clear();
    if (timerSlot === 'changed') changedTimer = null;
    else conversationTimer = null;
    if (workspaceIds.length > 0) broadcast(channel, { workspaceIds });
  }

  function queueChanged(workspaceId) {
    if (!workspaceId) return;
    pendingChanged.add(workspaceId);
    if (!changedTimer) changedTimer = schedule(() => flush(pendingChanged, 'changed', 'project-agent:changed'), debounceMs);
  }

  function queueConversation(workspaceId) {
    if (!workspaceId) return;
    pendingConversation.add(workspaceId);
    if (!conversationTimer) {
      conversationTimer = schedule(() => flush(pendingConversation, 'conversation', 'project-agent:conversation'), debounceMs);
    }
  }

  function open() {
    return enabled() === true;
  }

  function coreAvailable() {
    return classicCoreBridge?.isAvailable?.() === true;
  }

  function rustBotHostActive() {
    return classicCoreBridge?.isProjectBotHostActive?.() === true;
  }

  function withAgentStatus(item) {
    if (!item) return item;
    const status = readAgentStatus(item.workspaceId);
    if (!['idle', 'thinking', 'waiting_provider', 'error'].includes(status)) return item;
    return { ...item, state: { ...item.state, agentStatus: status } };
  }

  function decorateBotDetail(result) {
    if (!result?.ok || !result.item) return result;
    const pathExists = typeof result.pathExists === 'boolean'
      ? result.pathExists
      : isExistingDirectory(typeof result.path === 'string' ? result.path : '');
    return {
      ...result,
      pathExists,
      item: withAgentStatus(result.item),
    };
  }

  function list(payload = {}) {
    const block = classicCoreBridge?.getStartupBlock?.();
    if (block) return block;
    if (!open()) return disabled();
    if (!coreAvailable()) return unavailable();
    const hasQuery = typeof payload?.query === 'string' && payload.query.trim().length > 0;
    const needsYouOnly = payload?.needsYouOnly === true;
    return classicCoreBridge.projectBotList({
      ...(hasQuery ? { query: payload.query } : {}),
      ...(needsYouOnly ? { needsYouOnly: true } : {}),
    }).then((res) => {
      if (!res?.ok) return res;
      const items = Array.isArray(res.items) ? res.items : [];
      return { ok: true, items: items.map(withAgentStatus) };
    }, projectionError);
  }

  function listAttention(payload = {}) {
    if (!open()) return disabled();
    if (!coreAvailable()) return unavailable();
    return classicCoreBridge
      .projectBotListAttention(payload?.workspaceId !== undefined ? { workspaceId: payload.workspaceId } : {})
      .then((res) => {
        if (!res?.ok) return res;
        return { ok: true, items: Array.isArray(res.items) ? res.items : [] };
      });
  }

  function get(payload = {}) {
    const block = classicCoreBridge?.getStartupBlock?.();
    if (block) return block;
    if (!open()) return disabled();
    if (!coreAvailable()) return unavailable();
    return classicCoreBridge.projectBotGet({ workspaceId: payload?.workspaceId }).then(decorateBotDetail, projectionError);
  }

  function readAccessPolicy(payload = {}) {
    if (!payload || typeof payload !== 'object' || Array.isArray(payload)
      || Object.keys(payload).some(key => !['workspaceId', 'conversationId'].includes(key))
      || Boolean(payload.workspaceId) === Boolean(payload.conversationId)) {
      return { ok: false, code: 'INVALID_INPUT' };
    }
    if (payload.conversationId && typeof payload.conversationId !== 'string') {
      return { ok: false, code: 'INVALID_INPUT' };
    }
    if (!coreAvailable()) return { ok: false, code: 'POLICY_UNAVAILABLE' };
    return classicCoreBridge.projectAccessRead(payload);
  }

  async function updateAccessPolicy(payload = {}) {
    if (!open()) return disabled();
    if (!coreAvailable()) return { ok: false, code: 'POLICY_UNAVAILABLE' };
    const result = await classicCoreBridge.projectAccessUpdate(payload);
    if (result?.ok && result.policy?.workspaceId) {
      onAccessPolicyUpdated?.(result.policy);
      queueChanged(result.policy.workspaceId);
    }
    return result;
  }

  function readAvatar(payload = {}) {
    if (!open()) return disabled();
    if (!coreAvailable()) return unavailable();
    return classicCoreBridge.projectProfileReadAvatar({ workspaceId: payload.workspaceId });
  }

  function readInlineCanvas(payload = {}) {
    if (!open()) return disabled();
    if (!coreAvailable()) return unavailable();
    return classicCoreBridge.projectInlineCanvasRead(payload ?? {});
  }

  async function create(payload = {}, sender = null) {
    if (!open()) return disabled();
    if (!rustBotHostActive()) return unavailable('peer_core_not_ready');
    if (payload?.kind === 'bind') {
      if (typeof bindWorkspace !== 'function') return { ok: false, code: 'BIND_UNAVAILABLE' };
      const bound = await bindWorkspace(sender);
      if (!bound?.id) return { ok: false, code: 'CANCELLED' };
      const created = await classicCoreBridge.projectBotCreate({
        workspaceId: bound.id,
        workspacePath: bound.path,
        ...(bound.name ? { name: bound.name } : {}),
        managed: false,
        startFamiliarize: true,
      });
      if (!created?.ok) return created;
      queueChanged(created.workspaceId || bound.id);
      return {
        ok: true,
        workspaceId: created.workspaceId || bound.id,
        profile: created.profile,
        familiarize: created.familiarize ?? null,
      };
    }
    if (payload?.kind === 'managed') {
      const res = await classicCoreBridge.projectBotCreate({
        kind: 'managed',
        name: payload.name,
        managedRoot: readManagedRoot(),
        startFamiliarize: true,
      });
      if (!res?.ok) return res;
      rememberWorkspace?.({ workspaceId: res.workspaceId, path: res.path, name: res.profile?.displayName });
      queueChanged(res.workspaceId);
      return res;
    }
    return { ok: false, code: 'INVALID_INPUT' };
  }

  async function updateProfile(payload = {}, sender = null) {
    if (!open()) return disabled();
    if (!coreAvailable()) return unavailable('peer_core_not_ready');
    const workspaceId = payload?.workspaceId;
    let avatarSourcePath;
    if (payload.chooseAvatar === true) {
      if (typeof chooseAvatar !== 'function') return { ok: false, code: 'AVATAR_UNAVAILABLE' };
      const sourcePath = await chooseAvatar(sender);
      if (!sourcePath) return { ok: false, code: 'CANCELLED' };
      avatarSourcePath = sourcePath;
    }
    const result = await classicCoreBridge.projectProfileUpdate({
      workspaceId,
      ...(typeof payload.displayName === 'string' ? { displayName: payload.displayName } : {}),
      ...(payload.regenerateAvatar === true ? { regenerateAvatar: true } : {}),
      ...(payload.avatarColor !== undefined ? { avatarColor: payload.avatarColor } : {}),
      ...(payload.avatarParts !== undefined ? { avatarParts: payload.avatarParts } : {}),
      ...(typeof payload.proactivity === 'string' ? { proactivity: payload.proactivity } : {}),
      ...(typeof payload.communicationStyle === 'string' ? { communicationStyle: payload.communicationStyle } : {}),
      ...(avatarSourcePath ? { avatarSourcePath } : {}),
      ...(payload.runtimeBinding !== undefined ? { runtimeBinding: payload.runtimeBinding } : {}),
      ...(payload.autoHandoffOnPolicyAccept !== undefined ? { autoHandoffOnPolicyAccept: payload.autoHandoffOnPolicyAccept } : {}),
      ...(payload.planApproval !== undefined ? { planApproval: payload.planApproval } : {}),
      ...(payload.acceptancePolicy !== undefined ? { acceptancePolicy: payload.acceptancePolicy } : {}),
      ...(payload.modelPolicy !== undefined ? { modelPolicy: payload.modelPolicy } : {}),
      ...(payload.capabilityPolicy !== undefined ? { capabilityPolicy: payload.capabilityPolicy } : {}),
    });
    if (result?.ok) queueChanged(workspaceId);
    return result;
  }

  async function rebindFolder(payload = {}, sender = null) {
    if (!open()) return disabled();
    if (!coreAvailable()) return unavailable();
    const workspaceId = typeof payload?.workspaceId === 'string' ? payload.workspaceId.trim() : '';
    if (!workspaceId) return { ok: false, code: 'INVALID_WORKSPACE' };
    if (getBotProfile?.(workspaceId)?.kind === 'global') {
      return { ok: false, code: 'BUILTIN_GLOBAL_BOT_PROTECTED' };
    }
    let targetPath = typeof payload?.workspacePath === 'string' ? payload.workspacePath.trim() : '';
    if (!targetPath) {
      if (typeof chooseFolder !== 'function') return { ok: false, code: 'FOLDER_PICKER_UNAVAILABLE' };
      let currentPath = '';
      try {
        const got = await classicCoreBridge.projectBotGet({ workspaceId });
        if (got?.ok && got.item?.profile?.kind === 'global') {
          return { ok: false, code: 'BUILTIN_GLOBAL_BOT_PROTECTED' };
        }
        if (typeof got?.path === 'string') currentPath = got.path;
      } catch {
        // Ignore lookup error and still open the folder picker.
      }
      const picked = await chooseFolder(sender, currentPath);
      if (!picked) return { ok: false, code: 'CANCELLED' };
      targetPath = picked;
    }
    const result = await classicCoreBridge.projectBotRebindFolder({ workspaceId, workspacePath: targetPath });
    if (result?.ok) {
      syncReboundWorkspace?.({
        workspaceId,
        previousPath: result.previousPath,
        path: result.path,
        name: result.profile?.displayName,
      });
      queueChanged(workspaceId);
    }
    return result;
  }

  async function deleteBot(payload = {}) {
    if (!open()) return disabled();
    if (!rustBotHostActive()) return unavailable('peer_core_not_ready');
    const prep = await classicCoreBridge.projectBotDelete({
      workspaceId: payload.workspaceId,
      phase: 'prepare',
      confirmManaged: payload.confirmManaged === true,
    });
    if (!prep?.ok || prep.reused === true) {
      if (prep?.ok || prep?.archived) queueChanged(payload.workspaceId);
      return prep;
    }
    const folder = prep.path || prep.profile?.deletionCleanup?.folder || '';
    const trashPending = prep.profile?.deletionCleanup?.trashPending === true;
    const removePending = prep.profile?.deletionCleanup?.removePending === true;
    let fallbackCode = trashPending ? 'TRASH_FAILED' : 'REMOVE_FAILED';
    try {
      if (trashPending) {
        if (!folder) throw Object.assign(new Error('folder missing'), { code: 'NOT_FOUND' });
        if (typeof moveToTrash !== 'function') throw Object.assign(new Error('trash unavailable'), { code: 'TRASH_UNAVAILABLE' });
        if (existsSync(folder)) {
          const tr = await moveToTrash(folder);
          if (tr?.ok === false) throw Object.assign(new Error(tr.message || 'trash failed'), { code: tr.code || 'TRASH_FAILED' });
        }
      }
      fallbackCode = 'REMOVE_FAILED';
      if (removePending && folder && typeof removeWorkspace === 'function') {
        const rm = await removeWorkspace(folder);
        if (rm?.ok === false) throw Object.assign(new Error(rm.message || 'remove failed'), { code: rm.code || 'REMOVE_FAILED' });
      }
      const finalized = await classicCoreBridge.projectBotDelete({
        workspaceId: payload.workspaceId,
        phase: 'finalize',
        folderRemoved: true,
      });
      if (finalized?.ok || finalized?.archived) queueChanged(payload.workspaceId);
      return finalized;
    } catch (error) {
      const cleanupError = typeof error?.code === 'string' && error.code ? error.code : fallbackCode;
      const failed = await classicCoreBridge.projectBotDelete({
        workspaceId: payload.workspaceId,
        phase: 'finalize',
        folderRemoved: false,
        cleanupError,
      });
      queueChanged(payload.workspaceId);
      return { ...failed, ...(error?.message ? { message: error.message } : {}) };
    }
  }

  function draftRequest(payload, operation) {
    if (!open()) return disabled();
    if (!coreAvailable()) return unavailable();
    if (!['desktop', 'quick_chat', 'tui'].includes(payload?.surface)) return { ok: false, code: 'NOT_FOUND' };
    return operation === 'read'
      ? classicCoreBridge.projectBotReadInputDraft(payload)
      : classicCoreBridge.projectBotWriteInputDraft(payload);
  }

  function matter(payload) {
    if (!open()) return disabled();
    if (!coreAvailable()) return { ok: false, code: 'MATTER_UNAVAILABLE' };
    return classicCoreBridge.projectMatter(payload);
  }

  async function actHandoffCard(payload) {
    if (!open() || !rustBotHostActive()) {
      return { ok: false, handled: false, status: 'rejected', reason: 'peer_core_not_ready' };
    }
    return classicCoreBridge.projectBotActHandoffCard(payload);
  }

  async function submitInput(payload = {}) {
    if (!open()) return disabled();
    if (!rustBotHostActive()) return { ok: false, code: 'peer_core_not_ready' };
    const override = payload.runtimeOverride === undefined ? {} : { runtimeOverride: payload.runtimeOverride };
    try {
      if (Array.isArray(payload.resourceFeedback) && payload.resourceFeedback.some(row => row?.selection?.kind === 'design')) {
        if (payload.matterId !== undefined || payload.resourceFeedback.length > 8
          || Buffer.byteLength(JSON.stringify(payload.resourceFeedback)) > 8192) {
          return { ok: false, code: 'RESOURCE_FEEDBACK_SOURCE_CHANGED' };
        }
        for (const row of payload.resourceFeedback) {
          if (row?.selection?.kind !== 'design' || !await validateDesignFeedback?.(row, payload.workspaceId)) {
            return { ok: false, code: 'RESOURCE_FEEDBACK_SOURCE_CHANGED' };
          }
        }
      }
      const answerTo = typeof payload.answerTo === 'string' ? payload.answerTo.trim() : '';
      const taskRefs = Array.isArray(payload.taskRefs)
        ? [...new Set(payload.taskRefs.map(item => (typeof item === 'string' ? item : item?.sessionId || '').trim()).filter(Boolean))].slice(0, 16)
        : [];
      if (payload.matterId !== undefined && (typeof payload.matterId !== 'string' || !payload.matterId.trim())) {
        return { ok: false, code: 'INVALID_INPUT' };
      }
      const rpcSurface = payload.surface || 'desktop';
      let rpcAttachments = Array.isArray(payload.attachments) ? [...payload.attachments] : undefined;
      const feedback = restoreResourceFeedbackTransport(payload.resourceFeedback, payload.attachments);
      let conversationId = payload.conversationId;
      if (feedback.length) {
        conversationId ??= resolveConversationId?.(payload.workspaceId);
        if (!conversationId || payload.matterId !== undefined || feedback.some(row =>
          row.recipient.workspaceId !== payload.workspaceId || row.recipient.conversationId !== conversationId)) {
          return { ok: false, code: 'RESOURCE_FEEDBACK_RECIPIENT_CHANGED' };
        }
        if (feedback.some(row => row.resource.kind === 'interactive'
          && validateInteractiveFeedback?.(row, payload.workspaceId) !== true)) {
          return { ok: false, code: 'INTERACTIVE_FEEDBACK_UNAVAILABLE' };
        }
        const transport = encodeResourceFeedbackTransport(feedback, payload.attachments);
        const added = (transport.attachments ?? []).slice(payload.attachments?.length ?? 0);
        if (transport.resourceFeedback) {
          const text = JSON.stringify(transport.resourceFeedback);
          added.push({
            id: `feedback-${createHash('sha256').update(text).digest('hex')}`,
            kind: 'text',
            name: 'Resource feedback.json',
            mimeType: 'application/json',
            size: Buffer.byteLength(text),
            sourceKind: 'user_upload',
            text,
          });
        }
        rpcAttachments = [...(rpcAttachments ?? []), ...added];
      }
      return await classicCoreBridge.projectBotSubmitInput({
        ...override,
        workspaceId: payload.workspaceId,
        ...(payload.inputId ? { inputId: payload.inputId } : {}),
        ...(payload.matterId === undefined ? {} : { matterId: payload.matterId }),
        ...(conversationId === undefined ? {} : { conversationId }),
        surface: rpcSurface,
        text: payload.text,
        ...(payload.anchorRefs ? { anchorRefs: payload.anchorRefs } : {}),
        ...(payload.quoteRefs ? { quoteRefs: payload.quoteRefs } : {}),
        ...(taskRefs.length ? { taskRefs } : {}),
        ...(payload.attachmentRefs ? { attachmentRefs: payload.attachmentRefs } : {}),
        ...(rpcAttachments ? { attachments: rpcAttachments } : {}),
        ...(answerTo ? { answerTo } : {}),
      });
    } catch (error) {
      const rawCode = typeof error?.code === 'string' ? error.code : '';
      const controlled = rawCode === 'runtime_attachment_unsupported'
        ? 'RUNTIME_ATTACHMENT_UNSUPPORTED'
        : (
          [
            'EMPTY_INPUT',
            'INPUT_TOO_LARGE',
            'INVALID_INPUT_ID',
            'INVALID_INPUT',
            'INPUT_THREAD_CONFLICT',
            'input_runtime_conflict',
            'runtime_scope_mismatch',
            'RUNTIME_BINDING_REJECTED',
            'RUNTIME_ADMISSION_BLOCKED',
            'invalid_runtime_binding',
            'INPUT_RUNTIME_UNAVAILABLE',
            'INPUT_QUEUE_UNAVAILABLE',
            'INPUT_SUBMISSION_FAILED',
            'QUESTION_CLOSED',
            'NOT_FOUND',
            'WORKSPACE_NOT_FOUND',
            'ATTACHMENT_LIMIT',
            'ATTACHMENT_TOO_LARGE',
            'PATH_DENIED',
            'INVALID_ATTACHMENT',
            'RUNTIME_ATTACHMENT_UNSUPPORTED',
            'INVALID_RESOURCE_FEEDBACK',
            'INTERACTIVE_FEEDBACK_UNAVAILABLE',
            'DAEMON_NOT_EXECUTION_HOST',
            'peer_core_not_ready',
          ].includes(rawCode)
          || rawCode.startsWith('CONVERSATION_')
          || rawCode.startsWith('HANDOFF_')
          || rawCode.startsWith('RESOURCE_FEEDBACK_')
          || rawCode.startsWith('MATTER_')
          || rawCode.startsWith('BROWSER_')
        ) ? rawCode : 'INPUT_SUBMISSION_FAILED';
      return {
        ok: false,
        code: controlled,
        message: error?.message || 'input submission failed',
      };
    }
  }

  function readInputImage(payload) {
    if (!open()) return disabled();
    if (!coreAvailable()) return { ok: false, code: 'NOT_FOUND' };
    const { workspaceId, blobDigest, mimeType } = payload ?? {};
    if (typeof workspaceId !== 'string' || !/^[A-Za-z0-9][A-Za-z0-9_.:-]{0,127}$/.test(workspaceId)) {
      return { ok: false, code: 'NOT_FOUND' };
    }
    return classicCoreBridge.projectBotReadInputImage({ workspaceId, blobDigest, mimeType });
  }

  function readQuietItemDetail(payload = {}) {
    if (!open()) return disabled();
    if (!coreAvailable()) return unavailable();
    return classicCoreBridge.projectBotReadQuietItemDetail(payload);
  }

  async function projection(method, port, payload) {
    const block = classicCoreBridge?.getStartupBlock?.();
    if (block) return block;
    if (!open()) return disabled();
    if (!validProjectionRequest(method, payload)) return { ok: false, code: 'INVALID_INPUT' };
    if (!coreAvailable()) return { ok: false, code: 'UNAVAILABLE' };
    try {
      return await classicCoreBridge[port](payload);
    } catch (error) {
      return projectionError(error);
    }
  }

  function readConversation(payload = {}) {
    if (!open()) return disabled();
    if (!coreAvailable()) return unavailable();
    if (payload.matterId !== undefined) {
      if (typeof payload.matterId !== 'string' || !payload.matterId.trim()) return { ok: false, code: 'INVALID_INPUT' };
      return Promise.resolve(classicCoreBridge.projectBotReadConversation(payload)).then(page => {
        if (!page?.ok) return page;
        try {
          const targetConversationId = payload.matterId;
          const activity = page.activity !== undefined ? page.activity : readActivity(payload.workspaceId);
          return { ...page, activity: targetConversationId && activity?.conversationId === targetConversationId ? activity : null };
        } catch {
          return { ...page, activity: null };
        }
      });
    }
    return classicCoreBridge.projectBotReadConversation(payload).then(page => {
      const recoveryAttention = classicCoreBridge.needsProjectBotRecoveryAttention?.(payload.workspaceId) === true;
      const conciergeSteps = page.ok && payload.processFor && getBotProfile?.(payload.workspaceId)?.kind === 'global'
        ? globalConciergeSteps(page.messages, payload.processFor) : undefined;
      page = { ...page, recoveryAttention, ...(conciergeSteps ? { conciergeSteps } : {}) };
      if (Array.isArray(page.messages)) {
        page.messages = page.messages.map(message => {
          if (!Array.isArray(message?.attachments)) return message;
          let changed = false;
          const attachments = message.attachments.map(item => {
            if (item?.kind !== 'image' || typeof item.blobDigest !== 'string' || !/^[a-f0-9]{64}$/.test(item.blobDigest)
              || (item.dataUrl === undefined && item.filePath === undefined)) return item;
            const { dataUrl: _body, filePath: _path, ...reference } = item;
            changed = true;
            return reference;
          });
          return changed ? { ...message, attachments } : message;
        });
      }
      const status = readRecovery(payload.workspaceId);
      const recovery = status?.status === 'failed' ? projectBotRecoveryStatus(status.error, status.phase)
        : !page?.ok && page?.code?.startsWith('coordination_') ? projectBotRecoveryStatus(page.code) : null;
      if (!page?.ok) return { ...page, recovery };
      try {
        const targetConversationId = payload.matterId ?? page.logicalConversationId ?? page.threadRuntime?.conversationId ?? page.conversationId ?? payload.conversationId ?? resolveConversationId?.(payload.workspaceId);
        const activity = page.activity !== undefined ? page.activity : readActivity(payload.workspaceId);
        return { ...page, recovery, activity: targetConversationId && activity?.conversationId === targetConversationId ? activity : null };
      } catch {
        return { ...page, recovery, activity: null };
      }
    });
  }

  function stopResponse(payload = {}) {
    if (!open()) return disabled();
    if (typeof payload.workspaceId !== 'string' || typeof payload.turnId !== 'string' || !payload.turnId || payload.turnId.length > 200) {
      return { ok: false, code: 'INVALID_INPUT' };
    }
    if (!rustBotHostActive()) return { ok: false, code: 'HOST_OFFLINE' };
    return classicCoreBridge.projectBotStopResponse(payload);
  }

  function listSessions(payload = {}) {
    if (!open()) return disabled();
    if (!coreAvailable()) return unavailable();
    return classicCoreBridge.projectBotListSessions(payload);
  }

  async function getSession(payload = {}) {
    if (!open()) return disabled();
    if (!coreAvailable()) return unavailable();
    return classicCoreBridge.projectBotGetSession(payload);
  }

  async function readCoordinationLog(payload) {
    if (!open()) return disabled();
    const query = parseCoordinationLogQuery(payload);
    if (!query) return { ok: false, code: 'coordination_query_invalid' };
    return coreAvailable()
      ? classicCoreBridge.projectSessionCoordinationLog(query)
      : { ok: false, code: 'coordination_unavailable' };
  }

  async function submitCoordinationDecision(payload) {
    if (!open()) return disabled();
    const input = parseCoordinationDecision(payload);
    if (!input) return { ok: false, code: 'coordination_decision_invalid' };
    if (!coreAvailable()) return { ok: false, code: 'coordination_unavailable' };
    const result = await classicCoreBridge.projectSessionSubmitCoordinationDecision(input);
    if (result?.ok === true) queueChanged(input.workspaceId);
    return result;
  }

  async function listObligationGrants(payload = {}) {
    if (!open()) return disabled();
    if (!coreAvailable()) return { ok: false, code: 'obligation_store_unreadable' };
    const workspaceId = typeof payload.workspaceId === 'string' ? payload.workspaceId : null;
    const parentConversationId = typeof payload.parentConversationId === 'string' ? payload.parentConversationId : undefined;
    const res = await classicCoreBridge.projectBotListObligationGrants({
      ...(workspaceId !== null ? { workspaceId } : {}),
      ...(parentConversationId !== undefined ? { parentConversationId } : {}),
    });
    if (!res || res.ok === false) {
      return { ok: false, code: res?.code || 'obligation_store_unreadable' };
    }
    return {
      ok: true,
      grants: Array.isArray(res.grants) ? res.grants : [],
      writer: res.writer && typeof res.writer === 'object' ? res.writer : { ok: true },
    };
  }

  function readUnknownOutcomePolicy(payload = {}) {
    if (!open()) return disabled();
    const workspaceId = typeof payload.workspaceId === 'string' ? payload.workspaceId : null;
    if (!workspaceId) return { ok: false, code: 'invalid_input' };
    if (!coreAvailable()) return unavailable();
    return classicCoreBridge.projectProfileReadUnknownOutcomePolicy({ workspaceId });
  }

  function setUnknownOutcomePolicy(payload = {}) {
    if (!open()) return disabled();
    const workspaceId = typeof payload.workspaceId === 'string' ? payload.workspaceId : null;
    if (!workspaceId || !['ask', 'bot_verified'].includes(payload.tier)) return { ok: false, code: 'invalid_input' };
    if (!coreAvailable()) return unavailable();
    return classicCoreBridge
      .projectProfileSetUnknownOutcomePolicy({ workspaceId, tier: payload.tier })
      .then((result) => (
        result?.ok === true
          ? { ok: true, policy: result.policy }
          : { ok: false, code: result?.code || 'failed' }
      ));
  }

  async function requestClaimClosure(payload = {}) {
    if (!open()) return disabled();
    const workspaceId = typeof payload.workspaceId === 'string' ? payload.workspaceId : null;
    const sessionId = typeof payload.sessionId === 'string' ? payload.sessionId : null;
    const claimId = typeof payload.claimId === 'string' ? payload.claimId : null;
    if (!workspaceId || Boolean(sessionId) === Boolean(claimId)) return { ok: false, code: 'invalid_input' };
    if (!rustBotHostActive()) return { ok: false, code: 'obligation_unavailable' };
    try {
      return await classicCoreBridge.projectBotRequestClaimClosure({
        workspaceId, ...(claimId ? { claimId } : { sessionId }),
      });
    } catch {
      return { ok: false, code: 'request_failed' };
    }
  }

  async function decideObligation(payload = {}) {
    if (!open()) return disabled();
    if (!rustBotHostActive()) return { ok: false, code: 'UNAVAILABLE' };
    return classicCoreBridge.projectBotDecideObligation(payload);
  }

  async function cancelSession(payload = {}) {
    if (!open()) return disabled();
    if (!rustBotHostActive()) return { ok: false, code: 'HOST_OFFLINE' };
    return classicCoreBridge.projectBotCancelSession(payload);
  }

  async function resumeSession(payload = {}) {
    if (!open()) return disabled();
    if (!rustBotHostActive()) return { ok: false, code: 'HOST_OFFLINE' };
    return classicCoreBridge.projectBotResumeSession(payload);
  }

  async function verifySession(payload = {}) {
    if (!open()) return disabled();
    if (!rustBotHostActive()) return { ok: false, code: 'HOST_OFFLINE' };
    return classicCoreBridge.projectBotVerifySession(payload);
  }

  function listApprovals(payload = {}) {
    if (!open()) return disabled();
    if (!coreAvailable()) return { ok: false, code: 'HOST_OFFLINE' };
    const read = classicCoreBridge.projectBotListApprovals(payload);
    if (payload.directTurn !== true) return read;
    const profile = getBotProfile?.(payload.workspaceId);
    if (profile?.kind !== 'global' || profile.agentConversationId !== payload.conversationId) return read;
    return read.then(result => result?.ok
      ? { ...result, directCards: globalCreationCards(result.directCards, [], payload.workspaceId, payload.conversationId) }
      : result);
  }

  async function decideApproval(payload = {}, sender) {
    if (!open()) return disabled();
    if (Object.hasOwn(payload, 'selectedUploadPath')) return { ok: false, code: 'INVALID_INPUT' };
    if (!rustBotHostActive()) return { ok: false, code: 'HOST_OFFLINE' };
    const result = await classicCoreBridge.projectBotDecideApproval(payload);
    if (result?.code !== 'BROWSER_UPLOAD_SELECTION_REQUIRED' || payload.decision !== 'allow_once' || !chooseUploadFile) {
      return result;
    }
    const selectedUploadPath = await chooseUploadFile(sender);
    if (!selectedUploadPath) return { ok: false, code: 'FILE_SELECTION_CANCELLED' };
    return classicCoreBridge.projectBotDecideApproval({ ...payload, selectedUploadPath });
  }

  function markRead(payload = {}) {
    if (!open()) return disabled();
    if (payload?.viewing === false) {
      if (typeof onViewing === 'function') onViewing(null);
      return { ok: true, viewing: false };
    }
    if (!coreAvailable()) return unavailable();
    return classicCoreBridge.projectBotMarkRead({ workspaceId: payload.workspaceId }).then(marked => {
      if (marked?.ok) {
        if (marked.changed !== false) queueChanged(payload.workspaceId);
        if (typeof onViewing === 'function') onViewing(payload.workspaceId);
        const { changed, ...result } = marked;
        return result;
      }
      return marked;
    });
  }

  function search(payload = {}) {
    if (!open()) return disabled();
    if (!coreAvailable()) return { ok: false, code: 'SEARCH_UNAVAILABLE' };
    const query = typeof payload?.query === 'string' ? payload.query : '';
    return classicCoreBridge.projectBotSearch({ query }).then(
      res => ({ ok: true, items: Array.isArray(res?.items) ? res.items : [], hits: Array.isArray(res?.hits) ? res.hits : [] }),
      () => ({ ok: false, code: 'SEARCH_UNAVAILABLE' }),
    );
  }

  function listHistory(payload = {}) {
    if (!open()) return disabled();
    if (!coreAvailable()) return unavailable();
    return classicCoreBridge.projectBotListHistory(payload || {});
  }

  function continueHistory(payload = {}) {
    if (!open()) return disabled();
    const conversationId = typeof payload?.conversationId === 'string' ? payload.conversationId.trim() : '';
    const workspaceId = typeof payload?.workspaceId === 'string' ? payload.workspaceId.trim() : '';
    if (!conversationId || !workspaceId) return { ok: false, code: 'INVALID_INPUT' };
    if (!coreAvailable()) return unavailable();
    return classicCoreBridge.projectBotContinueHistory(payload).then(res => {
      if (res?.ok) {
        queueConversation(workspaceId);
        queueChanged(workspaceId);
      }
      return res;
    });
  }

  async function startFamiliarize(payload = {}) {
    if (!open()) return disabled();
    if (!rustBotHostActive()) return { ok: false, code: 'FAMILIARIZE_UNAVAILABLE' };
    return classicCoreBridge.projectBotStartFamiliarize({ workspaceId: payload.workspaceId });
  }

  async function confirmResult(payload = {}) {
    if (!open()) return disabled();
    if (!rustBotHostActive()) return { ok: false, code: 'HOST_OFFLINE' };
    return classicCoreBridge.projectBotConfirmResult(payload);
  }

  async function acceptReadme(payload = {}) {
    if (!open()) return disabled();
    if (!rustBotHostActive()) return { ok: false, code: 'HOST_OFFLINE' };
    return classicCoreBridge.projectBotAcceptReadme({ workspaceId: payload.workspaceId });
  }

  async function retry(payload = {}) {
    if (!open()) return disabled();
    if (!rustBotHostActive()) return { ok: false, code: 'RETRY_UNAVAILABLE' };
    if (typeof payload.workspaceId !== 'string' || !payload.workspaceId || (!payload.turnId && payload.delivery !== true)) {
      return { ok: false, code: 'NOT_FOUND' };
    }
    const key = payload.delivery === true
      ? JSON.stringify([payload.workspaceId, 'delivery', payload.matterId])
      : JSON.stringify([payload.workspaceId, 'turn', payload.turnId]);
    if (retrying.has(key)) return retrying.get(key);
    const promise = Promise.resolve().then(() => classicCoreBridge.projectBotRetry(payload)).finally(() => retrying.delete(key));
    retrying.set(key, promise);
    return promise;
  }

  function readEvidenceLocal(payload = {}) {
    if (Array.isArray(payload.evidenceRefs)) {
      if (payload.evidenceRef !== undefined || payload.evidenceRefs.length > 100
        || !payload.evidenceRefs.every(evidenceRefAllowed)) return { ok: false, code: 'INVALID_REF' };
      const refs = [...new Set(payload.evidenceRefs.map(ref => ref.trim()))];
      try {
        return {
          ok: true,
          items: refs.map(evidenceRef => readEvidenceBody?.(evidenceRef, {
            metadataOnly: true,
            ...(payload.context !== undefined ? { context: payload.context } : {}),
          })?.source ?? { evidenceRef }),
        };
      } catch {
        return { ok: false, code: 'READ_FAILED' };
      }
    }
    const evidenceRef = typeof payload?.evidenceRef === 'string' ? payload.evidenceRef.trim() : '';
    if (!evidenceRefAllowed(evidenceRef)) return { ok: false, code: 'INVALID_REF' };
    if (typeof readEvidenceBody !== 'function') return { ok: false, evidenceRef, availability: 'unavailable', code: 'READ_FAILED' };
    try {
      const body = readEvidenceBody(evidenceRef, payload.context !== undefined ? { context: payload.context } : undefined);
      if (!body) return { ok: false, evidenceRef, availability: 'not_found', code: 'NOT_FOUND' };
      return {
        ...presentEvidence({ ...body, evidenceRef }),
        ...(payload.context !== undefined ? {
          deliveryStatus: body.deliveryStatus ?? 'unavailable',
          ...(body.deliveries ? { deliveries: body.deliveries } : {}),
          ...(body.code ? { code: body.code } : {}),
        } : {}),
      };
    } catch {
      return { ok: false, evidenceRef, availability: 'unavailable', code: 'READ_FAILED' };
    }
  }

  function readEvidence(payload = {}) {
    if (!open()) return disabled();
    if (!coreAvailable()) return readEvidenceLocal(payload);
    return classicCoreBridge
      .projectBotReadEvidence(payload)
      .then(res => (res?.code === 'INTERACTIVE_EVIDENCE_HOST_REQUIRED' ? readEvidenceLocal(payload) : res));
  }

  async function takeoverHost(payload = {}) {
    if (!open()) return disabled();
    if (typeof payload.workspaceId !== 'string' || !payload.workspaceId.trim()) return { ok: false, code: 'INVALID_INPUT' };
    if (!rustBotHostActive()) return { ok: false, code: 'HOST_UNAVAILABLE' };
    return classicCoreBridge.projectBotTakeoverHost({ workspaceId: payload.workspaceId });
  }

  async function controlRecovery(payload = {}) {
    if (!open()) return disabled();
    if (typeof payload?.workspaceId !== 'string' || !payload.workspaceId.trim()) return { ok: false, code: 'NOT_FOUND' };
    if (!rustBotHostActive()) return { ok: false, code: 'RECOVERY_UNAVAILABLE' };
    return classicCoreBridge.projectBotRecovery(payload);
  }

  function globalBotRpc(method, payload) {
    if (!coreAvailable()) return unavailable();
    return classicCoreBridge[method](payload);
  }

  return {
    newConversation: payload => {
      if (!open()) return disabled();
      if (!rustBotHostActive()) return unavailable();
      return globalBotRpc('projectBotNewConversation', payload);
    },
    setConversationRuntime: payload => open() ? globalBotRpc('projectConversationSetRuntime', payload) : disabled(),
    conversationHandoffPreview: payload => open() ? globalBotRpc('projectConversationHandoffPreview', payload) : disabled(),
    conversationHandoffCommit: payload => open() ? globalBotRpc('projectConversationHandoffCommit', payload) : disabled(),
    ensureGlobal: () => globalBotRpc('projectBotEnsureGlobal'),
    globalPreferencesGet: () => globalBotRpc('projectBotGlobalPreferencesGet'),
    globalPreferencesUpdate: payload => globalBotRpc('projectBotGlobalPreferencesUpdate', payload),
    resolveChromeEndpoint: async (mode, sender) => {
      if (mode === 'auto') return await defaultChromeEndpoint?.() ?? null;
      if (mode === 'pick') return await chooseUploadFile?.(sender) ?? null;
      return null;
    },
    persistentWorkspaceRequest: ({ method, params } = {}) => coreAvailable()
      ? classicCoreBridge.persistentWorkspaceRequest(method, params) : unavailable(),
    botTeamsGet: () => globalBotRpc('botTeamsGet'),
    botTeamsUpdate: payload => globalBotRpc('botTeamsUpdate', payload),
    diagnostics: (...args) => typeof diagnostics === 'function' ? diagnostics(...args) : { ok: false, code: 'DIAGNOSTICS_UNAVAILABLE' },
    takeoverHost,
    controlRecovery,
    dispose: () => {
      if (changedTimer) clearTimeout(changedTimer);
      if (conversationTimer) clearTimeout(conversationTimer);
      changedTimer = null;
      conversationTimer = null;
      pendingChanged.clear();
      pendingConversation.clear();
    },
    list,
    listAttention,
    get,
    readAccessPolicy,
    updateAccessPolicy,
    readAvatar,
    readInlineCanvas,
    create,
    updateProfile,
    rebindFolder,
    deleteBot,
    actHandoffCard,
    submitInput,
    readInputDraft: payload => draftRequest(payload, 'read'),
    writeInputDraft: payload => draftRequest(payload, 'write'),
    readProjectionV1: payload => projection('readProjectionV1', 'projectBotReadProjectionV1', payload),
    retryAttempt: payload => projection('retryAttempt', 'projectBotRetryAttempt', payload),
    reopenFinalization: payload => projection('reopenFinalization', 'projectBotReopenFinalization', payload),
    answerDecisionGate: payload => projection('answerDecisionGate', 'projectBotAnswerDecisionGate', payload),
    reconcileEffectUnknown: payload => projection('reconcileEffectUnknown', 'projectBotReconcileEffectUnknown', payload),
    resolveLegacyDeepLink: payload => projection('resolveLegacyDeepLink', 'projectBotResolveLegacyDeepLink', payload),
    readArchivedMatter: payload => projection('readArchivedMatter', 'projectBotReadArchivedMatter', payload),
    readConversation,
    readQuietItemDetail,
    matter,
    readInputImage,
    stopResponse,
    listSessions,
    getSession,
    readCoordinationLog,
    submitCoordinationDecision,
    cancelSession,
    listObligationGrants,
    decideObligation,
    requestClaimClosure,
    readUnknownOutcomePolicy,
    setUnknownOutcomePolicy,
    resumeSession,
    verifySession,
    listApprovals,
    decideApproval,
    markRead,
    search,
    readEvidence,
    listHistory,
    continueHistory,
    startFamiliarize,
    confirmResult,
    acceptReadme,
    retry,
  };
}
