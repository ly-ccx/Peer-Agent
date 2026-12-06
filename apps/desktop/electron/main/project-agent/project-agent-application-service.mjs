import { globalConciergeSteps, globalCreationCards } from './global-concierge-presentation.mjs';
import { createAttentionExpiry } from './attention-expiry.mjs';
import { createBotAccessPolicyService } from './bot-access-policy-service.mjs';
/**
 * 项目代理应用服务。渲染层的数据和动作都从这里过。
 * 开关关闭时直接拒绝，不调用会写盘的依赖。
 * 变化事件按 100ms 合并，带上这段时间里变化的 workspaceId。
 * 历史对话是旧会话的只读投影。继续时只给新任务拍继承背景，不改旧会话文件。
 */
import { createHash, randomUUID } from 'node:crypto';
import { existsSync, readFileSync, statSync } from 'node:fs';
import path from 'node:path';

function isExistingDirectory(candidate) {
  try {
    return Boolean(candidate) && statSync(candidate).isDirectory();
  } catch {
    return false;
  }
}
import {
  BOT_LEVELS,
  cleanDisplayName,
  collectConversationSearchDocuments,
  createConversationSearchIndex,
  createImageReadAuthority,
  isDirectTurnApproval,
  workerApprovalAllows,
  workerApprovalNeedsReview,
  createProjectInputDraftStore,
  resolvePermissionPrincipal,
  projectClassicGoals,
  projectHistory,
} from '@peer-agent/runtime-node';
import { projectBotRecoveryStatus } from '@peer-agent/protocol';
import { pathOf } from '@peer-agent/runtime-node/storage';
import { appendObligationLog } from '@peer-agent/runtime-node/obligation-log';
import { obligationDisplayTitle, selectPendingGrants } from '@peer-agent/runtime-node/execution-obligation';
import { settleActivePermissionRequest, sharedOneTimeApprovals } from '../runtime-gateway/local-permission-gate.mjs';
import { createBotModelDirectory } from './model-controls.mjs';
import { profilePolicyPatch } from './profile-policy.mjs';
import { parseCoordinationDecision, parseCoordinationLogQuery } from './coordination-requests.mjs';
import { evidenceRefAllowed, presentEvidence } from './evidence-presenter.mjs';

function defaultRememberGrant(input) {
  return sharedOneTimeApprovals.remember(input);
}

function defaultSettleLive(approval, grant) {
  const granted = grant?.decision === 'approved';
  return settleActivePermissionRequest(approval?.approvalId, {
    grantId: `card-${approval?.approvalId || 'approval'}`,
    toolCallId: approval?.approvalId,
    granted,
    duration: granted ? (grant.duration === 'task' ? 'task' : 'once') : 'denied',
    scope: approval?.capabilityId || null,
    decidedAt: new Date().toISOString(),
  }, { remember: grant?.remember === true, decidedBy: grant?.decision === 'expired' ? 'policy' : 'local_ui',
    ...(grant?.reason ? { reason: grant.reason } : grant?.decision === 'cancelled' ? { reason: 'permission_cancelled' } : {}) });
}

function sessionIdFromAnswer(answerTo) {
  const matched = /^card:question:([^:]+):/.exec(answerTo);
  if (!matched || matched[1] === 'reply') return '';
  return matched[1];
}

function isPlanApproval(record) {
  return record?.capabilityId === 'goal.plan'
    || (typeof record?.approvalId === 'string' && record.approvalId.startsWith('plan:'));
}

function disabled() {
  return { ok: false, code: 'PROJECT_AGENT_DISABLED' };
}

function defaultSchedule(fn, ms) {
  const timer = setTimeout(fn, ms);
  timer.unref?.();
  return timer;
}

