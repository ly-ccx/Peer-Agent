import { readMatterRunFailureReceipt } from './matterFailurePresentation.ts';
import { readRuntimeIdentity } from './frozenRuntime.ts';
import { isMemoryRevision, isMemoryScopeKey, type MemoryRef } from '@peer-agent/protocol';
import { readTraceModelSpans, readTraceSummary, readTraceTool, readWorkReplyTrace, traceNumber } from './replyTraceFacts.ts';
import { BOT_CONTEXT_BOUNDARY_KIND, BOT_TIMEOUT_METHODS, type BotProtocolTimeout, readAcpDenialDiagnostic } from '@peer-agent/protocol';
import { readDirectSteps } from './botDirectSteps.ts';
/**
 * 机器人对话的纯投影。分页、乐观发送和时间分隔都不碰 IPC。
 * 输入队列落盘的用户消息可能没有 kind，按 user_input 显示。
 * agent_turn 的内部文本不进入列表，但它的工具调用用来推导用户消息上的处置标记。
 * 模型不能直接写处置。
 */
import type { I18nRuntime, TranslationKey } from '@peer-agent/i18n';
import type { ChatAttachment } from '../../chat/state/types';
import { normalizeResourceFeedbackList, projectResourceFeedbackTransport, type ResourceFeedback, type ProjectInputAttachment } from '@peer-agent/protocol';
import {
  dispositionEventsFromToolCalls,
  WORK_SESSION_STATUSES,
  type ReplySessionState,
  projectMessageDispositions,
  type DispositionEvent,
  type DispositionMessage,
  type DispositionToolCall,
  type MessageDisposition,
  type ProjectRecoveryFailureKind,
  type ProjectWorkRecovery,
  type ProjectWorkState,
  type ProjectReplyFailureStatus,
  type ProjectReplyRecoveryAction,
  type ProjectAgentFailureFacts,
} from '@peer-agent/protocol';

import { coalesceAgentActivity, readAgentActivity, agentActivityPresentationId } from './agentActivityState.ts';
import { conversationValuesEqual } from './conversationValueEquality.ts';
import { readReplyRecoveryAction } from './replyRecoveryState.ts';

export const CONVERSATION_PAGE_SIZE = 50;
export const CONVERSATION_GAP_MS = 10 * 60 * 1000;
export const CONVERSATION_WINDOW_THRESHOLD = 200;

export interface BotChatMark {
  readonly sessionId?: string;
  readonly outcome?: string;
  readonly verdictRef?: string;
}

export interface BotChatCardAction {
  readonly id: string;
  readonly channel?: string;
  readonly seam?: string;
  readonly payload?: Readonly<Record<string, unknown>>;
}

export interface BotChatCard {
  readonly runtimeIdentity?: import('./frozenRuntime.ts').RuntimeBadgeIdentity;
  readonly cardId: string;
  readonly kind: string;
  readonly content: string;
  readonly approvalReview?: string;
  readonly policyRevision?: number | string;
  readonly allowedDecisions?: readonly (import('@peer-agent/protocol').BotApprovalDecision | import('@peer-agent/protocol').WorkerApprovalDecision)[];
  readonly ruleScope?: string;
  readonly ruleBlockedReason?: string;
  readonly matterVerification?: import('@peer-agent/protocol').MatterVerificationReceipt;
  readonly matterRunFailure?: import('@peer-agent/protocol').MatterRunFailureReceipt;
  readonly matterCandidateReview?: import('@peer-agent/protocol').MatterCandidateReviewReceipt;
  readonly matterDelivery?: { readonly matterId: string; readonly activityId: string };
  readonly handoff?: import('@peer-agent/protocol').HandoffCard;
  readonly completionReview?: import('@peer-agent/protocol').SessionCompletionReview;
  readonly resolvedState?: 'open' | 'resolved';
  readonly actions?: readonly BotChatCardAction[];
  readonly refs?: { readonly approvalId?: string; readonly sessionId?: string; readonly questionId?: string; readonly conversationId?: string; readonly turnId?: string; readonly toolCallId?: string; readonly capabilityId?: string; readonly decisionReason?: string; readonly errorCode?: string; readonly deadlineAt?: string };
  readonly resolution?: { readonly state: string };
  readonly recovery?: ProjectWorkRecovery;
  readonly recoveryWorkState?: ProjectWorkState;
  readonly failureStatus?: ProjectReplyFailureStatus;
  readonly recoveryAction?: ProjectReplyRecoveryAction;
  readonly meta?: ProjectAgentFailureFacts & { readonly timeout?: BotProtocolTimeout; readonly restoreTimeout?: BotProtocolTimeout };
}

export { agentFailurePresentation } from './recoveryPresentation.ts';

export interface RuntimeContextUsage {
  readonly used: number;
  readonly size?: number;
}

export interface BotChatMeta {
  readonly continuityUnavailable?: boolean;
  readonly runtimeIdentity?: import('./frozenRuntime.ts').RuntimeBadgeIdentity;
  readonly runtimeContextUsage?: RuntimeContextUsage;
  readonly workId?: string;
  readonly collapsedDuplicates?: { readonly count: number; readonly firstId: string };
  readonly diagnosticTiming?: { readonly startedAt?: string; readonly durationMs?: number; readonly outcome?: 'yielded' | 'stopped' | 'error' };
  readonly traceSummary?: import('@peer-agent/protocol').ReplyTraceSummary;
  readonly workTrace?: import('@peer-agent/protocol').WorkReplyTrace;
  readonly modelLabel?: string;
  readonly modelId?: string;
  readonly sessionStates?: readonly ReplySessionState[];
  readonly replyTo?: readonly string[];
  readonly sources?: readonly string[];
  readonly memoryUsed?: readonly string[];
  readonly learned?: readonly MemoryRef[];
  readonly autoInjected?: readonly MemoryRef[];
  readonly explicitRead?: readonly MemoryRef[];
  readonly userCorrected?: readonly MemoryRef[];
  readonly memoryLearned?: readonly string[];
  readonly evidenceRefs?: readonly string[];
  readonly surfacing?: string;
  readonly separatorLabel?: string;
  readonly pageArtifacts?: readonly PageArtifactCard[];
}

export interface PageArtifactCard {
  readonly pageId: string;
  readonly title: string;
  readonly format: 'markdown' | 'html_canvas';
  readonly revision: number;
  readonly action: 'created' | 'updated';
}

export interface BotToolCall {
  readonly name: string;
  readonly input: Readonly<Record<string, unknown>> | null;
  readonly result: Readonly<Record<string, unknown>> | null;
  readonly evidenceRef?: string;
  readonly startedAtMs?: number;
  readonly endedAtMs?: number;
  readonly durationMs?: number;
  readonly toolCallId?: string;
  readonly trace?: import('@peer-agent/protocol').ReplyTraceTool;
  readonly effectStatus?: string;
  readonly dispatchOutcome?: string;
}

export interface BotToolRound {
  readonly text: string;
  readonly toolCalls: readonly BotToolCall[];
}

export interface BotDispositionMark {
  readonly kind: MessageDisposition['kind'];
  readonly sessionIds: readonly string[];
  readonly labelKey: TranslationKey;
  readonly title?: string;
}

