/**
 * Test/seed-only JSON/JSONL fixture helpers for desktop verification scripts.
 * Production ownership lives in Rust (`peer-store`, `peer-project-agent`, `peer-core-rpc`).
 * No SQLite, no fs.watch, no retired TS packages.
 */
import { createHash, randomUUID } from 'node:crypto';
import {
  appendFileSync,
  existsSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  renameSync,
  rmSync,
  statSync,
  writeFileSync,
} from 'node:fs';
import path from 'node:path';
import {
  generateAvatar,
  encodeResourceFeedbackTransport,
  normalizeInteractiveUserArtifact,
  normalizeProjectInputRuntimeOverride,
  normalizeResourceFeedbackList,
  restoreResourceFeedbackTransport,
} from '@peer-agent/protocol';

const WORKSPACE_ID_RE = /^[A-Za-z0-9][A-Za-z0-9_.:-]{0,127}$/;
const SURFACES = new Set(['desktop', 'quick_chat', 'tui', 'remote']);
const DRAFT_SURFACES = new Set(['desktop', 'quick_chat', 'tui']);

function atomicWriteJson(filePath, value) {
  mkdirSync(path.dirname(filePath), { recursive: true });
  const tmp = `${filePath}.${process.pid}.${randomUUID()}.tmp`;
  try {
    writeFileSync(tmp, `${JSON.stringify(value, null, 2)}\n`, 'utf8');
    renameSync(tmp, filePath);
  } finally {
    if (existsSync(tmp)) rmSync(tmp, { force: true });
  }
}

function readJsonl(filePath) {
  if (!existsSync(filePath)) return [];
  const raw = readFileSync(filePath, 'utf8');
  if (!raw.trim()) return [];
  const rows = [];
  for (const line of raw.split('\n')) {
    const trimmed = line.trim();
    if (!trimmed) continue;
    try {
      rows.push(JSON.parse(trimmed));
    } catch {
      // Ignore malformed trailing lines in test fixtures.
    }
  }
  return rows;
}

function writeJsonl(filePath, rows) {
  mkdirSync(path.dirname(filePath), { recursive: true });
  const tmp = `${filePath}.${process.pid}.${randomUUID()}.tmp`;
  const body = rows.map((row) => `${JSON.stringify(row)}\n`).join('');
  try {
    writeFileSync(tmp, body, 'utf8');
    renameSync(tmp, filePath);
  } finally {
    if (existsSync(tmp)) rmSync(tmp, { force: true });
  }
}

function previewText(content) {
  if (typeof content !== 'string') return '';
  return content.replace(/\s+/g, ' ').trim().slice(0, 140);
}

// ---------------------------------------------------------------------------
// Conversations (JSONL format shared with Rust peer-store)
// ---------------------------------------------------------------------------