export function createProjectAgentApplicationService({
  validateDesignFeedback,
  enabled = () => false,
  directory = null,
  lifecycle = null,
  profileStore = null,
  inputQueue = null,
  inputDrafts = createProjectInputDraftStore(),
  sessions = null,
  approvals = null,
  bindWorkspace = null,
  chooseFolder = null,
  chooseUploadFile = null,
  defaultChromeEndpoint = null,
  relinkWorkspace = null,
  syncReboundWorkspace = null,
  rememberWorkspace = null,
  createManaged = null,
  readManagedRoot = () => null,
  moveToTrash = null,
  removeWorkspace = null,
  chooseAvatar = null,
  wake = null,
  onViewing = null,
  broadcast = () => {},
  schedule = defaultSchedule,
  now = () => new Date().toISOString(),
  debounceMs = 100,
  rememberGrant = defaultRememberGrant,
  settleLive = defaultSettleLive,
  agentOnline = () => true,
  readAgentStatus = () => undefined,
  readEvidenceBody = null,
  conversationStore = null,
  goalPlanStore = null,
  readSearchCorpus = null,
  corpusStamp = null,
  searchIndex = createConversationSearchIndex(),
  listModels = () => [],
  readModelRouting = () => undefined,
  modelDirectory = createBotModelDirectory({ listModels, readRouting: readModelRouting }),
  retryTurn = null,
  readActivity = () => null,
  readRecovery = () => null,
  readPersistedObligationGrants = null,
  obligationBinding = () => 'unknown',
  openObligationRuntime = null,
  recoveryControl = null,
  stopResponseTurn = null,
  requestTakeover = null,
  diagnostics = null,
  accessAuthority = null,
  classicCoreBridge = null,
  draftRootDir = null,
} = {}) {
  const imageAuthority = createImageReadAuthority({ approvalStore: approvals });
  let corpusToken = null;
  const retrying = new Map();
  const expiry = createAttentionExpiry({ now, schedule, onExpired: workspaceId => {
    queueChanged(workspaceId); queueConversation(workspaceId);
  } });
  const pendingChanged = new Set();
  const pendingConversation = new Set();
  const accessPolicy = createBotAccessPolicyService({
    authority: accessAuthority,
    enabled,
    changed: queueChanged,
    approvals,
    classicCoreBridge,
  });
  let changedTimer = null;
  let conversationTimer = null;

  function flush(bucket, timerSlot, channel) {
    const workspaceIds = [...bucket];
    bucket.clear();
    if (timerSlot === 'changed') changedTimer = null;
    else conversationTimer = null;
    if (workspaceIds.length === 0) return;
    broadcast(channel, { workspaceIds });
  }

  function queueChanged(workspaceId) {
    if (typeof workspaceId === 'string' && workspaceId) pendingChanged.add(workspaceId);
    if (changedTimer) return;
    changedTimer = schedule(() => flush(pendingChanged, 'changed', 'project-agent:changed'), debounceMs);
  }

  function queueConversation(workspaceId) {
    if (typeof workspaceId === 'string' && workspaceId) pendingConversation.add(workspaceId);
    if (conversationTimer) return;
    conversationTimer = schedule(
      () => flush(pendingConversation, 'conversation', 'project-agent:conversation-changed'),
      debounceMs,
    );
  }

  function open() {
    return enabled() === true;
  }

  function rustBotHostActive() {
    return classicCoreBridge?.isProjectBotHostActive?.() === true;
  }

  function withAgentStatus(item) {
    if (!item) return item;
    expiry.observe(item.workspaceId, item.state?.attentionExpiresAt);
    const status = readAgentStatus(item.workspaceId);
    if (!['idle', 'thinking', 'waiting_provider', 'error'].includes(status)) return item;
    return { ...item, state: { ...item.state, agentStatus: status } };
  }

  function observeAttentionItems(items) {
    const byWorkspace = new Map();
    for (const item of items) if (item.expiresAt && (!byWorkspace.has(item.workspaceId) || Date.parse(item.expiresAt) < Date.parse(byWorkspace.get(item.workspaceId)))) byWorkspace.set(item.workspaceId, item.expiresAt);
    for (const [id, at] of byWorkspace) expiry.observe(id, at);
  }

  function decorateBotDetail(result) {
    if (!result?.ok || !result.item) return result;
    const pathExists = typeof result.pathExists === 'boolean'
      ? result.pathExists
      : isExistingDirectory(typeof result.path === 'string' ? result.path : '');
    return { ...result, pathExists, item: withAgentStatus(result.item),
      ...modelDirectory.project(result.item.profile?.modelPolicy) };
  }

  function list(payload = {}) {
    if (!open()) return disabled();
    const hasQuery = typeof payload?.query === 'string' && payload.query.trim().length > 0;
    const needsYouOnly = payload?.needsYouOnly === true;
    if (classicCoreBridge?.isAvailable?.()) {
      return classicCoreBridge.projectBotList({
        ...(hasQuery ? { query: payload.query } : {}),
        ...(needsYouOnly ? { needsYouOnly: true } : {}),
      }).then((res) => {
        if (!res?.ok) return res;
        const items = Array.isArray(res.items) ? res.items : [];
        if (!hasQuery && !needsYouOnly) expiry.retain(items.map(item => item.workspaceId));
        return { ok: true, items: items.map(withAgentStatus) };
      });
    }
    const items = hasQuery
      ? directory.search(payload.query)
      : directory.list();
    if (!hasQuery) expiry.retain(items.map(item => item.workspaceId));
    const filtered = needsYouOnly
      ? items.filter((item) => item.state.needsYou > 0)
      : items;
    return { ok: true, items: filtered.map(withAgentStatus) };
  }

  function listAttention(payload = {}) {
    if (!open()) return disabled();
    if (classicCoreBridge?.isAvailable?.()) {
      return classicCoreBridge
        .projectBotListAttention(payload?.workspaceId !== undefined ? { workspaceId: payload.workspaceId } : {})
        .then((res) => {
          if (!res?.ok) return res;
          const items = Array.isArray(res.items) ? res.items : [];
          observeAttentionItems(items);
          return { ok: true, items };
        });
    }
    if (payload.workspaceId !== undefined && (typeof payload.workspaceId !== 'string' || !directory.get(payload.workspaceId)?.ok)) return { ok: false, code: 'NOT_FOUND' };
    const items = directory.attention(payload.workspaceId);
    // Opening details can be the first read of a newly delivered decision.
    observeAttentionItems(items);
    return { ok: true, items };
  }

  function get(payload = {}) {
    if (!open()) return disabled();
    if (classicCoreBridge?.isAvailable?.()) {
      return classicCoreBridge
        .projectBotGet({ workspaceId: payload?.workspaceId })
        .then(decorateBotDetail);
    }
    return decorateBotDetail(directory.get(payload.workspaceId));
  }

  function readAvatar(payload = {}) {
    if (!open()) return disabled();
    if (classicCoreBridge?.isAvailable?.()) {
      return classicCoreBridge.projectProfileReadAvatar({ workspaceId: payload.workspaceId });
    }
    const result = profileStore?.readAvatar?.(payload.workspaceId);
    if (!result?.ok) return { ok: false, code: result?.code || 'INVALID_IMAGE' };
    return { ok: true, dataUrl: `data:${result.mime};base64,${result.bytes.toString('base64')}` };
  }

  async function create(payload = {}, sender = null) {
    if (!open()) return disabled();
    if (payload?.kind === 'bind') {
      if (typeof bindWorkspace !== 'function') return { ok: false, code: 'BIND_UNAVAILABLE' };
      const bound = await bindWorkspace(sender);
      if (!bound?.id) return { ok: false, code: 'CANCELLED' };
      if (rustBotHostActive()) {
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
      const bot = lifecycle.ensureBot(bound.id, { managed: false });
      if (!bot?.ok) return bot;
      const familiarize = await lifecycle.startFamiliarize?.(bound.id) ?? null;
      queueChanged(bound.id);
      return { ok: true, workspaceId: bound.id, profile: bot.profile, familiarize };
    }
    if (payload?.kind === 'managed') {
      if (rustBotHostActive()) {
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
      if (typeof createManaged !== 'function') return { ok: false, code: 'MANAGED_UNAVAILABLE' };
      const created = createManaged(payload.name);
      if (!created?.ok) return created;
      const workspaceId = created.workspace?.workspaceId;
      rememberWorkspace?.({ workspaceId, path: created.path, name: created.name });
      const bot = lifecycle.ensureBot(workspaceId, { managed: true });
      if (!bot?.ok) return bot;
      const familiarize = await lifecycle.startFamiliarize?.(workspaceId) ?? null;
      queueChanged(workspaceId);
      return { ok: true, workspaceId, path: created.path, profile: bot.profile, familiarize };
    }
    return { ok: false, code: 'INVALID_INPUT' };
  }

  async function updateProfile(payload = {}, sender = null) {
    if (!open()) return disabled();
    const workspaceId = payload?.workspaceId;
    if (classicCoreBridge?.isAvailable?.()) {
      let currentModelPolicy = null;
      if (profileStore) {
        const current = profileStore.read?.(workspaceId);
        if (!current || current.status === 'archived') return { ok: false, code: 'NOT_FOUND' };
        currentModelPolicy = current.modelPolicy ?? null;
      } else if (payload?.modelPolicy && typeof payload.modelPolicy === 'object') {
        try {
          const got = await classicCoreBridge.projectBotGet({ workspaceId });
          if (got?.ok && got.item?.profile) currentModelPolicy = got.item.profile.modelPolicy ?? null;
        } catch {
          // Proceed with strict validation when current policy cannot be pre-read.
        }
      }
      const policy = profilePolicyPatch(payload, listModels(), currentModelPolicy);
      if (!policy.ok) return policy;
      let avatarSourcePath;
      if (payload.chooseAvatar === true) {
        if (typeof chooseAvatar !== 'function') return { ok: false, code: 'AVATAR_UNAVAILABLE' };
        const sourcePath = await chooseAvatar(sender);
        if (!sourcePath) return { ok: false, code: 'CANCELLED' };
        avatarSourcePath = sourcePath;
      }
      const rpcParams = {
        workspaceId,
        ...(typeof payload.displayName === 'string' ? { displayName: payload.displayName } : {}),
        ...(payload.regenerateAvatar === true ? { regenerateAvatar: true } : {}),
        ...(payload.avatarColor !== undefined ? { avatarColor: payload.avatarColor } : {}),
        ...(payload.avatarParts !== undefined ? { avatarParts: payload.avatarParts } : {}),
        ...(typeof payload.proactivity === 'string' ? { proactivity: payload.proactivity } : {}),
        ...(typeof payload.communicationStyle === 'string' ? { communicationStyle: payload.communicationStyle } : {}),
        ...(avatarSourcePath ? { avatarSourcePath } : {}),
        ...(payload.runtimeBinding !== undefined ? { runtimeBinding: payload.runtimeBinding } : {}),
        ...policy.patch,
      };
      const result = await classicCoreBridge.projectProfileUpdate(rpcParams);
      if (result?.ok) queueChanged(workspaceId);
      return result;
    }
    if (payload.runtimeBinding !== undefined) return { ok: false, code: 'peer_core_not_ready' };
    const current = profileStore?.read?.(workspaceId);
    if (!current || current.status === 'archived') return { ok: false, code: 'NOT_FOUND' };
    const policy = profilePolicyPatch(payload, listModels(), current.modelPolicy ?? null);
    if (!policy.ok) return policy;
    if (typeof payload.displayName === 'string') {
      const displayName = cleanDisplayName(payload.displayName);
      if (!displayName) return { ok: false, code: 'INVALID_NAME' };
      const saved = profileStore.save({ ...current, displayName });
      if (!saved?.ok) return saved;
    }
    if (payload.regenerateAvatar === true) {
      const rotated = lifecycle.regenerateAvatar(workspaceId);
      if (!rotated?.ok) return rotated;
    }
    if (payload.avatarColor !== undefined) {
      const recolored = lifecycle.setAvatarColor(workspaceId, payload.avatarColor);
      if (!recolored?.ok) return recolored;
    }
    if (payload.avatarParts !== undefined) {
      const customized = lifecycle.setAvatarParts(workspaceId, payload.avatarParts);
      if (!customized?.ok) return customized;
    }
    if (typeof payload.proactivity === 'string') {
      if (!BOT_LEVELS.includes(payload.proactivity)) return { ok: false, code: 'INVALID_PROACTIVITY' };
      const latest = profileStore.read(workspaceId) || current;
      const saved = profileStore.save({ ...latest, proactivity: payload.proactivity });
      if (!saved?.ok) return saved;
    }
    if (typeof payload.communicationStyle === 'string') {
      if (!['inherit', 'natural', 'concise', 'detailed', 'technical'].includes(payload.communicationStyle)) {
        return { ok: false, code: 'INVALID_COMMUNICATION_STYLE' };
      }
      const latest = profileStore.read(workspaceId) || current;
      const saved = profileStore.save({ ...latest, communicationStyle: payload.communicationStyle });
      if (!saved?.ok) return saved;
    }
    if (payload.chooseAvatar === true) {
      if (typeof chooseAvatar !== 'function') return { ok: false, code: 'AVATAR_UNAVAILABLE' };
      const sourcePath = await chooseAvatar(sender);
      if (!sourcePath) return { ok: false, code: 'CANCELLED' };
      const installed = lifecycle.uploadAvatar(workspaceId, sourcePath);
      if (!installed?.ok) return installed;
    }
    if (Object.keys(policy.patch).length) {
      const saved = profileStore.save({ ...profileStore.read(workspaceId), ...policy.patch });
      if (!saved?.ok) return saved;
    }
    queueChanged(workspaceId);
    return { ok: true, profile: profileStore.read(workspaceId) };
  }

  async function rebindFolder(payload = {}, sender = null) {
    if (!open()) return disabled();
    const workspaceId = typeof payload?.workspaceId === 'string' ? payload.workspaceId.trim() : '';
    if (!workspaceId) return { ok: false, code: 'INVALID_WORKSPACE' };
    if (profileStore?.read?.(workspaceId)?.kind === 'global') {
      return { ok: false, code: 'BUILTIN_GLOBAL_BOT_PROTECTED' };
    }
    let targetPath = typeof payload?.workspacePath === 'string' ? payload.workspacePath.trim() : '';
    if (!targetPath) {
      if (typeof chooseFolder !== 'function') return { ok: false, code: 'FOLDER_PICKER_UNAVAILABLE' };
      let currentPath = '';
      try {
        if (classicCoreBridge?.isAvailable?.()) {
          const got = await classicCoreBridge.projectBotGet({ workspaceId });
          if (typeof got?.path === 'string') currentPath = got.path;
        } else {
          const got = directory?.get?.(workspaceId);
          if (typeof got?.path === 'string') currentPath = got.path;
        }
      } catch {
        // Ignore lookup error and still open the folder picker.
      }
      const picked = await chooseFolder(sender, currentPath);
      if (!picked) return { ok: false, code: 'CANCELLED' };
      targetPath = picked;
    }
    if (classicCoreBridge?.isAvailable?.()) {
      const result = await classicCoreBridge.projectBotRebindFolder({
        workspaceId,
        workspacePath: targetPath,
      });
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
    const current = profileStore?.read?.(workspaceId);
    if (!current) return { ok: false, code: 'NOT_FOUND' };
    if (current.status === 'archived') return { ok: false, code: 'ARCHIVED' };
    if (!isExistingDirectory(targetPath)) return { ok: false, code: 'FOLDER_NOT_FOUND' };
    if (typeof relinkWorkspace !== 'function') return { ok: false, code: 'RELINK_UNAVAILABLE' };
    const previousPath = directory?.get?.(workspaceId)?.path || '';
    const moved = relinkWorkspace(workspaceId, targetPath);
    if (!moved?.ok || !moved.entry?.path) {
      const reason = moved?.reason;
      if (reason === 'protected-path') return { ok: false, code: 'PROTECTED_PATH' };
      if (reason === 'global-bot-protected') return { ok: false, code: 'BUILTIN_GLOBAL_BOT_PROTECTED' };
      const code = reason === 'taken'
        ? 'PATH_TAKEN'
        : reason === 'not-found'
          ? 'NOT_FOUND'
          : reason === 'missing-path'
            ? 'INVALID_PATH'
            : 'RELINK_FAILED';
      return { ok: false, code };
    }
    const nextPath = moved.entry.path;
    const unchanged = previousPath === nextPath;
    let nextProfile = current;
    if (current.managed === true && !unchanged) {
      const saved = profileStore.save({ ...current, managed: false });
      if (!saved?.ok) return saved;
      nextProfile = saved.profile || profileStore.read(workspaceId) || { ...current, managed: false };
    }
    syncReboundWorkspace?.({
      workspaceId,
      previousPath,
      path: nextPath,
      name: nextProfile?.displayName,
    });
    queueChanged(workspaceId);
    return {
      ok: true,
      workspaceId,
      path: nextPath,
      previousPath,
      pathExists: true,
      unchanged,
      profile: nextProfile,
    };
  }

  async function deleteBot(payload = {}) {
    if (!open()) return disabled();
    if (rustBotHostActive()) {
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
          if (typeof moveToTrash !== 'function') {
            throw Object.assign(new Error('trash unavailable'), { code: 'TRASH_UNAVAILABLE' });
          }
          if (existsSync(folder)) {
            const tr = await moveToTrash(folder);
            if (tr?.ok === false) {
              throw Object.assign(new Error(tr.message || 'trash failed'), { code: tr.code || 'TRASH_FAILED' });
            }
          }
        }
        fallbackCode = 'REMOVE_FAILED';
        if (removePending && folder && typeof removeWorkspace === 'function') {
          const rm = await removeWorkspace(folder);
          if (rm?.ok === false) {
            throw Object.assign(new Error(rm.message || 'remove failed'), { code: rm.code || 'REMOVE_FAILED' });
          }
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
    const result = await lifecycle.deleteBot(payload.workspaceId, {
      confirmManaged: payload.confirmManaged === true,
    });
    if (result?.ok || result?.archived) queueChanged(payload.workspaceId);
    return result;
  }

  function compactDraftBackedAttachments(workspaceId, surface, attachments) {
    if (!Array.isArray(attachments) || attachments.length === 0) return attachments;
    if (
      typeof workspaceId !== 'string'
      || !/^[A-Za-z0-9][A-Za-z0-9_.:-]{0,127}$/.test(workspaceId)
      || !['desktop', 'quick_chat', 'tui'].includes(surface)
    ) {
      return attachments;
    }
    let uploads = null;
    let wsRoot = '';
    try {
      wsRoot = path.join(draftRootDir || pathOf('projectRuntime'), workspaceId);
      const draftFile = path.join(wsRoot, 'input-drafts', `${surface}.json`);
      if (!existsSync(draftFile)) return attachments;
      const parsed = JSON.parse(readFileSync(draftFile, 'utf8'));
      if (parsed && typeof parsed.uploads === 'object' && !Array.isArray(parsed.uploads)) {
        uploads = parsed.uploads;
      }
    } catch {
      return attachments;
    }
    if (!uploads) return attachments;
    return attachments.map(att => {
      if (
        !att
        || typeof att !== 'object'
        || att.kind !== 'image'
        || typeof att.id !== 'string'
        || typeof att.dataUrl !== 'string'
      ) {
        return att;
      }
      const digest = uploads[att.id];
      if (typeof digest !== 'string' || !/^[a-f0-9]{64}$/.test(digest)) return att;
      const blobFile = path.join(wsRoot, 'input-draft-blobs', `${digest}.json`);
      if (!existsSync(blobFile)) return att;
      return {
        id: att.id,
        name: att.name,
        mimeType: att.mimeType,
        size: att.size,
        ...(typeof att.sourceKind === 'string' ? { sourceKind: att.sourceKind } : {}),
        kind: att.kind,
        draftBlobDigest: digest,
      };
    });
  }

  function draftRequest(payload, operation) {
    if (!open()) return disabled();
    if (classicCoreBridge?.isAvailable?.()) {
      if (!['desktop', 'quick_chat', 'tui'].includes(payload?.surface)) return { ok: false, code: 'NOT_FOUND' };
      const rpc = operation === 'read'
        ? classicCoreBridge.projectBotReadInputDraft(payload)
        : classicCoreBridge.projectBotWriteInputDraft(payload);
      if (payload.conversationId !== undefined) return rpc;
      return rpc.then(res => (
        res?.code === 'RESOURCE_FEEDBACK_HOST_REQUIRED'
          || (operation === 'read' && res?.code === 'DRAFT_TOO_LARGE_FOR_RPC')
          ? ((!directory || directory.hasActiveBot(payload?.workspaceId)) ? inputDrafts[operation](payload) : { ok: false, code: 'NOT_FOUND' })
          : res
      ));
    }
    if (payload?.conversationId !== undefined) return { ok: false, code: 'RUNTIME_UNAVAILABLE' };
    if (!['desktop', 'quick_chat', 'tui'].includes(payload?.surface) || !directory.hasActiveBot(payload?.workspaceId)) return { ok: false, code: 'NOT_FOUND' };
    return inputDrafts[operation](payload);
  }

  function matter(payload) {
    if (!open()) return disabled();
    if (!classicCoreBridge?.isAvailable?.()) return { ok: false, code: 'MATTER_UNAVAILABLE' };
    return classicCoreBridge.projectMatter(payload);
  }

  async function submitInput(payload = {}) {
    if (!open()) return disabled();
    if ((payload.runtimeOverride !== undefined || payload.conversationId !== undefined) && !rustBotHostActive()) return { ok: false, code: 'peer_core_not_ready' };
    const override = payload.runtimeOverride === undefined ? {} : { runtimeOverride: payload.runtimeOverride };
    try {
      if (Array.isArray(payload.resourceFeedback) && payload.resourceFeedback.some(row => row?.selection?.kind === 'design')) {
        if (!rustBotHostActive() || payload.matterId !== undefined || payload.resourceFeedback.length > 8
          || Buffer.byteLength(JSON.stringify(payload.resourceFeedback)) > 8192) return { ok:false, code:'RESOURCE_FEEDBACK_SOURCE_CHANGED' };
        for (const row of payload.resourceFeedback) {
          if (row?.selection?.kind !== 'design' || !await validateDesignFeedback?.(row, payload.workspaceId)) {
            return { ok:false, code:'RESOURCE_FEEDBACK_SOURCE_CHANGED' };
          }
        }
      }
      const answerTo = typeof payload.answerTo === 'string' ? payload.answerTo.trim() : '';
      const taskRefs = Array.isArray(payload.taskRefs)
        ? [...new Set(payload.taskRefs.map(item => (typeof item === 'string' ? item : item?.sessionId || '').trim()).filter(Boolean))].slice(0, 16)
        : [];
      if (payload.matterId !== undefined) {
        if (typeof payload.matterId !== 'string' || !payload.matterId.trim()) return { ok: false, code: 'INVALID_INPUT' };
        if (!rustBotHostActive()) return { ok: false, code: 'MATTER_UNAVAILABLE' };
      }
      if (rustBotHostActive()) {
        if (
          payload.matterId === undefined
          && payload.conversationId === undefined
          && Array.isArray(payload.resourceFeedback)
          && payload.resourceFeedback.length > 0
          && typeof inputQueue?.submitInput === 'function'
        ) {
          if (answerTo.startsWith('card:question:reply:') && typeof directory?.questionState === 'function') {
            const existing = inputQueue.findSubmission?.(payload.workspaceId, payload.inputId);
            if (existing) {
              return classicCoreBridge.projectBotSubmitInput({
                ...(existing.runtimeOverride ? { runtimeOverride: existing.runtimeOverride } : {}),
                ...override,
                workspaceId: payload.workspaceId,
                inputId: existing.inputId,
                surface: existing.surface || payload.surface || 'desktop',
                text: existing.text || '',
                ...(taskRefs.length ? { taskRefs } : {}),
                ...(answerTo ? { answerTo } : {}),
              });
            }
            const answered = inputQueue.findAnswer?.(payload.workspaceId, answerTo);
            if (answered || directory.questionState(payload.workspaceId, answerTo.slice('card:question:reply:'.length)) !== 'open') {
              queueChanged(payload.workspaceId); queueConversation(payload.workspaceId);
              return { ok: false, code: 'QUESTION_CLOSED' };
            }
          }
          const persisted = inputQueue.submitInput({
            ...override,
            workspaceId: payload.workspaceId,
            inputId: payload.inputId,
            surface: payload.surface || 'desktop',
            text: payload.text,
            anchorRefs: payload.anchorRefs,
            quoteRefs: payload.quoteRefs,
            ...(taskRefs.length ? { taskRefs } : {}),
            attachmentRefs: payload.attachmentRefs,
            attachments: payload.attachments,
            resourceFeedback: payload.resourceFeedback,
            createdAt: payload.createdAt,
            ...(answerTo ? { answerTo } : {}),
          });
          const rpcSurface = persisted.surface || 'desktop';
          const rpcAttachments = payload.attachments
            ? compactDraftBackedAttachments(payload.workspaceId, rpcSurface, payload.attachments)
            : undefined;
          return classicCoreBridge.projectBotSubmitInput({
            ...(persisted.runtimeOverride ? { runtimeOverride: persisted.runtimeOverride } : {}),
            workspaceId: payload.workspaceId,
            inputId: persisted.inputId,
            surface: rpcSurface,
            text: persisted.text || '',
            ...(payload.anchorRefs ? { anchorRefs: payload.anchorRefs } : {}),
            ...(payload.quoteRefs ? { quoteRefs: payload.quoteRefs } : {}),
            ...(taskRefs.length ? { taskRefs } : {}),
            ...(payload.attachmentRefs ? { attachmentRefs: payload.attachmentRefs } : {}),
            ...(rpcAttachments ? { attachments: rpcAttachments } : {}),
            ...(answerTo ? { answerTo } : {}),
          });
        }
        const rpcSurface = payload.surface || 'desktop';
        const rpcAttachments = payload.attachments
          ? compactDraftBackedAttachments(payload.workspaceId, rpcSurface, payload.attachments)
          : undefined;
        return classicCoreBridge.projectBotSubmitInput({
          ...override,
          workspaceId: payload.workspaceId,
          ...(payload.inputId ? { inputId: payload.inputId } : {}),
          ...(payload.matterId === undefined ? {} : { matterId: payload.matterId }),
          ...(payload.conversationId === undefined ? {} : { conversationId: payload.conversationId }),
          surface: rpcSurface,
          text: payload.text,
          ...(payload.anchorRefs ? { anchorRefs: payload.anchorRefs } : {}),
          ...(payload.quoteRefs ? { quoteRefs: payload.quoteRefs } : {}),
          ...(taskRefs.length ? { taskRefs } : {}),
          ...(payload.attachmentRefs ? { attachmentRefs: payload.attachmentRefs } : {}),
          ...(rpcAttachments ? { attachments: rpcAttachments } : {}),
          ...(answerTo ? { answerTo } : {}),
        });
      }
      if (answerTo.startsWith('card:question:reply:') && typeof directory.questionState === 'function') {
        const existing = inputQueue.findSubmission?.(payload.workspaceId, payload.inputId);
        if (existing) return { ok: true, input: existing, delivery: 'queued' };
        const answered = inputQueue.findAnswer?.(payload.workspaceId, answerTo);
        if (answered || directory.questionState(payload.workspaceId, answerTo.slice('card:question:reply:'.length)) !== 'open') {
          queueChanged(payload.workspaceId); queueConversation(payload.workspaceId);
          return { ok: false, code: 'QUESTION_CLOSED' };
        }
      }
      const input = inputQueue.submitInput({
        workspaceId: payload.workspaceId,
        inputId: payload.inputId,
        surface: payload.surface || 'desktop',
        text: payload.text,
        anchorRefs: payload.anchorRefs,
        quoteRefs: payload.quoteRefs,
        attachmentRefs: payload.attachmentRefs,
        attachments: payload.attachments,
        resourceFeedback: payload.resourceFeedback,
        createdAt: payload.createdAt,
        ...(answerTo ? { answerTo } : {}),
      });
      const handoff = answerTo && typeof sessions?.handleHandoffAnswer === 'function'
        ? await sessions.handleHandoffAnswer({ sessionId: sessionIdFromAnswer(answerTo), workspaceId: payload.workspaceId,
          answerTo, text: input.text }) : null;
      if (typeof wake === 'function') {
        try { wake(payload.workspaceId); } catch { /* 唤醒失败不回滚已经入队的输入 */ }
      }
      queueConversation(payload.workspaceId);
      queueChanged(payload.workspaceId);
      if (handoff?.error) return { ok: false, code: 'HANDOFF_FAILED', input,
        message: '未能清理任务工作区，改动仍已保留，请重试。' };
      let delivery = 'queued';
      if (!handoff?.handled && answerTo && agentOnline(payload.workspaceId) !== true && typeof sessions?.deliverAnswer === 'function') {
        const sessionId = sessionIdFromAnswer(answerTo);
        if (sessionId) {
          try {
            const delivered = await Promise.resolve(sessions.deliverAnswer({
              sessionId,
              text: input.text,
              answerTo,
              workspaceId: payload.workspaceId,
            }));
            if (delivered?.error === 'workspace_mismatch') {
              return { ok: false, code: 'NOT_FOUND', input };
            }
            if (delivered?.userIntervened === true) delivery = 'user_intervened';
          } catch {
            delivery = 'queued';
          }
        }
      }
      return { ok: true, input, delivery };
    } catch (error) {
      return { ok: false, code: ['RESOURCE_FEEDBACK_RECIPIENT_CHANGED', 'INVALID_RESOURCE_FEEDBACK', 'INPUT_RUNTIME_UNAVAILABLE'].includes(error?.code) ? error.code : 'INVALID_INPUT', message: error?.message || 'invalid input' };
    }
  }

  function readInputImage(payload) {
    if (!open()) return disabled();
    const { workspaceId, blobDigest, mimeType } = payload ?? {};
    if (typeof workspaceId !== 'string' || !/^[A-Za-z0-9][A-Za-z0-9_.:-]{0,127}$/.test(workspaceId)
      || directory?.hasActiveBot?.(workspaceId) !== true) return { ok: false, code: 'NOT_FOUND' };
    const dataUrl = inputQueue?.readImage?.(workspaceId, blobDigest, mimeType);
    return dataUrl ? { ok: true, dataUrl } : { ok: false, code: 'NOT_FOUND' };
  }

  function readConversation(payload = {}) {
    if (!open()) return disabled();
    if (payload.conversationId !== undefined && !classicCoreBridge?.isAvailable?.()) {
      return { ok: false, code: 'RUNTIME_UNAVAILABLE' };
    }
    if (payload.matterId !== undefined) {
      if (typeof payload.matterId !== 'string' || !payload.matterId.trim()) return { ok: false, code: 'INVALID_INPUT' };
      if (!classicCoreBridge?.isAvailable?.()) return { ok: false, code: 'MATTER_UNAVAILABLE' };
      return classicCoreBridge.projectBotReadConversation(payload);
    }
    const result = classicCoreBridge?.isAvailable?.()
      ? classicCoreBridge.projectBotReadConversation(payload)
      : payload.processFor && typeof directory.readProcess === 'function' ? directory.readProcess(payload.workspaceId, payload)
        : payload.view === 'interactions' && typeof directory.readInteractions === 'function'
          ? directory.readInteractions(payload.workspaceId, payload) : directory.readConversation(payload.workspaceId, payload);
    const decorate = page => {
      const recoveryAttention = rustBotHostActive()
        ? (classicCoreBridge.needsProjectBotRecoveryAttention?.(payload.workspaceId) === true
          || recoveryControl?.needsAttention?.(payload.workspaceId) === true)
        : (recoveryControl?.needsAttention?.(payload.workspaceId) === true);
      const conciergeSteps = page.ok && payload.processFor && profileStore?.read?.(payload.workspaceId)?.kind === 'global'
        ? globalConciergeSteps(page.messages, payload.processFor) : undefined;
      page = { ...page, recoveryAttention, ...(conciergeSteps ? { conciergeSteps } : {}),
        ...(payload.view === 'interactions' && !payload.before && !classicCoreBridge?.isAvailable?.()
          ? { pendingInputsErrorCode: 'INPUT_QUEUE_UNAVAILABLE' } : {}),
      };
      // The JS compatibility host retains inline bytes in storage for model consumers.
      // Neither history reader needs to ship the body or a host filesystem path with a blob ref.
      if (Array.isArray(page.messages)) page.messages = page.messages.map(message => {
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
      const status = readRecovery(payload.workspaceId);
      const recovery = status?.status === 'failed' ? projectBotRecoveryStatus(status.error, status.phase)
        : !page?.ok && page?.code?.startsWith('coordination_') ? projectBotRecoveryStatus(page.code) : null;
      if (!page?.ok) return { ...page, recovery };
      try {
        const activity = readActivity(payload.workspaceId);
        const conversationId = page.threadRuntime?.conversationId ?? payload.conversationId;
        return { ...page, recovery, activity: !conversationId || activity?.conversationId === conversationId ? activity : null };
      } catch { return { ...page, recovery, activity: null }; }
    };
    return result && typeof result.then === 'function' ? result.then(decorate) : decorate(result);
  }

  function stopResponse(payload = {}) {
    if (!open()) return disabled();
    if (typeof payload.workspaceId !== 'string' || typeof payload.turnId !== 'string' || !payload.turnId || payload.turnId.length > 200) return { ok: false, code: 'INVALID_INPUT' };
    if (rustBotHostActive()) {
      return classicCoreBridge.projectBotStopResponse(payload);
    }
    if (!directory.get(payload.workspaceId)?.ok) return { ok: false, code: 'NOT_FOUND' };
    return stopResponseTurn?.(payload) || { ok: false, code: 'HOST_OFFLINE' };
  }

  function listSessions(payload = {}) {
    if (!open()) return disabled();
    if (classicCoreBridge?.isAvailable?.()) return classicCoreBridge.projectBotListSessions(payload);
    return { ok: true, sessions: sessions.list(payload) };
  }

  async function getSession(payload = {}) {
    if (!open()) return disabled();
    if (classicCoreBridge?.isAvailable?.()) return classicCoreBridge.projectBotGetSession(payload);
    const session = await sessions.get(payload);
    if (!session) return { ok: false, code: 'NOT_FOUND' };
    return { ok: true, session };
  }

  async function readCoordinationLog(payload) {
    if (!open()) return disabled();
    const query = parseCoordinationLogQuery(payload);
    if (!query) return { ok: false, code: 'coordination_query_invalid' };
    return classicCoreBridge?.isAvailable?.()
      ? classicCoreBridge.projectSessionCoordinationLog(query)
      : { ok: false, code: 'coordination_unavailable' };
  }

  async function submitCoordinationDecision(payload) {
    if (!open()) return disabled();
    const input = parseCoordinationDecision(payload);
    if (!input) return { ok: false, code: 'coordination_decision_invalid' };
    if (!classicCoreBridge?.isAvailable?.()) return { ok: false, code: 'coordination_unavailable' };
    const result = await classicCoreBridge.projectSessionSubmitCoordinationDecision(input);
    if (result?.ok === true) queueChanged(input.workspaceId);
    return result;
  }

  function parentHash(value) {
    return typeof value === 'string' && value ? createHash('sha256').update(value).digest('hex').slice(0, 12) : null;
  }
  function recoveryFact(workspaceId) {
    const status = readRecovery?.(workspaceId);
    const code = status?.error || status?.code;
    const safe = value => typeof value === 'string' && /^[a-z_]{1,40}$/.test(value) ? value : null;
    const legacy = status?.legacy && typeof status.legacy === 'object' ? {
      check: safe(status.legacy.check), seal: safe(status.legacy.seal), change: safe(status.legacy.change), file: safe(status.legacy.file),
    } : null;
    return {
      code: typeof code === 'string' && /^[a-zA-Z0-9_:-]{1,120}$/.test(code) ? code : null,
      phase: typeof status?.phase === 'string' ? status.phase : null,
      ...(legacy?.check ? { check: legacy.check, seal: legacy.seal, change: legacy.change, file: legacy.file } : {}),
    };
  }
  function sessionRows(workspaceId) {
    try { return sessions?.list?.({ workspaceId }) || []; }
    catch { return []; }
  }
  function ownsGrantSession(workspaceId, parentConversationId, grant) {
    const rows = sessionRows(workspaceId);
    const ids = new Set((grant.items || []).map(item => item.sessionId).filter(id => typeof id === 'string'));
    return rows.some(session => ids.has(session.sessionId) && session.workspaceId === workspaceId
      && session.origin?.parentConversationId === parentConversationId);
  }

  async function listObligationGrants(payload = {}) {
    if (!open()) return disabled();
    const workspaceId = typeof payload.workspaceId === 'string' ? payload.workspaceId : null;
    const parentConversationId = typeof payload.parentConversationId === 'string' ? payload.parentConversationId : undefined;
    const recovery = recoveryFact(workspaceId);
    const binding = obligationBinding(workspaceId);
    const writer = recovery.code
      ? { ok: false, code: recovery.code, check: recovery.check || null, seal: recovery.seal || null, change: recovery.change || null, file: recovery.file || null }
      : { ok: true };
    if (recovery.code) appendObligationLog({ event: 'recovery', workspaceId, code: recovery.code, phase: recovery.phase, check: recovery.check || null, seal: recovery.seal || null, change: recovery.change || null, file: recovery.file || null });
    if (classicCoreBridge?.isAvailable?.()) {
      const res = await classicCoreBridge.projectBotListObligationGrants({
        ...(workspaceId !== null ? { workspaceId } : {}),
        ...(parentConversationId !== undefined ? { parentConversationId } : {}),
      });
      if (!res || res.ok === false) {
        const code = res?.code || 'obligation_store_unreadable';
        appendObligationLog({ event: 'list', workspaceId, runtime: recovery.code || 'ready', binding, raw: 0, count: 0,
          parent: parentHash(parentConversationId), code, reason: [res?.cause || code] });
        return { ok: false, code };
      }
      const grants = Array.isArray(res.grants) ? res.grants : [];
      const rawCount = typeof res.rawCount === 'number' ? res.rawCount : grants.length;
      const reasons = Array.isArray(res.reasons) ? res.reasons : [];
      appendObligationLog({ event: 'list', workspaceId, runtime: recovery.code || 'ready', binding, raw: rawCount, count: grants.length,
        parent: parentHash(parentConversationId), reason: reasons, code: null });
      return { ok: true, grants, writer };
    }
    const persisted = typeof readPersistedObligationGrants === 'function' ? readPersistedObligationGrants(workspaceId) : null;
    if (persisted && persisted.ok === false) {
      appendObligationLog({ event: 'list', workspaceId, runtime: recovery.code || 'ready', binding, raw: 0, count: 0,
        parent: parentHash(parentConversationId), code: persisted.code, reason: [persisted.cause || persisted.code] });
      return { ok: false, code: persisted.code };
    }
    let raw = persisted?.grants;
    if (!raw && typeof sessions?.listPendingObligationGrants === 'function') {
      const listed = await sessions.listPendingObligationGrants(workspaceId);
      if (listed?.ok === false) {
        appendObligationLog({ event: 'list', workspaceId, runtime: recovery.code || 'ready', binding, raw: 0, count: 0,
          parent: parentHash(parentConversationId), code: listed.code || listed.error || 'failed' });
        return listed;
      }
      raw = listed?.grants || [];
      if (!persisted && !listed) raw = null;
    }
    if (!Array.isArray(raw)) {
      appendObligationLog({ event: 'list', workspaceId, runtime: recovery.code || 'unknown', binding, raw: 0, count: 0,
        parent: parentHash(parentConversationId), code: 'obligation_store_unreadable' });
      return { ok: false, code: 'obligation_store_unreadable' };
    }
    const selected = selectPendingGrants(raw, {
      parentConversationId,
      ownsSession: grant => ownsGrantSession(workspaceId, parentConversationId, grant),
    });
    const rows = sessionRows(workspaceId);
    // ADR 127 UO-06b: advisory unknown-outcome facts are read fresh per list; they never
    // freeze onto the grant and never enter its authorization digest.
    const outcomeFacts = new Map();
    const closableSessions = [...new Set(selected.grants.flatMap(grant => grant.items || [])
      .filter(item => (item.actions || []).includes('close_claim')).map(item => item.sessionId))];
    if (closableSessions.length && typeof sessions?.inspectExecutionObligations === 'function') {
      try {
        const inspected = await sessions.inspectExecutionObligations({ workspaceId, sessionIds: closableSessions, actor: 'user_panel' });
        for (const row of inspected?.items || []) if (row?.sessionId && row.unknownOutcome) outcomeFacts.set(row.sessionId, row.unknownOutcome);
      } catch { /* unreadable advisory facts leave the card without them */ }
    }
    const grants = selected.grants.map(grant => ({ ...grant, items: (grant.items || []).map(item => {
      const projected = rows.find(session => session.sessionId === item.sessionId);
      const display = obligationDisplayTitle(item, projected?.title);
      return { ...item, displayTitle: display.title, shortId: display.shortId,
        ...(outcomeFacts.has(item.sessionId) ? { unknownOutcome: outcomeFacts.get(item.sessionId) } : {}) };
    }) }));
    appendObligationLog({ event: 'list', workspaceId, runtime: recovery.code || 'ready', binding, raw: raw.length, count: grants.length,
      parent: parentHash(parentConversationId),
      reason: selected.decisions.filter(item => item.reason !== 'parent_match' && item.reason !== 'unscoped').map(item => `${item.reason}:${item.grantId || ''}`),
      code: null });
    return { ok: true, grants, writer };
  }

  /** ADR 127: read the per-bot unknown-outcome policy. Absent means ask; unsupported tiers surface, never downgrade. */
  function readUnknownOutcomePolicy(payload = {}) {
    if (!open()) return disabled();
    const workspaceId = typeof payload.workspaceId === 'string' ? payload.workspaceId : null;
    if (!workspaceId) return { ok: false, code: 'invalid_input' };
    if (classicCoreBridge?.isAvailable?.()) {
      return classicCoreBridge.projectProfileReadUnknownOutcomePolicy({ workspaceId });
    }
    if (typeof profileStore?.readUnknownOutcomePolicy !== 'function') return { ok: false, code: 'invalid_input' };
    const result = profileStore.readUnknownOutcomePolicy(workspaceId);
    if (result.ok) return { ok: true, policy: result.policy };
    return result.code === 'NOT_FOUND' ? { ok: false, code: 'workspace_not_found' } : { ok: false, code: 'unknown_outcome_policy_unsupported' };
  }

  /** ADR 127: the user delegates or revokes closure authority. The saved policy is the sole authority. */
  function setUnknownOutcomePolicy(payload = {}) {
    if (!open()) return disabled();
    const workspaceId = typeof payload.workspaceId === 'string' ? payload.workspaceId : null;
    if (!workspaceId || !['ask', 'bot_verified'].includes(payload.tier)) {
      return { ok: false, code: 'invalid_input' };
    }
    if (classicCoreBridge?.isAvailable?.()) {
      return classicCoreBridge
        .projectProfileSetUnknownOutcomePolicy({ workspaceId, tier: payload.tier })
        .then((result) => {
          appendObligationLog({
            event: 'set_unknown_outcome_policy',
            workspaceId,
            tier: payload.tier,
            ok: result?.ok === true,
            code: result?.ok === true ? null : result?.code || 'failed',
            policyId: result?.policy?.policyId || null,
            revision: result?.policy?.revision ?? null,
          });
          return result?.ok === true
            ? { ok: true, policy: result.policy }
            : { ok: false, code: result?.code || 'failed' };
        });
    }
    if (typeof profileStore?.setUnknownOutcomePolicy !== 'function') {
      return { ok: false, code: 'invalid_input' };
    }
    const result = profileStore.setUnknownOutcomePolicy(workspaceId, { tier: payload.tier });
    appendObligationLog({ event: 'set_unknown_outcome_policy', workspaceId, tier: payload.tier, ok: result.ok === true,
      code: result.ok === true ? null : result.code || 'failed', policyId: result.policy?.policyId || null, revision: result.policy?.revision ?? null });
    return result.ok === true ? { ok: true, policy: result.policy } : { ok: false, code: result.code || 'failed' };
  }

  /** A user-initiated release request. It creates the same host card; it never releases by itself. */
  async function requestClaimClosure(payload = {}) {
    if (!open()) return disabled();
    const workspaceId = typeof payload.workspaceId === 'string' ? payload.workspaceId : null;
    const sessionId = typeof payload.sessionId === 'string' ? payload.sessionId : null;
    if (!workspaceId || !sessionId) return { ok: false, code: 'invalid_input' };
    if (rustBotHostActive()) {
      const requested = await classicCoreBridge.projectBotRequestClaimClosure({ workspaceId, sessionId });
      appendObligationLog({
        event: 'request_claim_closure',
        workspaceId,
        sessionId,
        ok: requested?.ok === true,
        code: requested?.ok === true ? null : requested?.error || requested?.code || 'request_failed',
        grantId: requested?.grantId || null,
      });
      return requested;
    }
    if (typeof sessions?.inspectExecutionObligations !== 'function' || typeof sessions?.requestObligationAuthorization !== 'function') {
      return { ok: false, code: 'obligation_unavailable' };
    }
    const inspected = await sessions.inspectExecutionObligations({ workspaceId, sessionIds: [sessionId], actor: 'user_panel' });
    if (!inspected?.ok) {
      const code = inspected?.error || inspected?.code || 'obligation_unavailable';
      appendObligationLog({ event: 'request_claim_closure', workspaceId, sessionId, ok: false, code });
      return { ok: false, code };
    }
    const item = (inspected.items || []).find(row => row?.sessionId === sessionId && !row.error);
    if (!item) {
      appendObligationLog({ event: 'request_claim_closure', workspaceId, sessionId, ok: false, code: 'claim_not_found' });
      return { ok: false, code: 'claim_not_found' };
    }
    if (!item.closeClaimAvailable || !Array.isArray(item.allowedActions) || !item.allowedActions.includes('close_claim')) {
      appendObligationLog({ event: 'request_claim_closure', workspaceId, sessionId, ok: false, code: 'claim_not_closeable' });
      return { ok: false, code: 'claim_not_closeable' };
    }
    const actions = ['close_claim', ...(item.allowedActions.includes('acknowledge_unknown') ? ['acknowledge_unknown'] : [])];
    // Keep the grant on the same bot conversation the card list and confirm use.
    const parentConversationId = typeof item.parentConversationId === 'string' && item.parentConversationId ? item.parentConversationId : undefined;
    const requested = await sessions.requestObligationAuthorization({ workspaceId, ...(parentConversationId ? { parentConversationId } : {}), items: [{
      obligationId: item.obligationId, sessionId, operationId: item.operationId, evidenceRevision: item.evidenceRevision, actions,
    }] });
    appendObligationLog({ event: 'request_claim_closure', workspaceId, sessionId, ok: requested?.ok === true,
      code: requested?.ok === true ? null : requested?.error || requested?.code || 'request_failed', grantId: requested?.grantId || null });
    return requested;
  }

  async function decideObligation(payload = {}) {
    if (!open()) return disabled();
    const workspaceId = typeof payload.workspaceId === 'string' ? payload.workspaceId : null;
    const grantId = typeof payload.grantId === 'string' ? payload.grantId : null;
    if (rustBotHostActive()) {
      const result = await classicCoreBridge.projectBotDecideObligation(payload);
      const legacy = result?.legacy && typeof result.legacy === 'object' ? result.legacy : null;
      appendObligationLog({
        event: 'decide',
        workspaceId,
        grantId,
        ok: result?.ok === true,
        code: result?.ok === false ? (result.error || result.code || 'failed') : null,
        check: legacy?.check || null,
        seal: legacy?.seal || null,
        change: legacy?.change || null,
        file: legacy?.file || null,
      });
      return result;
    }
    if (typeof sessions?.confirmObligationGrant !== 'function') {
      appendObligationLog({ event: 'decide', workspaceId, grantId, ok: false, code: 'UNAVAILABLE' });
      return { ok: false, code: 'UNAVAILABLE' };
    }
    const actor = { ...payload, actor: 'user_panel' };
    const decideOnce = async () => {
      if (payload.decision === 'revoke') return sessions.revokeObligationGrant(actor);
      const confirmed = await sessions.confirmObligationGrant(actor);
      if (!confirmed?.ok) return confirmed;
      return sessions.resolveExecutionObligation({ ...actor, items: confirmed.grant.items.map(item => ({
        sessionId: item.sessionId, operationId: item.operationId, actions: item.actions,
      })), evidenceRevision: confirmed.grant.items[0]?.evidenceRevision, idempotencyKey: `panel-${payload.grantId}` });
    };
    const blocked = error => {
      const code = error?.code || error?.message || 'obligation_writer_unavailable';
      const legacy = error?.legacy && typeof error.legacy === 'object' ? error.legacy : null;
      return { ok: false, code, ...(legacy ? { legacy } : {}) };
    };
    let result;
    try {
      if (obligationBinding(workspaceId) !== 'registered' && typeof openObligationRuntime === 'function') await openObligationRuntime(workspaceId);
      result = await decideOnce();
    }
    catch (error) {
      if (error?.message === 'obligation_storage_unavailable' && typeof openObligationRuntime === 'function') {
        try { await openObligationRuntime(workspaceId); result = await decideOnce(); }
        catch (openError) { result = blocked(openError); }
      } else result = blocked(error);
    }
    const legacy = result?.legacy && typeof result.legacy === 'object' ? result.legacy : null;
    appendObligationLog({ event: 'decide', workspaceId, grantId, ok: result?.ok === true,
      code: result?.ok === false ? (result.error || result.code || 'failed') : null,
      check: legacy?.check || null, seal: legacy?.seal || null, change: legacy?.change || null, file: legacy?.file || null });
    return result;
  }

  async function cancelSession(payload = {}) {
    if (!open()) return disabled();
    if (rustBotHostActive()) return classicCoreBridge.projectBotCancelSession(payload);
    const session = await sessions.cancel(payload);
    if (!session) return { ok: false, code: 'NOT_FOUND' };
    if (session.error) return { ok: false, code: session.error };
    queueChanged(payload.workspaceId || session.workspaceId);
    return { ok: true, session };
  }

  async function resumeSession(payload = {}) {
    if (!open()) return disabled();
    if (rustBotHostActive()) return classicCoreBridge.projectBotResumeSession(payload);
    const workspaceId = typeof payload.workspaceId === 'string' ? payload.workspaceId : '';
    const session = await sessions.get({ sessionId: payload.sessionId });
    const profile = profileStore?.read(workspaceId);
    if (!session || !profile || profile.status !== 'active' || session.workspaceId !== workspaceId || session.origin?.parentConversationId !== profile.agentConversationId) return { ok: false, code: 'OUT_OF_SCOPE' };
    if (agentOnline(workspaceId) !== true) return { ok: false, code: 'AGENT_OFFLINE' };
    if (typeof payload.requestId !== 'string' || !/^[a-zA-Z0-9-]{1,100}$/.test(payload.requestId)) return { ok: false, code: 'INVALID_INPUT' };
    const anchorMessageId = `resume:${session.sessionId}:${payload.requestId}`;
    if (session.origin?.lastResumeAnchorMessageId === anchorMessageId) return { ok: true, session };
    if (!['paused', 'superseded'].includes(session.status)) return { ok: false, code: 'NOT_PAUSED' };
    const history = conversationStore?.getPersistedConversationHistory(profile.agentConversationId);
    if (!history?.messages?.some(message => message.id === anchorMessageId)) {
      const stored = conversationStore?.appendMessage(profile.agentConversationId, {
        id: anchorMessageId, role: 'user', kind: 'user_input', content: `恢复任务「${session.title}」`,
      });
      if (!stored) return { ok: false, code: 'ANCHOR_STORE_FAILED' };
    }
    const result = await sessions.resume({ sessionId: session.sessionId, anchorMessageId },
      { workspaceId, parentConversationId: profile.agentConversationId });
    if (!result || result.error) return { ok: false, code: result?.error || 'RESUME_FAILED' };
    queueChanged(workspaceId);
    return { ok: true, session: result };
  }

  async function verifySession(payload = {}) {
    if (!open()) return disabled();
    if (rustBotHostActive()) return classicCoreBridge.projectBotVerifySession(payload);
    return { ok: false, code: 'HOST_OFFLINE' };
  }

  function listApprovals(payload = {}) {
    if (!open()) return disabled();
    if (classicCoreBridge?.isAvailable?.()) {
      const read = classicCoreBridge.projectBotListApprovals(payload);
      if (payload.directTurn !== true) return read;
      const profile = profileStore?.read?.(payload.workspaceId);
      if (profile?.kind !== 'global' || profile.agentConversationId !== payload.conversationId) return read;
      return read.then(result => result?.ok ? { ...result, directCards: globalCreationCards(result.directCards,
        approvals?.list?.({ workspaceId: payload.workspaceId }) ?? [], payload.workspaceId, payload.conversationId) } : result);
    }
    if (payload.directTurn === true) return { ok: false, code: 'HOST_OFFLINE' };
    return { ok: true, approvals: approvals.list(payload).filter(row => !isDirectTurnApproval(row)) };
  }

  async function decideApproval(payload = {}, sender) {
    if (!open()) return disabled();
    if (Object.hasOwn(payload, 'selectedUploadPath')) return { ok: false, code: 'INVALID_INPUT' };
    if (rustBotHostActive()) {
      const result = await classicCoreBridge.projectBotDecideApproval(payload);
      if (result?.code !== 'BROWSER_UPLOAD_SELECTION_REQUIRED' || payload.decision !== 'allow_once'
        || !chooseUploadFile) return result;
      const selectedUploadPath = await chooseUploadFile(sender);
      if (!selectedUploadPath) return { ok: false, code: 'FILE_SELECTION_CANCELLED' };
      return classicCoreBridge.projectBotDecideApproval({ ...payload, selectedUploadPath });
    }
    const decision = payload.decision === 'approve'
      ? 'approved'
      : payload.decision === 'cancel' ? 'cancelled' : (payload.decision === 'reject' || payload.decision === 'deny' ? 'denied' : '');
    if (!decision) return { ok: false, code: 'INVALID_INPUT' };
    const listed = approvals.list({ workspaceId: payload.workspaceId });
    let current = listed.find((item) => item.approvalId === payload.approvalId);
    if (isDirectTurnApproval(current)) return { ok: false, code: 'HOST_OFFLINE' };
    const expireDeadline = record => {
      const at = Date.parse(typeof now === 'function' ? now() : now);
      if (!record || !['open', 'stale'].includes(record.state) || !record.deadlineAt || Date.parse(record.deadlineAt) > (Number.isFinite(at) ? at : Date.now())) return record;
      // Claim through the live gate as well, so a delayed timer cannot leave the tool waiting.
      if (record.state === 'open') { try { settleLive?.(record, { decision: 'expired', reason: 'permission_timeout' }); } catch {} }
      const latest = approvals.list({ workspaceId: payload.workspaceId }).find(row => row.approvalId === record.approvalId);
      if (latest && !['open', 'stale'].includes(latest.state)) return latest;
      return approvals.append({ ...record, state: 'expired', decidedBy: 'policy', decisionReason: 'permission_timeout', decidedAt: typeof now === 'function' ? now() : now });
    };
    current = expireDeadline(current);
    if (!current) return { ok: false, code: 'NOT_FOUND' };
    if (!isPlanApproval(current) && ['open', 'stale'].includes(current.state) && accessAuthority) {
      const resolved = accessAuthority.resolve({ conversationId: current.conversationId, workspaceId: current.workspaceId,
        sessionId: current.sessionId, planId: current.planId });
      const stamp = resolved?.ok ? `bot:${resolved.policy.workspaceId}:${resolved.policy.conversationId}:${resolved.policy.revision}` : null;
      if (resolved && (!resolved.ok || (current.policyRevision ?? (resolved.policy.revision === 1 ? stamp : 'legacy')) !== stamp)) {
        try { settleLive?.(current, { decision: 'expired', reason: 'permission_policy_changed' }); } catch {}
        current = approvals.append({ ...current, state: 'expired', decidedBy: 'policy', decisionReason: 'permission_policy_changed', decidedAt: now() });
        queueChanged(payload.workspaceId);
        return { ok: true, approval: current };
      }
      if (stamp && !current.policyRevision) current = { ...current, policyRevision: stamp };
    }
    if (current.state === 'approved' || current.state === 'denied' || current.state === 'expired' || current.state === 'cancelled') {
      const waiting = decision === 'approved' && current.state === 'approved' && isPlanApproval(current) && current.sessionId
        && typeof sessions?.get === 'function' ? await sessions.get({ sessionId: current.sessionId }) : null;
      if (waiting?.origin?.phase === 'awaiting_approval' && typeof sessions?.resumeFromApproval === 'function') {
        const resumed = await sessions.resumeFromApproval(current);
        queueChanged(payload.workspaceId);
        return { ok: true, approval: current, resumed };
      }
      return { ok: true, approval: current };
    }
    const currentSession = current.sessionId && typeof sessions?.get === 'function'
      ? await sessions.get({ sessionId: current.sessionId }) : null;
    const refreshed = approvals.list({ workspaceId: payload.workspaceId }).find(row => row.approvalId === current.approvalId);
    if (refreshed && !['open', 'stale'].includes(refreshed.state)) return { ok: true, approval: refreshed };
    current = expireDeadline(refreshed ?? current);
    if (current && !['open', 'stale'].includes(current.state)) return { ok: true, approval: current };
    if (decision === 'approved' && currentSession && ['paused', 'superseded', 'cancelled'].includes(currentSession.status)) return { ok: false, code: 'SESSION_PAUSED' };
    const duration = decision !== 'approved'
      ? 'denied'
      : payload.duration === 'task'
        ? 'task'
        : 'once';
    if (decision === 'approved' && workerApprovalNeedsReview(current) && !isPlanApproval(current)
      && !workerApprovalAllows(current, duration === 'task' ? 'allow_task' : 'allow_once')) {
      return { ok: false, code: 'APPROVAL_REVIEW_REQUIRED' };
    }
    const plan = isPlanApproval(current);
    const decisionRecord = { ...current, state: decision,
      decidedAt: typeof now === 'function' ? now() : now, decidedBy: 'local_ui',
      ...(decision === 'cancelled' ? { decisionReason: 'permission_cancelled' } : decision === 'denied' ? { decisionReason: 'local_user_denied' } : {}) };
    if (decision === 'approved' && duration === 'task' && current.state === 'stale' && current.capabilityId === 'local.image.read') {
      try {
        const principal = resolvePermissionPrincipal({ ...current, goalPlanStore });
        if (principal && current.policyRevision) principal.policyRevision = current.policyRevision;
        if (!imageAuthority.remember({ principal, scope: current.imageReadScope, record: decisionRecord })) {
          return { ok: false, code: 'IMAGE_AUTHORIZATION_UNAVAILABLE' };
        }
      } catch { return { ok: false, code: 'IMAGE_AUTHORIZATION_UNAVAILABLE' }; }
    }
    let saved = null;
    if (plan && decision === 'approved') {
      saved = approvals.append(decisionRecord);
      if (!saved) return { ok: false, code: 'NOT_FOUND' };
    }
    let resumed = null;
    if (decision === 'approved' && (plan || current.state === 'stale')) {
      if (!plan && current.state === 'stale' && typeof rememberGrant === 'function') {
        try {
          rememberGrant({
            capabilityId: current.capabilityId,
            argsDigest: current.argsDigest,
            sessionId: current.sessionId,
            workspaceId: current.workspaceId,
            policyRevision: current.policyRevision,
            at: Date.now(),
          });
        } catch {
          // 授权簿写失败时仍然记下决定，恢复路径还能再问一次。
        }
      }
      if (typeof sessions?.resumeFromApproval === 'function') {
        try {
          resumed = await sessions.resumeFromApproval(saved || current);
        } catch (error) {
          resumed = { ok: false, message: error?.message || 'resume failed' };
        }
      }
    } else if (plan && decision !== 'approved' && typeof sessions?.cancel === 'function') {
      try {
        resumed = await sessions.cancel({
          sessionId: current.sessionId,
          reason: 'plan_approval_denied',
        });
      } catch (error) {
        return { ok: false, code: 'CANCEL_FAILED', message: error?.message || 'cancel failed' };
      }
    } else if (current.state === 'open' && !plan) {
      // The live gate claims the request before signing any resource grant. A stale
      // button must never overwrite a timeout/cancel that happened during awaits.
      let settled = false;
      try { settled = settleLive?.(current, { decision, duration, remember: decision === 'approved' && duration === 'task' }) === true; } catch {}
      const latest = approvals.list({ workspaceId: payload.workspaceId }).find(row => row.approvalId === current.approvalId);
      if (latest && !['open', 'stale'].includes(latest.state)) {
        queueChanged(payload.workspaceId);
        return { ok: true, approval: latest };
      }
      if (!settled && !(decision === 'denied' && workerApprovalNeedsReview(current))) {
        saved = approvals.append({ ...current, state: 'expired', decidedBy: 'policy', decisionReason: 'permission_unavailable', decidedAt: new Date().toISOString() });
        queueChanged(payload.workspaceId);
        return { ok: true, approval: saved };
      }
    }
    saved ||= approvals.append(decisionRecord);
    if (!saved) return { ok: false, code: 'NOT_FOUND' };
    queueChanged(payload.workspaceId);
    return { ok: true, approval: saved, ...(resumed ? { resumed } : {}) };
  }

  function finishMarkRead(workspaceId, marked) {
    if (marked?.ok) {
      if (marked.changed !== false) queueChanged(workspaceId);
      if (typeof onViewing === 'function') onViewing(workspaceId);
      const { changed, ...result } = marked;
      return result;
    }
    return marked;
  }

  function markRead(payload = {}) {
    if (!open()) return disabled();
    if (payload?.viewing === false) {
      if (typeof onViewing === 'function') onViewing(null);
      return { ok: true, viewing: false };
    }
    if (classicCoreBridge?.isAvailable?.()) {
      return classicCoreBridge
        .projectBotMarkRead({ workspaceId: payload.workspaceId })
        .then(marked => finishMarkRead(payload.workspaceId, marked));
    }
    return finishMarkRead(payload.workspaceId, directory.markRead(payload.workspaceId));
  }

  function search(payload = {}) {
    if (!open()) return disabled();
    if (classicCoreBridge?.isAvailable?.()) {
      const query = typeof payload?.query === 'string' ? payload.query : '';
      return classicCoreBridge.projectBotSearch({ query }).then(
        res => ({ ok: true, items: Array.isArray(res?.items) ? res.items : [], hits: Array.isArray(res?.hits) ? res.hits : [] }),
        () => ({ ok: false, code: 'SEARCH_UNAVAILABLE' }),
      );
    }
    const snapshot = typeof directory?.query === 'function' ? directory.query(payload.query) : null;
    const items = snapshot?.items ?? (typeof directory?.search === 'function' ? directory.search(payload.query) : []);
    let hits = [];
    if (searchIndex && typeof readSearchCorpus === 'function') {
      try {
        const token = typeof corpusStamp === 'function' ? String(corpusStamp(snapshot?.catalog) ?? '') : null;
        if (token === null || token !== corpusToken) {
          searchIndex.sync(collectConversationSearchDocuments(readSearchCorpus(snapshot?.catalog) || {}));
          if (token !== null) corpusToken = token;
        }
        hits = searchIndex.search(typeof payload?.query === 'string' ? payload.query : '');
      } catch {
        return { ok: false, code: 'SEARCH_UNAVAILABLE' };
      }
    }
    return { ok: true, items, hits };
  }

  function listHistory(payload = {}) {
    if (!open()) return disabled();
    if (classicCoreBridge?.isAvailable?.()) {
      return classicCoreBridge.projectBotListHistory(payload || {});
    }
    if (!conversationStore || typeof conversationStore.listConversations !== 'function') {
      return { ok: false, code: 'CONVERSATION_REQUIRED' };
    }
    const unscoped = payload?.unscoped === true;
    let folder = typeof payload?.workspacePath === 'string' ? payload.workspacePath : '';
    if (!unscoped && !folder && payload?.workspaceId && typeof directory?.get === 'function') {
      const got = directory.get(payload.workspaceId);
      if (got?.ok && typeof got.path === 'string') folder = got.path;
    }
    if (!unscoped && !folder) return { ok: true, history: [], goals: [] };
    let conversations = [];
    try {
      conversations = conversationStore.listConversations() || [];
    } catch (error) {
      return { ok: false, code: 'CONVERSATION_REQUIRED', message: error?.message || 'list failed' };
    }
    const history = projectHistory(conversations, { workspacePath: unscoped ? null : folder });
    let goals = [];
    if (!unscoped && typeof goalPlanStore?.listPlans === 'function') {
      try {
        const plans = goalPlanStore.listPlans();
        goals = projectClassicGoals(Array.isArray(plans) ? plans : [], {
          workspacePath: folder,
          conversationIds: history.map((item) => item.id),
        });
      } catch {
        goals = [];
      }
    }
    return { ok: true, history, goals };
  }

  function continueHistory(payload = {}) {
    if (!open()) return disabled();
    const conversationId = typeof payload?.conversationId === 'string' ? payload.conversationId.trim() : '';
    const workspaceId = typeof payload?.workspaceId === 'string' ? payload.workspaceId.trim() : '';
    if (!conversationId || !workspaceId) return { ok: false, code: 'INVALID_INPUT' };
    if (classicCoreBridge?.isAvailable?.()) {
      return classicCoreBridge.projectBotContinueHistory(payload).then(res => {
        if (res?.ok) {
          if (!rustBotHostActive() && typeof wake === 'function') {
            try { wake(workspaceId); } catch { /* 唤醒失败不回滚已经入队的输入 */ }
          }
          queueConversation(workspaceId);
          queueChanged(workspaceId);
        }
        return res;
      });
    }
    if (!conversationStore
      || typeof conversationStore.getConversation !== 'function'
      || typeof conversationStore.getPersistedConversationHistory !== 'function'
      || typeof conversationStore.captureInheritedBackground !== 'function') {
      return { ok: false, code: 'CONVERSATION_REQUIRED' };
    }
    const meta = conversationStore.getConversation(conversationId);
    if (!meta) return { ok: false, code: 'NOT_FOUND' };
    if (typeof meta.role === 'string' && meta.role.trim()) return { ok: false, code: 'NOT_HISTORY' };
    if (meta.status === 'archived') return { ok: false, code: 'ARCHIVED' };
    const history = conversationStore.getPersistedConversationHistory(conversationId);
    if (!history) return { ok: false, code: 'NOT_FOUND' };
    const capturedAt = typeof now === 'function' ? now() : new Date().toISOString();
    let captured = null;
    try {
      captured = conversationStore.captureInheritedBackground(conversationId, {
        expectedRevision: history.contentRevision,
        runtimeState: {
          conversationId,
          contentRevision: history.contentRevision,
          status: 'idle',
        },
        capturedAt,
      });
    } catch (error) {
      return { ok: false, code: error?.code || 'SNAPSHOT_FAILED', message: error?.message || 'snapshot failed' };
    }
    if (!captured?.snapshotId) return { ok: false, code: 'SNAPSHOT_FAILED' };
    if (captured.snapshot?.requiresMissingConfirmation === true && payload.confirmMissing !== true) {
      return {
        ok: false,
        code: 'BACKGROUND_CONFIRMATION_REQUIRED',
        snapshot: { snapshotId: captured.snapshotId },
      };
    }
    const title = typeof meta.title === 'string' && meta.title.trim() ? meta.title.trim() : '这段对话';
    const text = typeof payload.text === 'string' && payload.text.trim() ? payload.text.trim() : `继续：${title}`;
    const inputId = typeof payload.inputId === 'string' && payload.inputId.trim() ? payload.inputId.trim() : randomUUID();
    try {
      const input = inputQueue.submitInput({
        workspaceId,
        inputId,
        surface: 'desktop',
        text,
        historyRef: conversationId,
        historySnapshotId: captured.snapshotId,
        ...(captured.snapshot?.requiresMissingConfirmation === true ? { historyConfirmed: true } : {}),
      });
      if (typeof wake === 'function') {
        try { wake(workspaceId); } catch { /* 唤醒失败不回滚已经入队的输入 */ }
      }
      queueConversation(workspaceId);
      queueChanged(workspaceId);
      return { ok: true, input, snapshot: { snapshotId: captured.snapshotId } };
    } catch (error) {
      return { ok: false, code: 'INVALID_INPUT', message: error?.message || 'invalid input' };
    }
  }

  async function startFamiliarize(payload = {}) {
    if (!open()) return disabled();
    if (rustBotHostActive()) {
      return classicCoreBridge.projectBotStartFamiliarize({ workspaceId: payload.workspaceId });
    }
    if (typeof lifecycle?.startFamiliarize !== 'function') return { ok: false, code: 'FAMILIARIZE_UNAVAILABLE' };
    const result = await lifecycle.startFamiliarize(payload.workspaceId);
    if (result?.ok) {
      queueChanged(payload.workspaceId);
      queueConversation(payload.workspaceId);
    }
    return result;
  }

  async function confirmResult(payload = {}) {
    if (!open()) return disabled();
    if (rustBotHostActive()) {
      return classicCoreBridge.projectBotConfirmResult(payload);
    }
    const session = sessions?.get?.({ sessionId: payload.sessionId });
    if (!payload.workspaceId || session?.workspaceId !== payload.workspaceId) return { ok: false, code: 'NOT_FOUND' };
    if (payload.stage && !['manual_completion', 'result_acceptance'].includes(payload.stage)) return { ok: false, code: 'INVALID_INPUT' };
    const result = payload.stage === 'manual_completion'
      ? await sessions.confirmCompletion({ sessionId: payload.sessionId, reviewToken: payload.reviewToken })
      : await sessions.confirmResult(payload.sessionId);
    queueChanged(payload.workspaceId); queueConversation(payload.workspaceId);
    if (!result?.ok) return { ok: false, code: result?.error || 'NOT_CONFIRMABLE' };
    return result;
  }

  async function acceptReadme(payload = {}) {
    if (!open()) return disabled();
    if (rustBotHostActive()) {
      return classicCoreBridge.projectBotAcceptReadme({ workspaceId: payload.workspaceId });
    }
    if (!directory.get(payload.workspaceId)?.ok) return { ok: false, code: 'NOT_FOUND' };
    const result = await lifecycle.acceptReadme(payload.workspaceId);
    if (result?.ok) { queueChanged(payload.workspaceId); queueConversation(payload.workspaceId); }
    return result;
  }

  async function retry(payload = {}) {
    if (!open()) return disabled();
    if (rustBotHostActive()) {
      if (typeof payload.workspaceId !== 'string' || !payload.workspaceId || (!payload.turnId && payload.delivery !== true)) {
        return { ok: false, code: 'NOT_FOUND' };
      }
      const key = payload.delivery === true ? JSON.stringify([payload.workspaceId, 'delivery', payload.matterId]) : JSON.stringify([payload.workspaceId, 'turn', payload.turnId]);
      if (retrying.has(key)) return retrying.get(key);
      const promise = Promise.resolve().then(() => classicCoreBridge.projectBotRetry(payload)).finally(() => retrying.delete(key));
      retrying.set(key, promise);
      return promise;
    }
    if (!directory.get(payload.workspaceId)?.ok || !payload.turnId) return { ok: false, code: 'NOT_FOUND' };
    if (typeof retryTurn !== 'function') return { ok: false, code: 'RETRY_UNAVAILABLE' };
    const key = `${payload.workspaceId}:${payload.turnId}`;
    if (retrying.has(key)) return retrying.get(key);
    const promise = Promise.resolve().then(() => retryTurn(payload)).finally(() => retrying.delete(key));
    retrying.set(key, promise);
    const result = await promise;
    if (result?.ok) { queueChanged(payload.workspaceId); queueConversation(payload.workspaceId); }
    return result;
  }

  function readEvidenceLocal(payload = {}) {
    if (Array.isArray(payload.evidenceRefs)) {
      if (payload.evidenceRef !== undefined || payload.evidenceRefs.length > 100
        || !payload.evidenceRefs.every(evidenceRefAllowed)) return { ok: false, code: 'INVALID_REF' };
      const refs = [...new Set(payload.evidenceRefs.map(ref => ref.trim()))];
      try {
        return { ok: true, items: refs.map(evidenceRef => readEvidenceBody?.(evidenceRef, { metadataOnly: true, ...(payload.context !== undefined ? { context: payload.context } : {}) })?.source ?? { evidenceRef }) };
      } catch { return { ok: false, code: 'READ_FAILED' }; }
    }
    const evidenceRef = typeof payload?.evidenceRef === 'string' ? payload.evidenceRef.trim() : '';
    if (!evidenceRefAllowed(evidenceRef)) return { ok: false, code: 'INVALID_REF' };
    if (typeof readEvidenceBody !== 'function') return { ok: false, evidenceRef, availability: 'unavailable', code: 'READ_FAILED' };
    try {
      const body = readEvidenceBody(evidenceRef, payload.context !== undefined ? { context: payload.context } : undefined);
      if (!body) return { ok: false, evidenceRef, availability: 'not_found', code: 'NOT_FOUND' };
      return { ...presentEvidence({ ...body, evidenceRef }), ...(payload.context !== undefined ? {
        deliveryStatus: body.deliveryStatus ?? 'unavailable', ...(body.deliveries ? { deliveries: body.deliveries } : {}),
        ...(body.code ? { code: body.code } : {}),
      } : {}) };
    } catch { return { ok: false, evidenceRef, availability: 'unavailable', code: 'READ_FAILED' }; }
  }

  function readEvidence(payload = {}) {
    if (!open()) return disabled();
    if (classicCoreBridge?.isAvailable?.()) {
      return classicCoreBridge
        .projectBotReadEvidence(payload)
        .then(res => (res?.code === 'INTERACTIVE_EVIDENCE_HOST_REQUIRED' ? readEvidenceLocal(payload) : res));
    }
    return readEvidenceLocal(payload);
  }

  async function takeoverHost(payload = {}) {
    if (!open()) return disabled();
    if (typeof payload.workspaceId !== 'string' || !payload.workspaceId.trim()) return { ok: false, code: 'INVALID_INPUT' };
    if (rustBotHostActive()) {
      return classicCoreBridge.projectBotTakeoverHost({ workspaceId: payload.workspaceId });
    }
    const got = directory?.get?.(payload.workspaceId);
    if (!got?.ok) return { ok: false, code: 'NOT_FOUND' };
    if (typeof requestTakeover !== 'function') return { ok: false, code: 'HOST_UNAVAILABLE' };
    const result = await requestTakeover(payload.workspaceId);
    if (result?.reason === 'invalid') return { ok: false, code: 'INVALID_INPUT' };
    queueChanged(payload.workspaceId);
    return { ok: true, requested: result?.requested === true, ...(result?.reason === 'self' ? { alreadyHost: true } : {}) };
  }

  async function controlRecovery(payload = {}) {
    if (!open()) return disabled();
    if (rustBotHostActive()) {
      if (typeof payload?.workspaceId !== 'string' || !payload.workspaceId.trim()) return { ok: false, code: 'NOT_FOUND' };
      return classicCoreBridge.projectBotRecovery(payload);
    }
    if (typeof payload?.workspaceId !== 'string' || !directory?.get?.(payload.workspaceId)?.ok) return { ok: false, code: 'NOT_FOUND' };
    return recoveryControl?.execute(payload) ?? { ok: false, code: 'RECOVERY_UNAVAILABLE' };
  }

  function globalBotRpc(method, payload) {
    if (!classicCoreBridge?.isAvailable?.()) return { ok: false, code: 'RUNTIME_UNAVAILABLE' };
    return classicCoreBridge[method](payload);
  }

  return {
    newConversation: payload => {
      if (!open()) return disabled();
      if (!rustBotHostActive()) return { ok: false, code: 'RUNTIME_UNAVAILABLE' };
      return globalBotRpc('projectBotNewConversation', payload);
    },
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
    persistentWorkspaceRequest: ({ method, params } = {}) => classicCoreBridge?.isAvailable?.()
      ? classicCoreBridge.persistentWorkspaceRequest(method, params) : { ok: false, code: 'RUNTIME_UNAVAILABLE' },
    botTeamsGet: () => globalBotRpc('botTeamsGet'),
    botTeamsUpdate: payload => globalBotRpc('botTeamsUpdate', payload),
    diagnostics: (...args) => typeof diagnostics === 'function' ? diagnostics(...args) : { ok: false, code: 'DIAGNOSTICS_UNAVAILABLE' },
    takeoverHost,
    controlRecovery,
    dispose: () => expiry.dispose(),
    list,
    listAttention,
    get,
    readAccessPolicy: accessPolicy.read,
    updateAccessPolicy: accessPolicy.update,
    readAvatar,
    create,
    updateProfile,
    rebindFolder,
    deleteBot,
    submitInput,
    readInputDraft: payload => draftRequest(payload, 'read'),
    writeInputDraft: payload => draftRequest(payload, 'write'),
    readConversation,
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