export interface BotChatMessage {
  readonly resourceReferences?: readonly import('@peer-agent/protocol').BotResourceReferenceHint[];
  readonly agentActivity?: import('@peer-agent/protocol').AgentActivity;
  readonly id: string;
  readonly kind: string;
  readonly role: string;
  readonly content: string;
  readonly createdAt: string;
  readonly inputId?: string;
  readonly turnId?: string;
  readonly directSteps?: readonly import('@peer-agent/protocol').BotDirectStep[];
  readonly turnKind?: 'user' | 'wake';
  readonly publicUpdates?: readonly import('@peer-agent/protocol').ProjectAgentPublicUpdate[];
  /** ADR87 D4 display contract version persisted on the agent_turn record; absent means legacy. */
  readonly displayContract?: number;
  readonly traceModelSpans?: readonly import('@peer-agent/protocol').ReplyTraceModelSpan[];
  readonly answerTo?: string;
  readonly replyTo: readonly string[];
  readonly sources: readonly string[];
  readonly marks: readonly BotChatMark[];
  readonly dispositions: readonly BotDispositionMark[];
  readonly rounds: readonly BotToolRound[];
  readonly dispositionCalls?: readonly BotToolCall[];
  readonly meta: BotChatMeta;
  readonly proactive: boolean;
  readonly cards: readonly BotChatCard[];
  readonly quoteRefs: readonly string[];
  readonly taskRefs?: readonly string[];
  readonly separatorLabel: string;
  readonly pending?: 'sending' | 'received' | 'failed' | 'unknown' | 'rejected';
  readonly rejectionCode?: string;
  readonly pendingBusy?: boolean;
  readonly attachments?: readonly ChatAttachment[];
  readonly resourceFeedback?: readonly ResourceFeedback[];
  readonly resourceFeedbackInvalid?: boolean;
  readonly images?: readonly { readonly id: string; readonly name: string; readonly dataUrl: string }[];
}

export interface PendingBotInput {
  readonly resourceFeedback?: readonly ResourceFeedback[];
  readonly attachments?: readonly ProjectInputAttachment[];
  readonly taskRefs?: readonly import('@peer-agent/protocol').InputDraftTaskRef[];
  readonly inputId: string;
  readonly text: string;
  readonly quoteRefs: readonly string[];
  readonly createdAt: string;
  readonly state: 'sending' | 'received' | 'failed' | 'unknown' | 'rejected';
  readonly rejectionCode?: string;
  readonly busy?: boolean;
  readonly answerTo?: string;
}

/** Merge a single thread's durable queue receipts with its local sends. */
export function mergePendingInputs(
  host: readonly import('@peer-agent/protocol').BotPendingInput[],
  local: readonly PendingBotInput[],
  thread: import('@peer-agent/protocol').BotPendingInput['threadTarget'] = { kind: 'main_chat' },
): PendingBotInput[] {
  const localById = new Map(local.map(item => [item.inputId, item]));
  const merged = new Map<string, PendingBotInput>();
  for (const item of host) {
    const target = item.threadTarget;
    if (target.kind !== thread.kind
      || (thread.kind === 'matter' && target.kind === 'matter' && thread.matterId !== target.matterId)
      || (thread.kind === 'direct' && target.kind === 'direct' && thread.conversationId !== target.conversationId)) continue;
    const optimistic = localById.get(item.inputId);
    merged.set(item.inputId, {
      quoteRefs: [],
      ...optimistic,
      inputId: item.inputId,
      text: optimistic?.text || item.text,
      createdAt: item.createdAt,
      state: 'received',
    });
  }
  for (const item of local) if (!merged.has(item.inputId)) merged.set(item.inputId, item);
  return [...merged.values()];
}

/** A successful durable submit receipt acknowledges only this input, never a reply. */
export function acknowledgeInput(pending: readonly PendingBotInput[], inputId: string): PendingBotInput[] {
  return pending.map(item => item.inputId === inputId ? { ...item, state: 'received' } : item);
}

export type ConversationRow =
  | { readonly type: 'separator'; readonly id: string; readonly at: string; readonly proactive: boolean; readonly digest?: boolean; readonly label: string }
  | { readonly type: 'message'; readonly message: BotChatMessage; readonly activity?: import('@peer-agent/protocol').ProjectAgentActivity; readonly processRounds?: readonly BotToolRound[]; readonly processTurn?: BotChatMessage; readonly processUpdates?: readonly import('./botNarrationState').BotNarrationSegment[]; readonly narration?: readonly import('./botNarrationState').BotNarrationSegment[] };

export type ConversationDisplayRow = ConversationRow | { readonly type: 'activity'; readonly activity: import('@peer-agent/protocol').ProjectAgentActivity };

const VISIBLE_KINDS = new Set([BOT_CONTEXT_BOUNDARY_KIND, 'user_input', 'agent_reply', 'system_card', 'agent_activity']);

export function optimisticInputMessageId(inputId: string): string {
  return `input-${inputId}`;
}

export function normalizeBotMessage(raw: Readonly<Record<string, unknown>> | null | undefined): BotChatMessage | null {
  if (!raw || typeof raw !== 'object') return null;
  const id = readString(raw.id);
  if (!id) return null;
  const explicitKind = readString(raw.kind) || readString(raw.type) || readString(raw.messageKind);
  const role = readString(raw.role);
  const kind = explicitKind || (role === 'user' ? 'user_input' : '');
  const agentActivity = readAgentActivity(raw.agentActivity);
  if (kind === 'agent_activity' && agentActivity && ['verifying', 'verified'].includes(agentActivity.state)) return null;
  const failureFacts = readFailureFacts(raw.meta);
  const cards = readBotCards(raw.cards).map((card) => (
    card.kind === 'agent_unavailable' && !card.meta && failureFacts ? { ...card, meta: failureFacts } : card
  ));
  if (kind === 'system_card' && cards.length && cards.every(card => card.kind === 'verdict')) return null;
  const material = projectResourceFeedbackTransport(raw.resourceFeedback, raw.attachments);
  const meta = readMeta(raw);
  const replyTo = readStringList(raw.replyTo).length > 0 ? readStringList(raw.replyTo) : (meta.replyTo ?? []);
  const sources = readStringList(raw.sources).length > 0 ? readStringList(raw.sources) : (meta.sources ?? []);
  return {
    id,
    kind,
    role,
    content: readString(raw.content) || readString(raw.text),
    ...(agentActivity ? { agentActivity } : {}),
    createdAt: readString(raw.createdAt) || readString(raw.at),
    ...(readString(raw.turnId) ? { turnId: readString(raw.turnId) } : {}),
    ...(kind === 'agent_reply' && typeof raw.turnId === 'string' && Array.isArray(raw.directSteps)
      ? { directSteps: readDirectSteps(raw.directSteps) } : {}),
    ...(raw.turnKind === 'user' || raw.turnKind === 'wake' ? { turnKind: raw.turnKind } : {}),
    ...(raw.kind === 'agent_turn' ? { traceModelSpans: readTraceModelSpans(raw.traceModelSpans
      ?? (raw.meta as { diagnosticTiming?: { modelSpans?: unknown } } | undefined)?.diagnosticTiming?.modelSpans) } : {}),
    ...(Array.isArray(raw.publicUpdates) ? { publicUpdates: readPublicUpdates(raw.publicUpdates) } : {}),
    ...(typeof raw.displayContract === 'number' ? { displayContract: raw.displayContract } : {}),
    ...(readString(raw.answerTo) ? { answerTo: readString(raw.answerTo) } : {}),
    ...(readString(raw.inputId) ? { inputId: readString(raw.inputId) } : {}),
    replyTo,
    sources,
    marks: readMarks(raw.marks),
    dispositions: [],
    rounds: readRounds(raw.rounds),
    ...(Array.isArray(raw.resourceReferences) ? { resourceReferences: raw.resourceReferences.filter(item => item && typeof item.path === 'string'
      && item.path.length < 8192 && ['read_file', 'write_file', 'edit_file'].includes(item.tool)).slice(0, 256) } : {}),
    ...(Array.isArray(raw.dispositionCalls) ? { dispositionCalls: readRounds([{ toolCalls: raw.dispositionCalls }])[0]?.toolCalls ?? [] } : {}),
    meta,
    proactive: raw.proactive === true || meta.surfacing === 'digest',
    cards: cards.filter(card => card.kind !== 'verdict'),
    quoteRefs: readStringList(raw.quoteRefs),
    ...(readStringList(raw.taskRefs).length ? { taskRefs: readStringList(raw.taskRefs) } : {}),
    separatorLabel: readString(raw.separatorLabel) || meta.separatorLabel || '',
    ...imageField(material.attachments),
    attachments: readAttachments(material.attachments),
    ...(raw.resourceFeedback !== undefined || material.resourceFeedback.length || material.invalid
      ? { resourceFeedback: material.resourceFeedback, resourceFeedbackInvalid: material.invalid } : {}),
  };
}