export function createFixtureConversationStore({ storeDir, now = () => new Date().toISOString() }) {
  const indexFile = path.join(storeDir, 'index.jsonl');
  const messageFile = (id) => path.join(storeDir, `${id}.jsonl`);

  function loadIndex() {
    const byId = new Map();
    for (const row of readJsonl(indexFile)) {
      if (row && typeof row.id === 'string' && row.id) byId.set(row.id, row);
    }
    return byId;
  }

  function saveIndex(byId) {
    writeJsonl(indexFile, Array.from(byId.values()));
  }

  function createConversation(options = {}) {
    mkdirSync(storeDir, { recursive: true });
    const id = typeof options.id === 'string' && options.id.trim() ? options.id.trim() : randomUUID();
    const createdAt = typeof options.createdAt === 'string' ? options.createdAt : now();
    const updatedAt = typeof options.updatedAt === 'string' ? options.updatedAt : createdAt;
    const meta = {
      id,
      title: typeof options.title === 'string' && options.title.trim() ? options.title.trim() : 'New Conversation',
      mode: typeof options.mode === 'string' && options.mode.trim() ? options.mode.trim() : 'chat',
      ...(typeof options.role === 'string' && options.role.trim() && options.role.trim() !== 'default'
        ? { role: options.role.trim() }
        : {}),
      workspaceId: typeof options.workspaceId === 'string' && options.workspaceId.trim() ? options.workspaceId.trim() : null,
      workspacePath: typeof options.workspacePath === 'string' && options.workspacePath.trim() ? options.workspacePath.trim() : null,
      parentConversationId: typeof options.parentConversationId === 'string' && options.parentConversationId.trim()
        ? options.parentConversationId.trim()
        : null,
      createdAt,
      updatedAt,
      messageCount: 0,
      contentRevision: 0,
      preview: {
        lastMessageText: '',
        lastMessageRole: null,
        lastMessageAt: null,
        contentRevision: 0,
      },
    };
    if (options.delegation && typeof options.delegation === 'object') {
      meta.delegation = options.delegation;
    }
    if (typeof options.backgroundSnapshotId === 'string' && options.backgroundSnapshotId.trim()) {
      meta.backgroundSnapshotId = options.backgroundSnapshotId.trim();
    }
    const index = loadIndex();
    index.set(id, meta);
    saveIndex(index);
    if (!existsSync(messageFile(id))) writeFileSync(messageFile(id), '', 'utf8');
    return { ...meta, messages: [] };
  }

  function createChildConversation(input = {}) {
    const parentConversationId = typeof input.parentConversationId === 'string' ? input.parentConversationId.trim() : '';
    if (!parentConversationId) throw Object.assign(new Error('CHILD_PARENT_MISSING'), { code: 'CHILD_PARENT_MISSING' });
    const index = loadIndex();
    const parent = index.get(parentConversationId);
    if (!parent) throw Object.assign(new Error('CHILD_PARENT_MISSING'), { code: 'CHILD_PARENT_MISSING' });
    return createConversation({
      title: typeof input.title === 'string' ? input.title : '',
      mode: input.mode || 'chat',
      role: input.role || 'work_session',
      workspaceId: input.workspaceId ?? parent.workspaceId ?? null,
      workspacePath: input.workspacePath ?? parent.workspacePath ?? null,
      parentConversationId,
      delegation: input.delegation,
      backgroundSnapshotId: input.backgroundSnapshotId,
    });
  }

  function getPersistedConversationHistory(conversationId) {
    const index = loadIndex();
    const meta = index.get(conversationId) ?? null;
    const messages = readJsonl(messageFile(conversationId));
    return {
      conversationId,
      messages,
      totalCount: messages.length,
      truncated: false,
      contentRevision: meta?.contentRevision ?? messages.length,
    };
  }

  function getConversation(conversationId) {
    const index = loadIndex();
    const meta = index.get(conversationId);
    if (!meta) return null;
    const messages = readJsonl(messageFile(conversationId));
    return { ...meta, messages };
  }

  function listConversations({ roles, workspaceId } = {}) {
    const index = loadIndex();
    const requestedRoles = Array.isArray(roles) && roles.length ? new Set(roles) : null;
    return Array.from(index.values())
      .filter((meta) => (!requestedRoles || requestedRoles.has(meta.role || 'default')))
      .filter((meta) => (!workspaceId || meta.workspaceId === workspaceId))
      .sort((a, b) => String(b.updatedAt || '').localeCompare(String(a.updatedAt || '')));
  }

  function appendMessage(conversationId, message) {
    const index = loadIndex();
    const meta = index.get(conversationId);
    if (!meta) throw new Error(`Conversation not found: ${conversationId}`);
    const createdAt = typeof message?.createdAt === 'string'
      ? message.createdAt
      : (typeof message?.timestamp === 'number' ? new Date(message.timestamp).toISOString() : now());
    const row = {
      ...message,
      id: typeof message?.id === 'string' && message.id.trim() ? message.id.trim() : randomUUID(),
      role: typeof message?.role === 'string' ? message.role : 'user',
      content: typeof message?.content === 'string' ? message.content : '',
      createdAt,
    };
    mkdirSync(storeDir, { recursive: true });
    appendFileSync(messageFile(conversationId), `${JSON.stringify(row)}\n`, 'utf8');
    const messages = readJsonl(messageFile(conversationId));
    meta.messageCount = messages.length;
    meta.contentRevision = (meta.contentRevision || 0) + 1;
    meta.updatedAt = createdAt;
    meta.preview = {
      lastMessageText: previewText(row.content),
      lastMessageRole: row.role,
      lastMessageAt: createdAt,
      contentRevision: meta.contentRevision,
    };
    index.set(conversationId, meta);
    saveIndex(index);
    return row;
  }

  function readInteractionPage(conversationId, { limit = 200 } = {}) {
    const { messages } = getPersistedConversationHistory(conversationId);
    const slice = messages.slice(-limit);
    return {
      conversationId,
      items: slice,
      messages: slice,
      hasMore: messages.length > slice.length,
      totalCount: messages.length,
    };
  }

  function updateTitle(conversationId, title) {
    const index = loadIndex();
    const meta = index.get(conversationId);
    if (!meta) return null;
    meta.title = String(title || '').trim() || meta.title;
    meta.updatedAt = now();
    index.set(conversationId, meta);
    saveIndex(index);
    return meta;
  }

  function updateMode(conversationId, mode) {
    const index = loadIndex();
    const meta = index.get(conversationId);
    if (!meta) return null;
    meta.mode = String(mode || '').trim() || meta.mode;
    meta.updatedAt = now();
    index.set(conversationId, meta);
    saveIndex(index);
    return meta;
  }

  function replaceMessages(conversationId, rows) {
    const index = loadIndex();
    const meta = index.get(conversationId);
    if (!meta) throw new Error(`Conversation not found: ${conversationId}`);
    const list = Array.isArray(rows) ? rows : [];
    writeJsonl(messageFile(conversationId), list);
    const last = list.at(-1) ?? null;
    meta.messageCount = list.length;
    meta.contentRevision = (meta.contentRevision || 0) + 1;
    meta.updatedAt = last?.createdAt ?? now();
    meta.preview = {
      lastMessageText: previewText(last?.content),
      lastMessageRole: last?.role ?? null,
      lastMessageAt: last?.createdAt ?? null,
      contentRevision: meta.contentRevision,
    };
    index.set(conversationId, meta);
    saveIndex(index);
    return list;
  }

  return {
    createConversation,
    createChildConversation,
    getConversation,
    getPersistedConversationHistory,
    listConversations,
    appendMessage,
    replaceMessages,
    readInteractionPage,
    updateTitle,
    updateMode,
  };
}

// ---------------------------------------------------------------------------
// Bot Profiles / Lifecycle / Directory (projects/<workspaceId>/profile.json)
// ---------------------------------------------------------------------------

export function createFixtureBotProfileStore({ rootDir, now = () => new Date().toISOString() }) {
  const projectsDir = path.join(rootDir, 'projects');
  const fileFor = (workspaceId) => path.join(projectsDir, workspaceId, 'profile.json');

  function read(workspaceId) {
    if (!WORKSPACE_ID_RE.test(workspaceId || '')) return null;
    const target = fileFor(workspaceId);
    if (!existsSync(target)) return null;
    try {
      const parsed = JSON.parse(readFileSync(target, 'utf8'));
      return parsed && parsed.workspaceId === workspaceId ? parsed : null;
    } catch {
      return null;
    }
  }

  function create({ workspaceId, displayName, agentConversationId, kind, managed = true, status = 'active' }) {
    if (!WORKSPACE_ID_RE.test(workspaceId || '')) return { ok: false, code: 'INVALID_WORKSPACE_ID' };
    const existing = read(workspaceId);
    if (existing) return { ok: true, profile: existing };
    const createdAt = now();
    const avatar = generateAvatar(workspaceId);
    const profile = {
      schemaVersion: 1,
      workspaceId,
      displayName: String(displayName || workspaceId).trim().slice(0, 40) || workspaceId,
      avatar,
      avatarSalt: '',
      managed: managed === true,
      agentConversationId: agentConversationId || randomUUID(),
      proactivity: 'inherit',
      autoHandoffOnPolicyAccept: false,
      modelPolicy: null,
      status,
      readmeOffer: null,
      familiarize: null,
      unknownOutcomePolicy: null,
      createdAt,
      updatedAt: createdAt,
      ...(kind ? { kind } : {}),
    };
    atomicWriteJson(fileFor(workspaceId), profile);
    return { ok: true, profile };
  }

  function list() {
    if (!existsSync(projectsDir)) return [];
    const profiles = [];
    for (const entry of readdirSync(projectsDir, { withFileTypes: true })) {
      if (!entry.isDirectory()) continue;
      const profile = read(entry.name);
      if (profile) profiles.push(profile);
    }
    return profiles;
  }

  return { read, create, list };
}

export function createFixtureBotLifecycle({ rootDir, registry, conversationStore, now = () => new Date().toISOString() }) {
  const profiles = createFixtureBotProfileStore({ rootDir, now });

  function ensureBot(workspaceId) {
    const project = registry?.get?.(workspaceId);
    const existing = profiles.read(workspaceId);
    if (existing) return { ok: true, profile: existing, created: false };
    const displayName = project?.path ? path.basename(project.path) : workspaceId;
    const conv = conversationStore.createConversation({
      role: 'project_agent',
      workspaceId,
      workspacePath: project?.path ?? null,
      title: displayName,
    });
    const created = profiles.create({
      workspaceId,
      displayName,
      agentConversationId: conv.id,
    });
    return { ...created, created: true };
  }

  return { ensureBot };
}

export function createFixtureBotDirectory({ rootDir, registry, readMessages = () => [] }) {
  const profiles = createFixtureBotProfileStore({ rootDir });

  function list() {
    return profiles
      .list()
      .filter((profile) => profile.status !== 'deleted')
      .map((profile) => {
        const project = registry?.get?.(profile.workspaceId) ?? null;
        const messages = readMessages(profile.agentConversationId) || [];
        const last = messages.at(-1) ?? null;
        return {
          ...profile,
          workspacePath: project?.path ?? null,
          lastMessageAt: last?.createdAt ?? profile.updatedAt,
          messageCount: messages.length,
        };
      });
  }

  return { list };
}

// ---------------------------------------------------------------------------
// Legacy Goal Plan fixture store (for upgrade / history recovery tests only)
// ---------------------------------------------------------------------------