function readAttachments(value: unknown): ChatAttachment[] {
  if (!Array.isArray(value)) return [];
  return value.filter(item => item && ['image', 'text', 'unsupported'].includes(item.kind)).slice(0, 8)
    .map((item, index) => ({ id: readString(item.id) || `attachment-${index}`,
      name: readString(item.name) || 'file', mimeType: readString(item.mimeType),
      size: typeof item.size === 'number' ? item.size : 0, kind: item.kind,
      ...(typeof item.dataUrl === 'string' && item.dataUrl.startsWith('data:image/') ? { dataUrl: item.dataUrl } : {}),
      ...(item.kind === 'image' && typeof item.blobDigest === 'string' && /^[a-f0-9]{64}$/.test(item.blobDigest)
        ? { blobDigest: item.blobDigest } : {}),
    }));
}

function imageField(value: unknown): { images: { id: string; name: string; dataUrl: string }[] } | Record<string, never> {
  const images = readImages(value);
  return images.length > 0 ? { images } : {};
}

function readImages(value: unknown): { id: string; name: string; dataUrl: string }[] {
  if (!Array.isArray(value)) return [];
  const images = [];
  for (const item of value) {
    if (!item || typeof item !== 'object') continue;
    const record = item as Record<string, unknown>;
    const dataUrl = readString(record.dataUrl);
    if (!dataUrl.startsWith('data:image/')) continue;
    images.push({
      id: readString(record.id) || `image-${images.length + 1}`,
      name: readString(record.name) || 'image',
      dataUrl,
    });
    if (images.length >= 8) break;
  }
  return images;
}

/** Public updates survive a scheduling yield; internal rounds never become chat text. */
export function visibleBotMessages(messages: readonly BotChatMessage[]): BotChatMessage[] {
  const deliveredTurns = new Set(messages.filter(message => ['agent_reply', 'system_card'].includes(message.kind))
    .map(message => message.turnId).filter(Boolean));
  const seenDeliveries = new Set<string>();
  return coalesceAgentActivity(messages.filter(message => {
    const delivery = message.kind === 'system_card' ? message.cards[0]?.matterDelivery : undefined;
    if (delivery) {
      const key = `${delivery.matterId}:${delivery.activityId}`;
      if (seenDeliveries.has(key)) return false;
      seenDeliveries.add(key);
    }
    return VISIBLE_KINDS.has(message.kind) || message.kind === 'agent_turn'
      && Boolean(message.publicUpdates?.some(update => update.text.trim())) && !deliveredTurns.has(message.id);
  }));
}

/**
 * 合并一页对话。同一 id 用新页覆盖。
 * 比当前首条更早的新消息插到前面，其余新消息接到后面。
 */
export function mergeConversationPage(
  existing: readonly BotChatMessage[],
  incoming: readonly BotChatMessage[],
): BotChatMessage[] {
  const byId = new Map(existing.map((message) => [message.id, message]));
  const order = existing.map((message) => message.id);
  const prepend: string[] = [];
  const append: string[] = [];
  const firstAt = existing[0]?.createdAt ?? '';
  for (const message of incoming) {
    const known = byId.has(message.id);
    byId.set(message.id, known ? { ...byId.get(message.id), ...message, pending: undefined } : message);
    if (known) continue;
    if (existing.length > 0 && message.createdAt && firstAt && message.createdAt < firstAt) prepend.push(message.id);
    else append.push(message.id);
  }
  return [...prepend, ...order, ...append].map((id) => byId.get(id)!);
}

/** 服务端已经有同一 inputId 或 input-<id> 时，拿掉本地的发送中气泡。 */
export function applyOptimistic(
  messages: readonly BotChatMessage[],
  pending: readonly PendingBotInput[],
): BotChatMessage[] {
  const echoed = new Set<string>();
  for (const message of messages) {
    if (message.inputId) echoed.add(message.inputId);
    if (message.id.startsWith('input-')) echoed.add(message.id.slice('input-'.length));
  }
  const extras = pending
    .filter((item) => !echoed.has(item.inputId))
    .map((item): BotChatMessage => ({
      id: optimisticInputMessageId(item.inputId),
      kind: 'user_input',
      role: 'user',
      content: item.text,
      createdAt: item.createdAt,
      inputId: item.inputId,
      ...(item.answerTo ? { answerTo: item.answerTo } : {}),
      replyTo: [],
      sources: [],
      marks: [],
      dispositions: [],
      rounds: [],
      meta: {},
      proactive: false,
      cards: [],
      quoteRefs: item.quoteRefs,
      ...(item.taskRefs?.length ? { taskRefs: item.taskRefs.map(ref => ref.sessionId) } : {}),
      separatorLabel: '',
      pending: item.state,
      ...(item.rejectionCode ? { rejectionCode: item.rejectionCode } : {}),
      ...(item.busy ? { pendingBusy: true } : {}),
      attachments: item.attachments,
      ...(item.resourceFeedback ? { resourceFeedback: normalizeResourceFeedbackList(item.resourceFeedback) ?? [] } : {}),
      ...imageField(item.attachments),
    }));
  return [...messages, ...extras];
}

export function repliedUserIds(messages: readonly BotChatMessage[]): ReadonlySet<string> {
  const ids = new Set<string>();
  for (const message of messages) {
    if (message.kind !== 'agent_reply') continue;
    for (const id of message.replyTo) ids.add(id);
  }
  return ids;
}

const DISPOSITION_LABEL_KEYS: Record<MessageDisposition['kind'], TranslationKey> = {
  answered: 'projectAgent.chat.disposition.answered',
  merged: 'projectAgent.chat.disposition.merged',
  stopped: 'projectAgent.chat.disposition.stopped',
  superseded: 'projectAgent.chat.disposition.superseded',
  parallel: 'projectAgent.chat.disposition.parallel',
  queued: 'projectAgent.chat.disposition.queued',
  out_of_scope: 'projectAgent.chat.disposition.outOfScope',
};