export function createFixtureGoalPlanStore({ storeDir, now = () => new Date().toISOString() }) {
  const indexFile = path.join(storeDir, 'index.jsonl');
  const planFile = (planId) => path.join(storeDir, `${planId}.json`);

  function readPlan(planId) {
    const file = planFile(planId);
    if (!existsSync(file)) return null;
    try {
      return JSON.parse(readFileSync(file, 'utf8'));
    } catch {
      return null;
    }
  }

  function writePlan(plan) {
    mkdirSync(storeDir, { recursive: true });
    atomicWriteJson(planFile(plan.planId), plan);
    const rows = readJsonl(indexFile).filter((row) => row?.planId !== plan.planId);
    rows.push({
      planId: plan.planId,
      conversationId: plan.conversationId ?? null,
      title: plan.title,
      status: plan.status,
      createdAt: plan.createdAt,
      updatedAt: plan.updatedAt,
    });
    writeJsonl(indexFile, rows);
    return plan;
  }

  function createPlan(input = {}) {
    const stamp = now();
    const planId = typeof input.planId === 'string' && input.planId.trim() ? input.planId.trim() : `plan-${randomUUID()}`;
    const plan = {
      schemaVersion: 1,
      planId,
      conversationId: input.conversationId ?? null,
      targetWorkspacePath: input.targetWorkspacePath ?? input.workspacePath ?? null,
      title: input.title ?? 'Fixture Goal',
      goal: input.goal ?? '',
      status: input.status ?? 'draft',
      tasks: Array.isArray(input.tasks) ? input.tasks : [],
      createdAt: input.createdAt ?? stamp,
      updatedAt: input.updatedAt ?? stamp,
      ...(input.delegationOrigin ? { delegationOrigin: input.delegationOrigin } : {}),
      ...(input.runner ? { runner: input.runner } : {}),
      ...(input.isolation ? { isolation: input.isolation } : {}),
      ...(input.handoff ? { handoff: input.handoff } : {}),
    };
    return writePlan(plan);
  }

  function updatePlan(planId, patch = {}) {
    const current = readPlan(planId);
    if (!current) throw new Error(`Goal plan not found: ${planId}`);
    const next = { ...current, ...patch, planId, updatedAt: patch.updatedAt ?? now() };
    return writePlan(next);
  }

  function listPlans() {
    if (!existsSync(storeDir)) return [];
    return readdirSync(storeDir)
      .filter((name) => name.endsWith('.json'))
      .map((name) => {
        try {
          return JSON.parse(readFileSync(path.join(storeDir, name), 'utf8'));
        } catch {
          return null;
        }
      })
      .filter(Boolean);
  }

  function setPlanStatus(planId, status) {
    return updatePlan(planId, { status });
  }

  function setRunnerState(planId, runner) {
    const current = readPlan(planId);
    if (!current) throw new Error(`Goal plan not found: ${planId}`);
    return updatePlan(planId, { runner: { ...(current.runner || {}), ...(runner || {}) } });
  }

  return {
    createPlan,
    getPlan: readPlan,
    updatePlan,
    setPlanStatus,
    setRunnerState,
    getStoreDir: () => storeDir,
    listPlans,
    listPlanDetails: listPlans,
  };
}

// ---------------------------------------------------------------------------
// Approval store + digest + card projection (for UI verification checks)
// ---------------------------------------------------------------------------

function stableStringify(value) {
  if (value === undefined) return 'null';
  if (value === null || typeof value !== 'object') return JSON.stringify(value) ?? 'null';
  if (Array.isArray(value)) return `[${value.map(stableStringify).join(',')}]`;
  return `{${Object.keys(value).sort().map((key) => `${JSON.stringify(key)}:${stableStringify(value[key])}`).join(',')}}`;
}

export function digestFixtureApprovalArgs(args) {
  let encoded = '"unserializable"';
  try {
    encoded = stableStringify(args ?? null);
  } catch {
    // keep sentinel
  }
  return createHash('sha256').update(encoded).digest('hex');
}

export function createFixtureApprovalStore({ rootDir, now = () => new Date().toISOString() }) {
  const fileFor = (workspaceId) =>
    path.join(rootDir, WORKSPACE_ID_RE.test(workspaceId || '') ? workspaceId : '_unscoped', 'approvals.jsonl');

  function append(record) {
    const entry = {
      ...record,
      approvalId: record.approvalId || randomUUID(),
      createdAt: record.createdAt || now(),
      state: record.state || 'open',
    };
    const file = fileFor(entry.workspaceId);
    mkdirSync(path.dirname(file), { recursive: true });
    appendFileSync(file, `${JSON.stringify(entry)}\n`, 'utf8');
    return entry;
  }

  function list(workspaceId = null) {
    const dirs = workspaceId
      ? [WORKSPACE_ID_RE.test(workspaceId) ? workspaceId : '_unscoped']
      : (existsSync(rootDir) ? readdirSync(rootDir) : []);
    const byId = new Map();
    for (const dir of dirs) {
      for (const row of readJsonl(path.join(rootDir, dir, 'approvals.jsonl'))) {
        if (row && typeof row.approvalId === 'string') byId.set(row.approvalId, row);
      }
    }
    return Array.from(byId.values());
  }

  return { append, list };
}