function spawnTitleIndex(messages: readonly BotChatMessage[]): Map<string, string> {
  const titles = new Map<string, string>();
  for (const message of messages) {
    for (const call of toolCallsOf(message)) {
      if (call.name !== 'spawn_session' || !call.input) continue;
      const title = typeof call.input.title === 'string' ? call.input.title.trim() : '';
      const sessionId = sessionIdOfCall(call);
      if (title && sessionId) titles.set(sessionId, title);
    }
  }
  return titles;
}

function sessionIdOfCall(call: DispositionToolCall): string {
  const result = call.result;
  if (!result || typeof result !== 'object' || Array.isArray(result)) return '';
  const record = result as Readonly<Record<string, unknown>>;
  const direct = typeof record.sessionId === 'string' ? record.sessionId.trim() : '';
  if (direct) return direct;
  const output = record.output;
  if (output && typeof output === 'object' && !Array.isArray(output) && 'sessionId' in output) {
    const nested = output.sessionId;
    if (typeof nested === 'string' && nested.trim()) return nested.trim();
  }
  return '';
}

function scopeTitle(
  message: BotChatMessage,
  byId: ReadonlyMap<string, BotChatMessage>,
  titles: ReadonlyMap<string, string>,
): string {
  const names = quotedSessionIds(message, byId)
    .map((id) => titles.get(id))
    .filter((name): name is string => Boolean(name));
  if (names.length > 0) return names.join('、');
  return message.quoteRefs.length > 1 ? message.quoteRefs.slice(1).join(' ').trim() : '';
}

function toolCallsOf(message: BotChatMessage): DispositionToolCall[] {
  if (message.dispositionCalls) return [...message.dispositionCalls];
  const calls: DispositionToolCall[] = [];
  for (const round of message.rounds) {
    for (const call of round.toolCalls) calls.push(call);
  }
  return calls;
}

function sessionIdsOf(item: MessageDisposition, replySources: ReadonlyMap<string, readonly string[]>): string[] {
  switch (item.kind) {
    case 'answered': {
      const ids: string[] = [];
      for (const replyId of item.replyMessageIds) {
        for (const source of replySources.get(replyId) ?? []) {
          if (!ids.includes(source)) ids.push(source);
        }
      }
      return ids;
    }
    case 'merged':
    case 'queued':
    case 'out_of_scope':
      return item.sessionId ? [item.sessionId] : [];
    case 'stopped':
      return [...item.sessionIds];
    case 'superseded':
      return item.newSessionId ? [item.newSessionId] : [];
    case 'parallel':
      return [...item.sessionIds];
    default:
      return [];
  }
}

function sameMark(left: BotDispositionMark, right: BotDispositionMark): boolean {
  return left.kind === right.kind
    && left.sessionIds.join('\0') === right.sessionIds.join('\0')
    && (left.title ?? '') === (right.title ?? '');
}

/**
 * 把本回合工具调用投影成用户气泡上的处置。
 * agent_turn 仍留在输入里，显示时再滤掉。
 * 已经写在消息上的 disposition 字段不采用。
 */
function quotedSessionIds(message: BotChatMessage, byId: ReadonlyMap<string, BotChatMessage>): string[] {
  const sessionIds: string[] = [];
  const seen = new Set<string>();
  const queue = [message.quoteRefs[0], ...message.replyTo].filter((id): id is string => Boolean(id));
  while (queue.length > 0) {
    const id = queue.shift();
    if (!id || seen.has(id)) continue;
    seen.add(id);
    const target = byId.get(id);
    if (!target) continue;
    for (const source of target.sources) {
      if (source && !sessionIds.includes(source)) sessionIds.push(source);
    }
    for (const parent of target.replyTo) queue.push(parent);
  }
  return sessionIds;
}

export function applyDispositions(messages: readonly BotChatMessage[]): BotChatMessage[] {
  const byId = new Map(messages.map((message) => [message.id, message]));
  const events: DispositionEvent[] = [];
  const dispositionMessages: DispositionMessage[] = [];
  const replySources = new Map<string, readonly string[]>();
  let pendingUsers: string[] = [];
  for (const message of messages) {
    if (message.kind === 'user_input') {
      pendingUsers.push(message.id);
      dispositionMessages.push({
        id: message.id,
        role: 'user',
        replyTo: message.replyTo,
        quoteSessionIds: quotedSessionIds(message, byId),
      });
      continue;
    }
    if (message.kind === 'agent_turn') {
      const calls = toolCallsOf(message);
      for (const anchor of pendingUsers) events.push(...dispositionEventsFromToolCalls(anchor, calls));
      pendingUsers = [];
      continue;
    }
    if (message.kind === 'agent_reply') {
      dispositionMessages.push({ id: message.id, role: 'assistant', replyTo: message.replyTo });
      replySources.set(message.id, message.sources);
    }
  }
  const titles = spawnTitleIndex(messages);
  const byMessage = new Map<string, BotDispositionMark[]>();
  for (const item of projectMessageDispositions(dispositionMessages, events)) {
    const user = byId.get(item.messageId);
    const title = item.kind === 'out_of_scope' && user ? scopeTitle(user, byId, titles) : '';
    const mark: BotDispositionMark = {
      kind: item.kind,
      sessionIds: sessionIdsOf(item, replySources),
      labelKey: DISPOSITION_LABEL_KEYS[item.kind],
      ...(title ? { title } : {}),
    };
    const list = byMessage.get(item.messageId) ?? [];
    if (!list.some((existing) => sameMark(existing, mark))) list.push(mark);
    byMessage.set(item.messageId, list);
  }
  return messages.map((message) => {
    const dispositions = byMessage.get(message.id);
    if (!dispositions || dispositions.length === 0) return message;
    return { ...message, dispositions };
  });
}

export function conversationRows(messages: readonly BotChatMessage[]): ConversationRow[] {
  const visible = visibleBotMessages(applyDispositions(messages));
  const rows: ConversationRow[] = [];
  for (let index = 0; index < visible.length; index += 1) {
    const message = visible[index]!;
    const previous = index > 0 ? visible[index - 1]! : null;
    const separator = conversationSeparator(previous, message);
    if (separator) rows.push(separator);
    rows.push({ type: 'message', message });
  }
  return rows;
}

export interface ConversationProjection {
  readonly messages: readonly BotChatMessage[];
  readonly rows: readonly ConversationRow[];
}

/**
 * 流式只改最后一条的正文时，沿用上一份投影。
 * 前缀必须仍是同一批消息对象；顺序、可见性和处置语义与全量 conversationRows 一致。
 * 活动折叠、来源、工具调用或中间消息变化仍走全量扫描。
 */
export function projectConversationRows(
  messages: readonly BotChatMessage[],
  previous: ConversationProjection | null = null,
): ConversationProjection & { readonly projection: 'full' | 'tail'; readonly identityComparisons: number } {
  const reused = previous ? reuseTailRows(previous, messages) : { rows: null, identityComparisons: 0 };
  if (reused.rows) return { messages, rows: reused.rows, projection: 'tail', identityComparisons: reused.identityComparisons };
  return { messages, rows: conversationRows(messages), projection: 'full', identityComparisons: reused.identityComparisons };
}

function contentOnlyChange(previous: BotChatMessage, next: BotChatMessage): boolean {
  if (previous === next) return true;
  if (previous.id !== next.id || previous.kind === 'agent_activity' || next.kind === 'agent_activity') return false;
  const { content: _previousContent, ...previousRest } = previous;
  const { content: _nextContent, ...nextRest } = next;
  return conversationValuesEqual(previousRest, nextRest);
}

function reuseTailRows(previous: ConversationProjection, messages: readonly BotChatMessage[]): { rows: ConversationRow[] | null; identityComparisons: number } {
  let identityComparisons = 0;
  if (previous.messages.length !== messages.length || messages.length === 0) return { rows: null, identityComparisons };
  for (let index = 0; index < messages.length - 1; index += 1) {
    identityComparisons += 1;
    if (messages[index] !== previous.messages[index]) return { rows: null, identityComparisons };
  }
  const before = previous.messages[messages.length - 1]!;
  const next = messages[messages.length - 1]!;
  if (!contentOnlyChange(before, next)) return { rows: null, identityComparisons };
  let rowIndex = -1;
  for (let index = previous.rows.length - 1; index >= 0; index -= 1) {
    const row = previous.rows[index]!;
    if (row.type === 'message' && row.message.id === next.id) { rowIndex = index; break; }
  }
  if (rowIndex < 0) return { rows: [...previous.rows], identityComparisons };
  for (let index = rowIndex + 1; index < previous.rows.length; index += 1) {
    if (previous.rows[index]!.type === 'message') return { rows: null, identityComparisons };
  }
  const row = previous.rows[rowIndex]!;
  if (row.type !== 'message') return { rows: null, identityComparisons };
  if (row.message.content === next.content) return { rows: [...previous.rows], identityComparisons };
  const rows = previous.rows.slice();
  rows[rowIndex] = { ...row, message: { ...row.message, content: next.content } };
  return { rows, identityComparisons };
}

export function windowConversationRows<T>(
  rows: readonly T[],
  anchorIndex: number,
  size = 80,
): { start: number; rows: T[] } {
  if (rows.length <= CONVERSATION_WINDOW_THRESHOLD) return { start: 0, rows: [...rows] };
  const span = Math.max(1, size);
  const half = Math.floor(span / 2);
  const index = Math.min(rows.length - 1, Math.max(0, anchorIndex));
  const start = Math.max(0, Math.min(Math.max(0, rows.length - span), index - half));
  return { start, rows: rows.slice(start, start + span) };
}

/** Prepending history must preserve the identity of the current reading window. */
export function conversationWindowAnchor(previous: readonly ConversationRow[], next: readonly ConversationRow[], index: number): number {
  const idOf = (row: ConversationRow) => row.type === 'message'
    ? row.message.kind === 'agent_activity' && row.message.agentActivity ? agentActivityPresentationId(row.message.agentActivity) : row.message.id : row.id;
  const old = previous[index];
  const found = old ? next.findIndex(row => idOf(row) === idOf(old)) : -1;
  return found >= 0 ? found : Math.max(0, Math.min(index, next.length - 1));
}

export function formatConversationStamp(iso: string, now = Date.now()): { sameDay: boolean; clock: string; date: string } | null {
  const parsed = Date.parse(iso);
  if (!Number.isFinite(parsed)) return null;
  const date = new Date(parsed);
  const today = new Date(now);
  const sameDay = date.getFullYear() === today.getFullYear()
    && date.getMonth() === today.getMonth()
    && date.getDate() === today.getDate();
  const clock = `${String(date.getHours()).padStart(2, '0')}:${String(date.getMinutes()).padStart(2, '0')}`;
  return { sameDay, clock, date: `${date.getMonth() + 1}/${date.getDate()}` };
}

/** 引用记成消息 id 和摘录两段字符串，输入队列只收字符串。 */
/** Canonical replies can be stored before their turn record; identity wins over order. */
export function roundsForReply(messages: readonly BotChatMessage[], replyId: string): readonly BotToolRound[] {
  const reply = messages.find(message => message.id === replyId);
  if (reply?.turnId) return messages.find(turn => turn.kind === 'agent_turn' && turn.id === reply.turnId)?.rounds || [];
  let rounds: readonly BotToolRound[] = [];
  for (const message of messages) {
    if (message.kind === 'user_input') rounds = [];
    else if (message.kind === 'agent_turn') rounds = message.rounds;
    if (message.id !== replyId) continue;
    if (message.kind === 'agent_reply') return rounds;
    if (message.kind === 'system_card' && message.cards.some(card => card.kind === 'agent_stopped')) {
      return messages.find(turn => turn.kind === 'agent_turn' && turn.id === message.turnId)?.rounds || [];
    }
  }
  return [];
}

export function quoteRefsFor(messageId: string, excerpt: string): string[] {
  const id = messageId.trim();
  if (!id || !excerpt.trim()) return [];
  return [id, excerpt];
}

export function showAgentThinking(
  pending: readonly PendingBotInput[],
  awaitingReply: boolean,
): boolean {
  if (pending.some((item) => item.state === 'sending' || item.state === 'failed' || item.state === 'unknown' || item.state === 'rejected')) return false;
  return awaitingReply;
}

export function conversationSeparator(previous: BotChatMessage | null, message: BotChatMessage): Extract<ConversationRow, { type: 'separator' }> | null {
  const proactive = message.proactive === true;
  const digest = message.meta.surfacing === 'digest';
  const previousAt = previous ? Date.parse(previous.createdAt) : Number.NaN;
  const currentAt = Date.parse(message.createdAt);
  const gap = Number.isFinite(previousAt) && Number.isFinite(currentAt) ? currentAt - previousAt : 0;
  const wide = gap > CONVERSATION_GAP_MS;
  if (!digest && !message.separatorLabel && !wide) return null;
  return {
    type: 'separator',
    id: `sep-${message.id}`,
    at: message.createdAt,
    proactive,
    ...(digest ? { digest: true } : {}),
    label: message.separatorLabel,
  };
}

export function formatConversationSeparator(
  row: Extract<ConversationRow, { type: 'separator' }>,
  i18n: I18nRuntime,
): string {
  if (row.label) return row.label;
  const stamp = formatConversationStamp(row.at);
  const when = stamp
    ? (stamp.sameDay
      ? i18n.t('projectAgent.chat.today', { time: stamp.clock })
      : i18n.t('projectAgent.chat.earlierDay', { date: stamp.date, time: stamp.clock }))
    : '';
  if (row.digest && when) return `${when} · ${i18n.t('projectAgent.chat.digest')}`;
  return when;
}

function readMemoryRefs(value: unknown): MemoryRef[] {
  return Array.isArray(value) ? value.filter((ref): ref is MemoryRef =>
    typeof ref?.id === 'string' && isMemoryScopeKey(ref.scopeKey) && isMemoryRevision(ref.revision)) : [];
}

function readRuntimeContextUsage(value: unknown): RuntimeContextUsage | undefined {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return undefined;
  const record = value as Record<string, unknown>;
  const used = typeof record.used === 'number' && Number.isFinite(record.used) && record.used > 0 ? record.used : undefined;
  const size = typeof record.size === 'number' && Number.isFinite(record.size) && record.size > 0 ? record.size : undefined;
  if (used === undefined) return undefined;
  return size !== undefined ? { used, size } : { used };
}