export function projectFixtureCards(workspaceId, facts = {}) {
  const cards = [];
  const baseCard = (fields) => ({
    workspaceId,
    resolved: Boolean(fields.factResolved),
    ...fields,
  });

  for (const approval of Array.isArray(facts.approvals) ? facts.approvals : []) {
    if (!approval?.approvalId || approval.kind === 'image_read_grant') continue;
    const state = approval.state || 'open';
    const closed = ['approved', 'denied', 'expired', 'cancelled'].includes(state);
    const isImage = approval.capabilityId === 'local.image.read';
    const actions = closed
      ? []
      : [
          { id: 'allow', channel: 'project-agent:decide-approval', payload: { approvalId: approval.approvalId, decision: 'approve', duration: 'once' } },
          {
            id: 'allow_task',
            channel: 'project-agent:decide-approval',
            payload: {
              approvalId: approval.approvalId,
              decision: 'approve',
              duration: 'task',
              ...(isImage ? { capabilityId: approval.capabilityId } : {}),
            },
          },
          { id: 'reject', channel: 'project-agent:decide-approval', payload: { approvalId: approval.approvalId, decision: 'reject', duration: 'denied' } },
        ];
    cards.push(
      baseCard({
        cardId: `card:approval:${approval.approvalId}`,
        kind: 'approval',
        content: isImage && approval.imageReadScope?.path
          ? approval.imageReadScope.path
          : (approval.summary || approval.capabilityId || '需要你批准'),
        factResolved: closed,
        factState: closed ? state : '',
        actions,
        refs: {
          approvalId: approval.approvalId,
          ...(approval.capabilityId ? { capabilityId: approval.capabilityId } : {}),
          ...(approval.imageReadScope ? { imageReadScope: approval.imageReadScope } : {}),
        },
      }),
    );
  }

  for (const confirmation of Array.isArray(facts.confirmations) ? facts.confirmations : []) {
    if (!confirmation?.sessionId || confirmation.needsConfirm === false) continue;
    const cardId = `card:confirm_result:${confirmation.sessionId}`;
    const accepted = confirmation.accepted === true;
    cards.push(
      baseCard({
        cardId,
        kind: 'confirm_result',
        content: confirmation.summary || '需要你确认结果',
        factResolved: accepted,
        factState: accepted ? 'accepted' : '',
        actions: accepted
          ? []
          : [{ id: 'confirm', channel: 'project-agent:confirm-result', payload: { sessionId: confirmation.sessionId, cardId, acceptedBy: 'user' } }],
        refs: { sessionId: confirmation.sessionId },
      }),
    );
  }

  for (const review of Array.isArray(facts.completionReviews) ? facts.completionReviews : []) {
    if (!review?.reviewToken || !review.report || !review.criteria?.length) continue;
    cards.push(
      baseCard({
        cardId: `card:completion_review:${review.sessionId}:${review.reviewToken}`,
        kind: 'completion_review',
        content: review.title || '核对报告',
        completionReview: review,
        factResolved: false,
        factState: '',
        refs: { sessionId: review.sessionId },
        actions: [
          {
            id: review.confirmed ? 'retry_completion' : 'confirm_completion',
            channel: 'project-agent:confirm-result',
            payload: { sessionId: review.sessionId, stage: 'manual_completion', reviewToken: review.reviewToken },
          },
        ],
      }),
    );
  }

  return cards;
}

// ---------------------------------------------------------------------------
// Input Draft Store + Input Queue + Evidence helpers (for interactive-workspace & image-preview tests)
// ---------------------------------------------------------------------------