function readMeta(raw: Readonly<Record<string, unknown>>): BotChatMeta {
  const hasMeta = raw.meta !== null && typeof raw.meta === 'object' && !Array.isArray(raw.meta);
  const record = hasMeta ? raw.meta as Record<string, unknown> : {};
  const duplicates = record.collapsedDuplicates as { count?: unknown; firstId?: unknown } | undefined;
  const collapsedDuplicates = typeof duplicates?.count === 'number' && Number.isSafeInteger(duplicates.count)
    && duplicates.count > 1 && typeof duplicates.firstId === 'string' && duplicates.firstId
    ? { count: duplicates.count, firstId: duplicates.firstId } : undefined;
  const surfacing = readString(record.surfacing);
  const separatorLabel = readString(record.separatorLabel);
  const pageArtifacts = readPageArtifacts(record.pageArtifacts);
  const timing = record.diagnosticTiming as { startedAt?: unknown; durationMs?: unknown; outcome?: unknown } | undefined;
  const startedAt = readString(timing?.startedAt);
  const durationMs = [raw.durationMs, timing?.durationMs].find((value): value is number =>
    typeof value === 'number' && Number.isFinite(value) && value >= 0);
  const outcome = timing?.outcome === 'yielded' || timing?.outcome === 'stopped' || timing?.outcome === 'error' ? timing.outcome : undefined;
  const modelLabel = readString(record.modelLabel) || readString(raw.modelLabel);
  const modelId = readString(record.modelId) || readString(raw.modelId);
  const runtimeIdentity = readRuntimeIdentity(record.runtimeIdentity ?? raw.runtimeIdentity);
  const runtimeContextUsage = readRuntimeContextUsage(record.runtimeContextUsage);
  if (!runtimeIdentity && !runtimeContextUsage && !hasMeta && durationMs === undefined && !modelLabel && !modelId) return {};
  return {
    ...(record.runtimeResumeDiagnostic === 'runtime_acp_continuity_unavailable' ? { continuityUnavailable: true } : {}),
    ...(runtimeIdentity ? { runtimeIdentity } : {}),
    ...(runtimeContextUsage ? { runtimeContextUsage } : {}),
    ...(collapsedDuplicates ? { collapsedDuplicates } : {}),
    replyTo: readStringList(record.replyTo),
    ...(readString(record.workId) ? { workId: readString(record.workId) } : {}),
    ...(startedAt || durationMs !== undefined || outcome ? { diagnosticTiming: {
      ...(startedAt ? { startedAt } : {}),
      ...(durationMs !== undefined ? { durationMs } : {}),
      ...(outcome ? { outcome } : {}),
    } } : {}),
    ...(record.traceSummary ? { traceSummary: readTraceSummary(record.traceSummary) } : {}),
    ...(record.workTrace ? { workTrace: readWorkReplyTrace(record.workTrace) } : {}),
    ...(modelLabel ? { modelLabel } : {}),
    ...(modelId ? { modelId } : {}),
    sources: readStringList(record.sources),
    sessionStates: Array.isArray(record.sessionStates) ? record.sessionStates.flatMap((item: unknown) => {
      if (!item || typeof item !== 'object') return [];
      const state = item as Record<string, unknown>;
      const status = WORK_SESSION_STATUSES.find(status => status === state.status);
      return status && typeof state.sessionId === 'string' && state.sessionId
        ? [{sessionId: state.sessionId, status}] : [];
    }) : [],
    memoryUsed: readStringList(record.memoryUsed),
    learned: readMemoryRefs(record.learned),
    autoInjected: readMemoryRefs(record.auto_injected),
    explicitRead: readMemoryRefs(record.explicit_read),
    userCorrected: readMemoryRefs(record.user_corrected),
    memoryLearned: readStringList(record.memoryLearned),
    evidenceRefs: readStringList(record.evidenceRefs),
    ...(surfacing ? { surfacing } : {}),
    ...(separatorLabel ? { separatorLabel } : {}),
    ...(pageArtifacts.length ? { pageArtifacts } : {}),
  };
}

function readMarks(value: unknown): BotChatMark[] {
  if (!Array.isArray(value)) return [];
  const marks: BotChatMark[] = [];
  for (const item of value) {
    if (!item || typeof item !== 'object') continue;
    const record = item as Record<string, unknown>;
    const sessionId = readString(record.sessionId);
    const outcome = readString(record.outcome);
    const verdictRef = readString(record.verdictRef);
    if (!sessionId && !outcome) continue;
    marks.push({
      ...(sessionId ? { sessionId } : {}),
      ...(outcome ? { outcome } : {}),
      ...(verdictRef ? { verdictRef } : {}),
    });
  }
  return marks;
}

export function readBotCards(value: unknown): BotChatCard[] {
  if (!Array.isArray(value)) return [];
  const cards: BotChatCard[] = [];
  for (const item of value) {
    if (!item || typeof item !== 'object') continue;
    const record = item as Record<string, unknown>;
    const cardId = readString(record.cardId);
    if (!cardId) continue;
    const resolved = record.resolvedState === 'resolved' || record.resolvedState === 'open'
      ? record.resolvedState
      : undefined;
    const runtimeIdentity = readRuntimeIdentity(record.runtimeIdentity);
    const matterRunFailure = readMatterRunFailureReceipt(record);
    const disposition = record.disposition;
    const matterId = readString(record.matterId);
    const matterCandidateReview = record.kind === 'matter_candidate_review'
      && /^[a-z0-9_-]{1,128}$/i.test(matterId)
      && typeof record.number === 'number' && Number.isSafeInteger(record.number) && record.number > 0
      && (disposition === 'awaiting_confirmation' || disposition === 'needs_owner_decision' || disposition === 'review_failed')
      ? { matterId, number: record.number, title: readString(record.title).slice(0, 240), disposition,
          runId: readString(record.runId), resultRevision: readString(record.resultRevision),
          followUpEpoch: typeof record.followUpEpoch === 'number' ? record.followUpEpoch : undefined,
          briefRevision: typeof record.briefRevision === 'number' ? record.briefRevision : undefined,
          verification: readString(record.verification),
          changedFileCount: typeof record.changedFileCount === 'number' ? record.changedFileCount : undefined,
          reportBytes: typeof record.reportBytes === 'number' ? record.reportBytes : undefined,
          leadSummary: readString(record.leadSummary).slice(0, 240), reasonCode: readString(record.reasonCode),
          decisionOptions: Array.isArray(record.decisionOptions)
            ? record.decisionOptions.filter((option): option is string => typeof option === 'string').slice(0, 8) : undefined,
          mainTreeDirty: record.mainTreeDirty === true } as const
      : undefined;
    cards.push({
      ...(runtimeIdentity ? { runtimeIdentity } : {}),
      cardId,
      kind: readString(record.kind) || 'card',
      ...(typeof record.policyRevision === 'string' || typeof record.policyRevision === 'number' ? { policyRevision: record.policyRevision } : {}),
      ...(Array.isArray(record.allowedDecisions) ? { allowedDecisions: record.allowedDecisions.filter((d): d is NonNullable<BotChatCard['allowedDecisions']>[number] => d === 'allow_once' || d === 'allow_always' || d === 'allow_task' || d === 'deny') } : {}),
      ...(record.suggestedRuleScope ? { ruleScope: JSON.stringify(record.suggestedRuleScope) } : {}),
      ...(typeof record.persistentRuleBlockedReason === 'string' ? { ruleBlockedReason: record.persistentRuleBlockedReason } : {}),
      ...(typeof record.approvalReview === 'string' && record.approvalReview.length <= 32_768 ? { approvalReview: record.approvalReview } : {}),
      content: readString(record.content),
      ...(record.kind === 'matter_verification' && /^[a-z0-9_-]{1,128}$/i.test(matterId)
        && typeof record.number === 'number' && Number.isSafeInteger(record.number) && record.number > 0
        && typeof record.followUpEpoch === 'number' && Number.isSafeInteger(record.followUpEpoch) && record.followUpEpoch >= 0
        && typeof record.briefRevision === 'number' && Number.isSafeInteger(record.briefRevision) && record.briefRevision > 0
        && readString(record.sessionId) && readString(record.resultRevision) ? { matterVerification: {
          matterId, number: record.number, title: readString(record.title).slice(0, 240), sessionId: readString(record.sessionId),
          followUpEpoch: record.followUpEpoch, briefRevision: record.briefRevision, resultRevision: readString(record.resultRevision),
          noCodeChanges: record.noCodeChanges === true, replyMessageId: readString(record.replyMessageId) || undefined,
          summary: readString(record.summary).slice(0, 500),
        } } : {}),
      ...(matterRunFailure ? { matterRunFailure } : {}),
      ...(matterCandidateReview ? { matterCandidateReview } : {}),
      ...(record.kind === 'matter_delivery' && readString(record.matterId) && readString(record.activityId)
        ? { matterDelivery: { matterId: readString(record.matterId), activityId: readString(record.activityId) } } : {}),
      ...(record.handoff && typeof record.handoff === 'object' && 'title' in record.handoff
        && typeof record.handoff.title === 'string' && 'actions' in record.handoff && Array.isArray(record.handoff.actions)
        ? { handoff: record.handoff as import('@peer-agent/protocol').HandoffCard } : {}),
      ...(readCompletionReview(record.completionReview) ? { completionReview: readCompletionReview(record.completionReview)! } : {}),
      ...(resolved ? { resolvedState: resolved } : {}),
      ...(readRecovery(record.recovery) ? { recovery: readRecovery(record.recovery)! } : {}),
      ...(readRecoveryWorkState(record.recoveryWorkState) ? { recoveryWorkState: readRecoveryWorkState(record.recoveryWorkState)! } : {}),
      ...(readFailureStatus(record.failureStatus) ? { failureStatus: readFailureStatus(record.failureStatus)! } : {}),
      ...(readReplyRecoveryAction(record.recoveryAction) ? { recoveryAction: readReplyRecoveryAction(record.recoveryAction)! } : {}),
      actions: readActions(record.actions),
      ...(record.refs && typeof record.refs === 'object' ? { refs: {
        ...(readString((record.refs as Record<string, unknown>).approvalId) ? { approvalId: readString((record.refs as Record<string, unknown>).approvalId) } : {}),
        questionId: readString((record.refs as Record<string, unknown>).questionId),
        sessionId: readString((record.refs as Record<string, unknown>).sessionId),
        conversationId: readString((record.refs as Record<string, unknown>).conversationId),
        turnId: readString((record.refs as Record<string, unknown>).turnId),
        toolCallId: readString((record.refs as Record<string, unknown>).toolCallId),
        capabilityId: readString((record.refs as Record<string, unknown>).capabilityId),
        decisionReason: readString((record.refs as Record<string, unknown>).decisionReason),
        errorCode: readString((record.refs as Record<string, unknown>).errorCode),
        deadlineAt: readString((record.refs as Record<string, unknown>).deadlineAt),
      } } : {}),
      ...(record.resolution && typeof record.resolution === 'object' ? { resolution: { state: readString((record.resolution as Record<string, unknown>).state) } } : {}),
      ...(readFailureFacts(record.meta) ? { meta: readFailureFacts(record.meta) } : {}),
    });
  }
  return cards;
}

function safeFailureToken(value: unknown): string | undefined {
  return typeof value === 'string' && /^[A-Za-z0-9_.-]{1,64}$/.test(value) ? value : undefined;
}

function safeFailureParam(value: unknown): string | undefined {
  return typeof value === 'string' && /^[A-Za-z_][A-Za-z0-9_.[\]-]{0,63}$/.test(value) && !/bearer/i.test(value)
    ? value : undefined;
}

function readProtocolTimeout(value: unknown): BotProtocolTimeout | undefined {
  if (!value || typeof value !== 'object') return;
  const record = value as Record<string, unknown>;
  const method = BOT_TIMEOUT_METHODS.find(name => name === record.method);
  const { phase, elapsed_ms: elapsed, budget_ms: budget } = record;
  if (!method || (phase !== 'write' && phase !== 'response')
    || typeof elapsed !== 'number' || !Number.isSafeInteger(elapsed) || elapsed < 0
    || typeof budget !== 'number' || !Number.isSafeInteger(budget) || budget <= 0) return;
  return { method, phase, elapsedMs: elapsed, budgetMs: budget };
}

function readFailureFacts(value: unknown): BotChatCard['meta'] {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return undefined;
  const record = value as Record<string, unknown>;
  const errorCode = safeFailureToken(record.errorCode);
  const providerCode = safeFailureToken(record.providerCode);
  const httpDetail = safeFailureToken(record.httpDetail);
  const providerParam = safeFailureParam(record.providerParam);
  const httpStatus = typeof record.httpStatus === 'number' && Number.isInteger(record.httpStatus)
    && record.httpStatus >= 100 && record.httpStatus <= 599 ? record.httpStatus : undefined;
  const diagnostic = readAcpDenialDiagnostic(record.diagnostic);
  const facts = record.diagnostic as Record<string, unknown> | undefined;
  const timeout = readProtocolTimeout(facts?.timeout);
  const restoreTimeout = readProtocolTimeout(facts?.restoreTimeout);
  if (!errorCode && !providerCode && !httpDetail && !providerParam && httpStatus === undefined
    && !diagnostic && !timeout && !restoreTimeout) return undefined;
  return {
    ...(errorCode ? { errorCode } : {}),
    ...(providerCode ? { providerCode } : {}),
    ...(httpDetail ? { httpDetail } : {}),
    ...(providerParam ? { providerParam } : {}),
    ...(httpStatus !== undefined ? { httpStatus } : {}),
    ...(timeout ? { timeout } : {}),
    ...(restoreTimeout ? { restoreTimeout } : {}),
    ...(diagnostic ? { diagnostic } : {}),
  };
}

function readFailureStatus(value: unknown): ProjectReplyFailureStatus | undefined {
  if (!value || typeof value !== 'object') return undefined;
  const row = value as Record<string, unknown>;
  if (!['current', 'retrying', 'superseded', 'recovered', 'cancelled', 'paused'].includes(readString(row.phase))
    || !['user', 'wake'].includes(readString(row.turnKind)) || !Array.isArray(row.activeSessionIds)
    || row.phase === 'recovered' && !readString(row.recoveredByReplyId)) return undefined;
  return { phase: row.phase as ProjectReplyFailureStatus['phase'], turnKind: row.turnKind as 'user' | 'wake',
    activeSessionIds: readStringList(row.activeSessionIds), ...(readString(row.workId) ? { workId: readString(row.workId) } : {}),
    ...(readString(row.recoveredByReplyId) ? { recoveredByReplyId: readString(row.recoveredByReplyId) } : {}) };
}