export function createFixtureInputDraftStore({ rootDir, validateInteractiveFeedback } = {}) {
  function loc(request) {
    if (!WORKSPACE_ID_RE.test(request?.workspaceId || '') || !DRAFT_SURFACES.has(request?.surface)) {
      throw new Error('INVALID_DRAFT');
    }
    const dir = path.join(rootDir, request.workspaceId);
    return { dir, file: path.join(dir, 'input-drafts', `${request.surface}.json`) };
  }

  function loadRaw(file) {
    if (!existsSync(file)) {
      return { schemaVersion: 3, revision: 0, draft: { text: '', quote: null, attachmentIds: [] }, pending: [], uploads: {} };
    }
    return JSON.parse(readFileSync(file, 'utf8'));
  }

  function read(request) {
    try {
      const { dir, file } = loc(request);
      const saved = loadRaw(file);
      const hydrate = (ids = []) =>
        ids.map((id) => {
          const digest = saved.uploads[id];
          const blob = JSON.parse(readFileSync(path.join(dir, 'input-draft-blobs', `${digest}.json`), 'utf8'));
          return blob;
        });
      const hydrateItem = (item) => {
        const { attachmentIds, ...rest } = item;
        const out = { ...rest, attachments: hydrate(attachmentIds || []) };
        if (item.resourceFeedback) {
          out.resourceFeedback = restoreResourceFeedbackTransport(item.resourceFeedback, out.attachments);
        }
        return out;
      };
      return {
        ok: true,
        snapshot: {
          revision: saved.revision,
          draft: hydrateItem(saved.draft),
          pending: (saved.pending || []).map(hydrateItem),
        },
      };
    } catch (error) {
      return { ok: false, code: error?.message || 'DRAFT_UNAVAILABLE' };
    }
  }

  function write(request) {
    try {
      const { dir, file } = loc(request);
      const current = loadRaw(file);
      const expected = request.revision;
      if (expected !== current.revision) {
        return { ok: false, code: 'DRAFT_CONFLICT', ...read(request) };
      }
      const nextUploads = { ...current.uploads };
      const persistUpload = (upload) => {
        if (!upload?.id) return;
        const encoded = JSON.stringify(upload);
        const digest = createHash('sha256').update(encoded).digest('hex');
        const blobFile = path.join(dir, 'input-draft-blobs', `${digest}.json`);
        if (!existsSync(blobFile)) {
          mkdirSync(path.dirname(blobFile), { recursive: true });
          writeFileSync(blobFile, encoded, 'utf8');
        }
        nextUploads[upload.id] = digest;
      };
      for (const upload of Array.isArray(request.uploads) ? request.uploads : []) {
        persistUpload(upload);
      }
      const sanitizeFeedback = (rows) => {
        if (rows === undefined) return undefined;
        const normalized = normalizeResourceFeedbackList(rows);
        if (!normalized || normalized.some((row) => row.recipient.workspaceId !== request.workspaceId)) {
          throw new Error('INVALID_DRAFT');
        }
        for (const row of normalized) {
          if (row.resource.kind === 'interactive' && validateInteractiveFeedback?.(row, request.workspaceId) !== true) {
            throw new Error('INVALID_DRAFT');
          }
        }
        return normalized.length ? normalized : undefined;
      };
      const cleanItem = (item) => {
        const out = { ...item };
        if (out.resourceFeedback !== undefined) {
          const rf = sanitizeFeedback(out.resourceFeedback);
          if (rf) out.resourceFeedback = rf;
          else delete out.resourceFeedback;
        }
        if (out.runtimeOverride !== undefined) {
          const ro = normalizeProjectInputRuntimeOverride(out.runtimeOverride);
          if (ro) out.runtimeOverride = ro;
          else delete out.runtimeOverride;
        }
        return out;
      };
      const next = {
        schemaVersion: 3,
        revision: current.revision + 1,
        draft: cleanItem(request.draft || { text: '', quote: null, attachmentIds: [] }),
        pending: Array.isArray(request.pending) ? request.pending.map(cleanItem) : [],
        uploads: nextUploads,
      };
      atomicWriteJson(file, next);
      return { ok: true, revision: next.revision };
    } catch (error) {
      return { ok: false, code: error?.message || 'INVALID_DRAFT' };
    }
  }

  return { read, write };
}

export function createFixtureInputQueue({
  rootDir,
  now = () => new Date().toISOString(),
  holdsLease = null,
  resolveConversationId = null,
  hasMessage = null,
  appendMessage = null,
  validateInteractiveFeedback = null,
} = {}) {
  const dirFor = (workspaceId) => path.join(rootDir, workspaceId);
  const queueFile = (workspaceId) => path.join(dirFor(workspaceId), 'input-queue.jsonl');
  const cursorFile = (workspaceId) => path.join(dirFor(workspaceId), 'input-cursor.json');

  function readCursor(workspaceId) {
    const file = cursorFile(workspaceId);
    if (!existsSync(file)) return 0;
    try {
      return Number(JSON.parse(readFileSync(file, 'utf8')).consumed || 0);
    } catch {
      return 0;
    }
  }

  function writeCursor(workspaceId, consumed) {
    atomicWriteJson(cursorFile(workspaceId), { consumed });
  }

  function submitInput(request) {
    const workspaceId = String(request?.workspaceId || '').trim();
    if (!WORKSPACE_ID_RE.test(workspaceId)) throw Object.assign(new Error('INVALID_INPUT'), { code: 'INVALID_INPUT' });
    const surface = SURFACES.has(request?.surface) ? request.surface : 'desktop';
    const inputId = typeof request?.inputId === 'string' && request.inputId.trim() ? request.inputId.trim() : randomUUID();
    const existing = readJsonl(queueFile(workspaceId)).find((row) => row.inputId === inputId);
    if (existing) return existing;

    let resourceFeedback;
    if (Array.isArray(request?.resourceFeedback) && request.resourceFeedback.length) {
      const normalized = normalizeResourceFeedbackList(request.resourceFeedback);
      if (!normalized) throw Object.assign(new Error('INVALID_INPUT'), { code: 'INVALID_INPUT' });
      for (const row of normalized) {
        if (row.resource.kind === 'interactive') {
          try {
            if (validateInteractiveFeedback?.(row, workspaceId) !== true) throw new Error('not admitted');
          } catch (error) {
            if (/INTERACTIVE_FEEDBACK/.test(error?.code ?? '')) throw error;
            throw Object.assign(new Error('INTERACTIVE_FEEDBACK_UNAVAILABLE'), {
              code: 'INTERACTIVE_FEEDBACK_UNAVAILABLE',
              cause: error,
            });
          }
        }
      }
      resourceFeedback = normalized;
    }

    const attachments = [];
    for (const item of Array.isArray(request?.attachments) ? request.attachments : []) {
      if (item && item.kind === 'image' && typeof item.dataUrl === 'string') {
        const match = /^data:image\/([a-z0-9+.-]+);base64,(.+)$/i.exec(item.dataUrl);
        if (match) {
          const ext = match[1].toLowerCase() === 'jpeg' ? 'jpg' : match[1].toLowerCase();
          const bytes = Buffer.from(match[2], 'base64');
          const blobDigest = createHash('sha256').update(bytes).digest('hex');
          const blobDir = path.join(dirFor(workspaceId), 'attachment-blobs');
          mkdirSync(blobDir, { recursive: true });
          const blobPath = path.join(blobDir, `${blobDigest}.${ext}`);
          if (!existsSync(blobPath)) writeFileSync(blobPath, bytes);
          attachments.push({
            id: item.id || randomUUID(),
            name: item.name || `image.${ext}`,
            sourceKind: item.sourceKind || 'user_upload',
            kind: 'image',
            mimeType: item.mimeType || `image/${match[1].toLowerCase()}`,
            size: bytes.length,
            blobDigest,
            ...(item.width ? { width: item.width } : {}),
            ...(item.height ? { height: item.height } : {}),
          });
          continue;
        }
      }
      if (item && typeof item === 'object') attachments.push(item);
    }

    const record = {
      inputId,
      workspaceId,
      surface,
      text: typeof request?.text === 'string' ? request.text : '',
      anchorRefs: Array.isArray(request?.anchorRefs) ? request.anchorRefs : [],
      quoteRefs: Array.isArray(request?.quoteRefs) ? request.quoteRefs : [],
      attachmentRefs: Array.isArray(request?.attachmentRefs) ? request.attachmentRefs : [],
      ...(attachments.length ? { attachments } : {}),
      ...(resourceFeedback ? { resourceFeedback } : {}),
      ...(request?.answerTo ? { answerTo: request.answerTo } : {}),
      createdAt: request?.createdAt || now(),
    };
    const file = queueFile(workspaceId);
    mkdirSync(path.dirname(file), { recursive: true });
    appendFileSync(file, `${JSON.stringify(record)}\n`, 'utf8');
    return record;
  }

  function consume(workspaceId) {
    if (holdsLease && !holdsLease(workspaceId)) return [];
    const rows = readJsonl(queueFile(workspaceId));
    const cursor = readCursor(workspaceId);
    const pending = rows.slice(cursor);
    const committed = [];
    const conversationId = resolveConversationId?.(workspaceId);
    for (const item of pending) {
      const msgId = `input-${item.inputId}`;
      if (conversationId && appendMessage && !hasMessage?.(conversationId, msgId)) {
        const transport = encodeResourceFeedbackTransport(item.resourceFeedback, item.attachments || []);
        appendMessage(conversationId, {
          id: msgId,
          role: 'user',
          kind: 'user_input',
          content: item.text,
          createdAt: item.createdAt,
          ...(item.quoteRefs?.length ? { quoteRefs: item.quoteRefs } : {}),
          ...transport,
        });
      }
      committed.push(item);
    }
    writeCursor(workspaceId, rows.length);
    return committed;
  }

  function diagnosticSnapshot(workspaceId) {
    const rows = readJsonl(queueFile(workspaceId));
    const consumed = readCursor(workspaceId);
    return {
      total: rows.length,
      consumed,
      pending: Math.max(0, rows.length - consumed),
      inputs: rows,
    };
  }

  function readInputImage({ workspaceId, blobDigest }) {
    if (!WORKSPACE_ID_RE.test(workspaceId || '') || !/^[a-f0-9]{64}$/.test(blobDigest || '')) {
      return { ok: false, code: 'INVALID_IMAGE_DIGEST' };
    }
    const blobDir = path.join(dirFor(workspaceId), 'attachment-blobs');
    for (const [ext, mime] of [
      ['png', 'image/png'],
      ['jpg', 'image/jpeg'],
      ['webp', 'image/webp'],
      ['gif', 'image/gif'],
    ]) {
      const target = path.join(blobDir, `${blobDigest}.${ext}`);
      if (existsSync(target)) {
        const bytes = readFileSync(target);
        return {
          ok: true,
          mimeType: mime,
          size: bytes.length,
          dataUrl: `data:${mime};base64,${bytes.toString('base64')}`,
        };
      }
    }
    return { ok: false, code: 'IMAGE_NOT_FOUND' };
  }

  return { submitInput, consume, diagnosticSnapshot, readInputImage };
}