function readRecovery(value: unknown): BotChatCard['recovery'] {
  if (!value || typeof value !== 'object') return undefined;
  const row = value as Record<string, unknown>;
  const kinds: readonly ProjectRecoveryFailureKind[] = ['response_headers_timeout', 'network', 'stream_interrupted', 'provider_transient',
    'rate_limited', 'authentication', 'invalid_request', 'configuration', 'permission', 'budget_exhausted',
    'execution_outcome_unknown', 'cancelled', 'fatal'];
  if (!kinds.includes(row.failureKind as ProjectRecoveryFailureKind) || typeof row.retryable !== 'boolean'
    || typeof row.autoAttempts !== 'number' || !Number.isInteger(row.autoAttempts) || row.autoAttempts < 0 || !readString(row.failedTurnId)) return undefined;
  const date = (key: string) => typeof row[key] === 'string' && Number.isFinite(Date.parse(row[key] as string)) ? row[key] as string : undefined;
  return { failureKind: row.failureKind as ProjectRecoveryFailureKind, retryable: row.retryable, autoAttempts: row.autoAttempts,
    failedTurnId: readString(row.failedTurnId), ...(date('retryAt') ? { retryAt: date('retryAt') } : {}),
    ...(readString(row.reservationId) ? { reservationId: readString(row.reservationId) } : {}),
    ...(row.blockedCode === 'RECOVERY_CHECKPOINT_UNAVAILABLE' ? { blockedCode: row.blockedCode } : {}),
    ...(date('deadlineAt') ? { deadlineAt: date('deadlineAt') } : {}) };
}

function readRecoveryWorkState(value: unknown): ProjectWorkState | undefined {
  return ['runnable', 'waiting_children', 'waiting_user', 'retry_wait', 'paused', 'budget_limited', 'blocked_system', 'delivered', 'cancelled']
    .includes(value as string) ? value as ProjectWorkState : undefined;
}

function readCompletionReview(value: unknown): import('@peer-agent/protocol').SessionCompletionReview | null {
  if (!value || typeof value !== 'object') return null;
  const row = value as Record<string, unknown>;
  if (!readString(row.sessionId) || !readString(row.reviewToken) || !readString(row.report) || !Array.isArray(row.criteria)) return null;
  const criteria = row.criteria.flatMap(item => item && typeof item.id === 'string' && typeof item.description === 'string'
    ? [{ id: item.id, description: item.description }] : []);
  return criteria.length ? { sessionId: readString(row.sessionId), reviewToken: readString(row.reviewToken), report: readString(row.report), criteria,
    ...(row.confirmed === true ? { confirmed: true } : {}) } : null;
}

function readActions(value: unknown): BotChatCardAction[] {
  if (!Array.isArray(value)) return [];
  const actions: BotChatCardAction[] = [];
  for (const item of value) {
    if (!item || typeof item !== 'object') continue;
    const record = item as Record<string, unknown>;
    const id = readString(record.id);
    if (!id) continue;
    const channel = readString(record.channel);
    const seam = readString(record.seam);
    const payload = record.payload && typeof record.payload === 'object' && !Array.isArray(record.payload)
      ? record.payload as Record<string, unknown>
      : undefined;
    actions.push({
      id,
      ...(channel ? { channel } : {}),
      ...(seam ? { seam } : {}),
      ...(payload ? { payload } : {}),
    });
  }
  return actions;
}

function readPublicUpdates(value: readonly unknown[]): import('@peer-agent/protocol').ProjectAgentPublicUpdate[] {
  let remaining = 32_000;
  const ids = new Set<string>();
  return value.slice(0, 100).flatMap(item => {
    if (!item || typeof item !== 'object' || remaining <= 0) return [];
    const raw = item as Record<string, unknown>;
    const id = readString(raw.id).slice(0, 100);
    if (!id || ids.has(id) || typeof raw.text !== 'string' || !raw.text.trim()) return [];
    ids.add(id);
    const text = raw.text.slice(0, remaining); remaining -= text.length;
    const role = raw.role === 'opening' || raw.role === 'narration' ? raw.role : undefined;
    return [{ id, text, ...(role ? { role } : {}) }];
  });
}

function readRounds(value: unknown): BotToolRound[] {
  if (!Array.isArray(value)) return [];
  const rounds: BotToolRound[] = [];
  for (const item of value) {
    if (!item || typeof item !== 'object') continue;
    const record = item as Record<string, unknown>;
    const toolCalls: BotToolCall[] = [];
    if (Array.isArray(record.toolCalls)) {
      for (const call of record.toolCalls) {
        if (!call || typeof call !== 'object') continue;
        const raw = call as Record<string, unknown>;
        const name = readString(raw.name);
        if (!name) continue;
        const input = raw.input && typeof raw.input === 'object' && !Array.isArray(raw.input)
          ? raw.input as Record<string, unknown>
          : null;
        const result = raw.result && typeof raw.result === 'object' && !Array.isArray(raw.result)
          ? raw.result as Record<string, unknown>
          : null;
        toolCalls.push({ name, input, result,
          toolCallId: readString(raw.toolCallId) || undefined, trace: readTraceTool(raw.trace),
          durationMs: traceNumber(raw.durationMs), effectStatus: readString(raw.effectStatus) || undefined,
          dispatchOutcome: readString(raw.dispatchOutcome) || undefined,
          ...(typeof raw.evidenceRef === 'string' && raw.evidenceRef.startsWith('tool-result://')
            && raw.evidenceRef.length <= 512 ? { evidenceRef: raw.evidenceRef } : {}),
          ...(typeof raw.startedAtMs === 'number' && Number.isFinite(raw.startedAtMs) && raw.startedAtMs >= 0 && raw.startedAtMs <= 8.64e15 ? { startedAtMs: raw.startedAtMs } : {}),
          ...(typeof raw.endedAtMs === 'number' && Number.isFinite(raw.endedAtMs) && raw.endedAtMs >= 0 && raw.endedAtMs <= 8.64e15 ? { endedAtMs: raw.endedAtMs } : {}),
        });
      }
    }
    rounds.push({ text: readString(record.text), toolCalls });
  }
  return rounds;
}

function readStringList(value: unknown): string[] {
  if (!Array.isArray(value)) return [];
  const items: string[] = [];
  for (const item of value) {
    if (typeof item !== 'string') continue;
    const trimmed = item.trim();
    if (trimmed) items.push(trimmed);
  }
  return items;
}

const PAGE_ARTIFACT_ID = /^[A-Za-z0-9_.:-]{1,80}$/;

function readPageArtifacts(value: unknown): PageArtifactCard[] {
  if (!Array.isArray(value)) return [];
  const byId = new Map<string, PageArtifactCard>();
  for (const item of value) {
    if (!item || typeof item !== 'object') continue;
    const record = item as Record<string, unknown>;
    const pageId = readString(record.pageId);
    const title = readString(record.title);
    const format = record.format === 'html_canvas' || record.format === 'markdown' ? record.format : '';
    const action = record.action === 'updated' || record.action === 'created' ? record.action : '';
    const revision = typeof record.revision === 'number' && Number.isInteger(record.revision) && record.revision >= 1
      ? record.revision : 0;
    if (!PAGE_ARTIFACT_ID.test(pageId) || !title || !format || !action || !revision) continue;
    const next: PageArtifactCard = { pageId, title, format, revision, action };
    const previous = byId.get(pageId);
    if (!previous || next.revision >= previous.revision) byId.set(pageId, next);
  }
  return [...byId.values()];
}

function readString(value: unknown): string {
  return typeof value === 'string' ? value.trim() : '';
}