// ---------------------------------------------------------------------------
// Evidence projection & reader (for interactive-workspace test fixture)
// ---------------------------------------------------------------------------

export function createFixtureEvidenceDeliveryProjection({ getConversationId, getPlan, getSession }) {
  return (record, context) => {
    if (!context?.workspaceId) return { deliveryStatus: 'unavailable', deliveries: [] };
    const workspaceId = context.workspaceId;
    const botConversationId = getConversationId(workspaceId);
    const plan = record.planId ? getPlan(record.planId) : null;
    const origin = plan?.delegationOrigin;
    const session = origin?.sessionId ? getSession(origin.sessionId) : null;
    if (record.planId && (!origin || origin.workspaceId !== workspaceId || session?.workspaceId !== workspaceId)) {
      return { deliveryStatus: 'unavailable', deliveries: [] };
    }
    const deliveries = [];
    const seen = new Set();
    for (const artifact of Array.isArray(record.userArtifacts) ? record.userArtifacts : []) {
      if (artifact?.kind === 'interactive') {
        const value = normalizeInteractiveUserArtifact(artifact);
        if (
          !value ||
          seen.has(value.ref) ||
          value.reference.owner.workspaceId !== workspaceId ||
          value.reference.owner.conversationId !== botConversationId
        ) {
          continue;
        }
        seen.add(value.ref);
        deliveries.push({
          evidenceRef: record.evidenceRef,
          artifactRef: value.ref,
          kind: 'interactive',
          label: value.label,
          interactiveReference: value.reference,
          specHash: value.specHash,
        });
      }
    }
    return { deliveryStatus: 'available', deliveries };
  };
}

export function createFixtureEvidenceReader({ resolveScopedRecord, findRecords, projectDeliveries }) {
  return (request) => {
    const ref = typeof request?.evidenceRef === 'string' ? request.evidenceRef.trim() : '';
    const context = request?.context ?? (request?.workspaceId ? { workspaceId: request.workspaceId, ...(request?.task ? { task: request.task } : {}) } : undefined);
    let resolved;
    if (resolveScopedRecord) {
      try {
        resolved = resolveScopedRecord(ref, context);
      } catch (error) {
        return {
          ok: false,
          code: error?.code === 'interactive_scope_denied' ? 'SCOPE_DENIED' : 'READ_FAILED',
          availability: 'unavailable',
          deliveryStatus: error?.code === 'interactive_scope_denied' ? 'scope_denied' : 'unavailable',
        };
      }
    }
    const record = resolved?.record ?? findRecords?.([ref], context)?.[0] ?? null;
    if (!record) return { ok: false, code: 'EVIDENCE_NOT_FOUND', availability: 'not_found', deliveryStatus: 'unavailable' };
    if (resolved?.body?.interactiveAvailability === 'origin_only') {
      return {
        ok: true,
        evidenceRef: record.evidenceRef || ref,
        kind: resolved.body.kind || 'interactive',
        summary: resolved.body.text || '',
        truncated: false,
        availability: 'available',
        deliveryStatus: 'unavailable',
        deliveries: [],
        ...resolved.body,
      };
    }
    const projected = projectDeliveries?.(record, resolved?.context ?? context) ?? { deliveryStatus: 'unavailable', deliveries: [] };
    if (projected.deliveryStatus !== 'available') {
      return {
        ok: false,
        code: projected.deliveryStatus === 'scope_denied' ? 'SCOPE_DENIED' : 'READ_FAILED',
        availability: 'unavailable',
        deliveryStatus: projected.deliveryStatus,
        deliveries: [],
      };
    }
    const bodyText = resolved?.body?.text ?? record.summary ?? '';
    return {
      ok: true,
      evidenceRef: record.evidenceRef || ref,
      kind: resolved?.body?.kind || 'tool',
      summary: String(bodyText).slice(0, 2000),
      truncated: String(bodyText).length > 2000,
      availability: 'available',
      deliveryStatus: projected.deliveryStatus,
      deliveries: projected.deliveries,
      ...(resolved?.body ? resolved.body : {}),
    };
  };
}
