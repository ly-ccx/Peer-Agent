import { readMatterFailureDiagnostic } from './matterFailurePresentation.ts';
import { readRuntimeIdentity } from './frozenRuntime.ts';
import { WORK_SESSION_STATUSES } from '@peer-agent/protocol';
/**
 * 档案抽屉的纯状态。打开、定位和布局不碰 IPC。
 * 设置写入由调用方只经已有 IPC 发出。
 */

import type { GoalPlan, MatterGit, MatterPresentationV1, MatterRun, VerificationV2, CoordinationWakeFailure, CoordinationDecisionCard, ExecutionClaimClosure, ExecutionResourceBlocker, CoordinationSessionFacts, ModelReasoningEffort, SessionVerificationDetail, VerificationProgress, WorkingPlanStepStatus, WorkingPlanStepView, WorkingPlanView, WorkSessionDeliveryBinding, WorkSessionFailure } from '@peer-agent/protocol';
import { isMatterPresentationV1, isModelReasoningEffort, normalizeExecutionResourceScope, projectWorkSessionDeliveryBinding, worktreeGateReason } from '@peer-agent/protocol';
import type { I18nRuntime } from '@peer-agent/i18n';
import { coordinationText, coordinationWaitLabel } from '../coordination/coordinationI18n.ts';
import { readCoordinationDecision, readParentCoordinationWait, type ParentCoordinationWait } from '../coordination/coordinationProjection.ts';

// Matches the default --pa-drawer-width. A resized panel uses its stored width.
export const DRAWER_WIDTH = 414;
const MIN_CHAT_WIDTH = 460;
export const DRAWER_MIN_WIDTH = 320;
export const DRAWER_MAX_WIDTH = 520;

export function clampDrawerWidth(width: number): number {
  if (!Number.isFinite(width)) return DRAWER_WIDTH;
  return Math.min(DRAWER_MAX_WIDTH, Math.max(DRAWER_MIN_WIDTH, Math.round(width)));
}

export type DrawerSettingsTab = 'general' | 'brain' | 'memory' | 'permissions';
export type DrawerTab = DrawerSettingsTab | 'watch' | 'timeline';
export type DrawerRoute = DrawerTab | 'overview' | 'settings' | 'objectives' | 'capabilities' | 'tools';
export type DrawerLayout = 'push' | 'cover';
export type TaskGroup = 'needsYou' | 'running' | 'queued' | 'paused' | 'done';

export interface DrawerMemory {
  readonly open: boolean;
  readonly tab: DrawerTab;
  readonly sessionId: string | null;
  readonly objectiveId?: string;
  /** 用户拖拽后的面板宽度。缺省表示从未拖过，回落到 CSS 的 --pa-drawer-width。 */
  readonly width?: number;
}

export interface DrawerStore {
  get(key: string): string | null;
  set(key: string, value: string): void;
}

type WorkerPhase = import('@peer-agent/protocol').WorkSession['workerPhase'];
function readPhase(value: unknown): WorkerPhase {
  const row = value as WorkerPhase;
  if (!row) return;
  switch (row.phase) {
    case 'waiting_headers': case 'executing_tool': case 'settling': return { phase: row.phase };
    case 'streaming': return Number.isSafeInteger(row.chars) && row.chars >= 0 && Number.isFinite(row.elapsedMs) && row.elapsedMs >= 0 ? row : undefined;
    case 'retrying_backoff': return Number.isSafeInteger(row.attempt) && row.attempt >= 2 && Number.isFinite(row.delayMs) && typeof row.timeout === 'boolean' ? row : undefined;
  }
}

export interface DrawerSession {
  readonly workerPhase?: WorkerPhase;
  readonly presentation?: MatterPresentationV1;
  readonly workspaceBinding?: 'git_worktree' | 'in_place';
  readonly runtimeIdentity?: import('./frozenRuntime.ts').RuntimeBadgeIdentity;
  readonly deliveryBinding?: WorkSessionDeliveryBinding;
  readonly followUpEpoch?: number;
  readonly resultRevision?: string;
  readonly matterId?: string | null;
  readonly workingPlan?: WorkingPlanView;
  readonly taskPlan?: GoalPlan;
  readonly parentSessionId?: string;
  readonly followUp?: import('@peer-agent/protocol').FollowUpProjection;
  readonly planId?: string;
  readonly sourceRevision?: string;
  readonly observationRevision?: string;
  readonly verification?: SessionVerificationDetail;
  readonly verificationV2?: VerificationV2;
  readonly verificationActive?: boolean;
  readonly verificationProgress?: VerificationProgress;
  readonly coordination?: CoordinationSessionFacts;
  readonly coordinationDecision?: CoordinationDecisionCard;
  readonly blockedReason?: ParentCoordinationWait;
  readonly coordinationWakeFailure?: CoordinationWakeFailure;
  readonly withdrawalUnknownCallIds?: readonly string[];
  readonly sessionId: string;
  readonly title: string;
  readonly status: string;
  readonly statusLabel: string;
  /** 生命周期决策给出的可取消事实；缺省时 renderer 才退回状态表。 */
  readonly cancelable?: boolean;
  readonly spawnedAt: string;
  readonly updatedAt?: string;
  readonly startedAt?: string;
  readonly endedAt?: string;
  readonly conversationId: string;
  readonly anchorMessageId: string;
  readonly objectiveId?: string;
  readonly modelLabel: string;
  readonly modelProviderId?: string;
  readonly modelId?: string;
  readonly modelEffort?: ModelReasoningEffort;
  readonly summary: string;
  readonly workerOutput?: string;
  readonly failure?: WorkSessionFailure;
  readonly evidenceRefs: readonly string[];
  readonly progress: string;
  readonly resourceBlocker?: ExecutionResourceBlocker;
  readonly executionClaimClosure?: ExecutionClaimClosure;
  readonly retainedUnknownCalls?: readonly string[];
  readonly queuedBehind?: readonly { readonly sessionId: string; readonly title: string }[];
  readonly queueReason?: string;
  readonly supersededBy?: string;
  readonly supersedes?: string;
  readonly workId?: string;
}

export interface DrawerMemoryItem {
  readonly id: string;
  readonly kind: string;
  readonly text: string;
  readonly trust?: string;
  readonly status?: string;
  readonly pinned?: boolean;
}

export interface MemoryRecord {
  readonly scope?: string;
  readonly revision?: string;
  readonly id: string;
  readonly kind: string;
  readonly text: string;
  readonly trust: string;
  readonly status: string;
  readonly pinned: boolean;
  readonly needsReverify?: boolean;
  readonly sourceRefs?: readonly string[];
}

export interface MemoryFilter {
  readonly kind: string;
  readonly trust: string;
  readonly status: string;
}

function normalizeDrawerTab(tab: unknown): DrawerTab {
  switch (tab) {
    case 'brain': case 'capabilities': case 'tools': return 'brain';
    case 'memory': case 'permissions': case 'watch': case 'timeline': return tab;
    default: return 'general';
  }
}
const NEEDS_YOU = new Set(['waiting_user', 'result_ready']);
const RUNNING = new Set(['starting', 'running', 'waiting_agent', 'stopping', 'awaiting_outcome', 'verifying']);
const QUEUED = new Set(['queued']);

export function closedDrawer(): DrawerMemory {
  return { open: false, tab: 'general', sessionId: null };
}

export function drawerLayout(windowWidth: number, sidebarWidth: number, drawerWidth = DRAWER_WIDTH): DrawerLayout {
  return windowWidth - sidebarWidth - drawerWidth >= MIN_CHAT_WIDTH ? 'push' : 'cover';
}

/** 档案列表里的时间：当天只显示时分，同年带月日，跨年再带年份。不展示原始 ISO。 */
export function formatDrawerStamp(iso: string, now = Date.now()): string {
  const parsed = Date.parse(iso);
  if (!Number.isFinite(parsed)) return '';
  const date = new Date(parsed);
  const today = new Date(now);
  const clock = `${String(date.getHours()).padStart(2, '0')}:${String(date.getMinutes()).padStart(2, '0')}`;
  const sameDay = date.getFullYear() === today.getFullYear()
    && date.getMonth() === today.getMonth()
    && date.getDate() === today.getDate();
  if (sameDay) return clock;
  const day = `${date.getMonth() + 1}/${date.getDate()}`;
  if (date.getFullYear() === today.getFullYear()) return `${day} ${clock}`;
  return `${date.getFullYear()}/${day} ${clock}`;
}

export function drawerStorageKey(workspaceId: string): string {
  return `peer.projectAgent.drawer.${workspaceId}`;
}

export function openDrawer(memory: DrawerMemory, tab?: DrawerRoute): DrawerMemory {
  return { ...memory, open: true, tab: normalizeDrawerTab(tab ?? memory.tab) };
}

export function closeDrawer(memory: DrawerMemory): DrawerMemory {
  return { ...memory, open: false };
}

export function selectDrawerTab(memory: DrawerMemory, tab: DrawerRoute): DrawerMemory {
  return openDrawer(memory, tab);
}

/** 拖拽落定宽度。只写合法值，避免把 NaN / 越界宽度带进持久化。 */
export function resizeDrawer(memory: DrawerMemory, width: number): DrawerMemory {
  if (!Number.isFinite(width)) return memory;
  return { ...memory, width: clampDrawerWidth(width) };
}

export function readDrawerMemory(workspaceId: string, store: DrawerStore): DrawerMemory {
  const raw = store.get(drawerStorageKey(workspaceId));
  if (!raw) return closedDrawer();
  try {
    const parsed = JSON.parse(raw) as Partial<DrawerMemory>;
    const tab = normalizeDrawerTab(parsed.tab === 'watch' || parsed.tab === 'timeline' ? 'general' : parsed.tab);
    const rawWidth = (parsed as { width?: unknown }).width;
    const width = typeof rawWidth === 'number' && Number.isFinite(rawWidth)
      ? clampDrawerWidth(rawWidth)
      : undefined;
    return {
      open: false,
      tab,
      sessionId: null,
      ...(width === undefined ? {} : {width}),
    };
  } catch {
    return closedDrawer();
  }
}

export function writeDrawerMemory(workspaceId: string, memory: DrawerMemory, store: DrawerStore): void {
  // Opening and task/objective navigation belong to the current interaction.
  store.set(drawerStorageKey(workspaceId), JSON.stringify({
    tab: memory.tab === 'watch' || memory.tab === 'timeline' ? 'general' : memory.tab,
    ...(memory.width === undefined ? {} : { width: memory.width }),
  }));
}

export function taskGroup(
  status: string,
  followUp?: import('@peer-agent/protocol').FollowUpProjection,
): TaskGroup {
  // 宿主唯一判定优先（ADR 110）：分组不再按 status 各自过滤。
  // 只有真实人工门槛进「需要你」；技术跟进/核验/停止回执未决留在「进行中」；
  // 已签收与已确认停止进「已完成」；暂停、被完成替换承接仍单列，不用完成态遮盖承接关系。
  if (followUp) {
    if (followUp.inCurrentList) {
      if (followUp.owner === 'user') return 'needsYou';
      return QUEUED.has(status) ? 'queued' : 'running';
    }
    return followUp.reason === 'paused' || followUp.reason === 'superseded' ? 'paused' : 'done';
  }
  // 旧记录（宿主未下发 followUp）：保持既有状态表兜底，不新造终态。
  if (NEEDS_YOU.has(status)) return 'needsYou';
  if (RUNNING.has(status)) return 'running';
  if (QUEUED.has(status)) return 'queued';
  if (status === 'paused' || status === 'superseded') return 'paused';
  return 'done';
}

export function groupDrawerSessions(sessions: readonly DrawerSession[]): Record<TaskGroup, DrawerSession[]> {
  const groups: Record<TaskGroup, DrawerSession[]> = {
    needsYou: [],
    running: [],
    queued: [],
    paused: [],
    done: [],
  };
  for (const session of sessions) {
    // The audit index is not a user-facing list. Retired follow-up simply leaves the drawer.
    if (session.followUp?.reason === 'obligation_indexed') continue;
    groups[session.coordinationDecision ? 'needsYou' : session.blockedReason ? 'running' : taskGroup(session.status, session.followUp)].push(session);
  }
  return groups;
}

export type TaskStatusFacts = Pick<DrawerSession, 'followUp' | 'verificationActive' | 'blockedReason' | 'verificationV2' | 'presentation'> & { readonly status: string | null };

export function isVerificationFailed(session: TaskStatusFacts): boolean {
  return session.status === 'verification_failed'
    || (session.status === 'result_ready' && session.followUp?.reason === 'verification_failed');
}

export function deterministicGateBlockedCode(
  verificationV2?: VerificationV2,
  git?: MatterGit | null,
): string | undefined {
  const gate = verificationV2?.deterministic_gate;
  if (gate?.state !== 'blocked') return undefined;
  const raw = gate.codes?.[0];
  if (!raw) return 'blocked';
  return worktreeGateReason(raw, git) ?? raw;
}

export function formatDeterministicGateFact(code: string, isZh: boolean): string {
  const zh: Record<string, string> = {
    dirty_worktree: '工作树有未提交改动',
    no_code_changes: '本次未产生代码提交',
    invalid_or_dirty_commit: '提交记录异常或工作树未清理',
    invalid_worktree_binding: '托管工作树绑定异常',
    invalid_report: '报告未完整保存',
    commit_mismatch: '声明提交与工作树不一致',
    host_diff_mismatch: '代码差异与提交不一致',
    baseline_mismatch: '工作树基线不一致',
    upgrade_required: '只读任务无法交付代码改动',
    unexpected_changes: '调研工作树出现未预期改动',
  };
  const en: Record<string, string> = {
    dirty_worktree: 'Worktree has uncommitted changes',
    no_code_changes: 'No code commit created',
    invalid_or_dirty_commit: 'Invalid commit or dirty worktree',
    invalid_worktree_binding: 'Managed worktree binding invalid',
    invalid_report: 'Report missing or incomplete',
    commit_mismatch: 'Declared commit does not match HEAD',
    host_diff_mismatch: 'Host diff does not match commit',
    baseline_mismatch: 'Worktree baseline mismatch',
    upgrade_required: 'Read-only task cannot deliver code',
    unexpected_changes: 'Unexpected changes in research worktree',
  };
  return (isZh ? zh[code] : en[code]) ?? (isZh ? '交付事实待确认' : 'Delivery facts need attention');
}

/**
 * Only sessions that genuinely ran an independent LLM verifier (and were not blocked
 * by objective L1 worktree/report facts) may expose the "Re-verify (n/3)" action.
 */
export function canReverifySession(
  session: Pick<DrawerSession, 'status' | 'followUp' | 'verification' | 'verificationV2'>,
  verificationV2?: VerificationV2,
): boolean {
  const v2 = verificationV2 ?? session.verificationV2;
  if (v2?.deterministic_gate?.state === 'blocked') return false;
  if (!isVerificationFailed(session)) return false;
  const attempts = session.verification?.reviewAttempts.length ?? 0;
  if (attempts >= 3) return false;
  const semantic = v2?.semantic_verification?.state;
  return attempts > 0 || semantic === 'rejected' || semantic === 'infra_unavailable';
}

export function isActivelyVerifying(session: TaskStatusFacts): boolean {
  // The desktop session and lightweight directory projections can omit the boolean.
  // Their canonical lifecycle status already encodes active verification.
  return !isVerificationFailed(session) && (session.verificationActive ?? session.status === 'verifying');
}

export function matchesVerificationReceipt(session: DrawerSession, receipt: import('@peer-agent/protocol').MatterVerificationReceipt) {
  return session.matterId === receipt.matterId && session.sessionId === receipt.sessionId
    && (session.followUpEpoch ?? 0) === receipt.followUpEpoch && session.resultRevision === receipt.resultRevision;
}

export function hasCompletedReport(session: DrawerSession, run?: MatterRun): boolean {
  return run?.finalizationState?.kind === 'completed'
    && run.sessionId === session.sessionId
    && (run.followUpEpoch ?? 0) === (session.followUpEpoch ?? 0)
    && (!run.resultRevision || !session.resultRevision || run.resultRevision === session.resultRevision);
}

export function isAwaitingBotReport(session: TaskStatusFacts): boolean {
  return session.status === 'result_ready' && session.followUp?.owner === 'bot'
    && !isVerificationFailed(session) && !isActivelyVerifying(session);
}

export function isTaskStatusSpinning(session: TaskStatusFacts): boolean {
  return isActivelyVerifying(session) || session.status === 'starting' || session.status === 'running' || session.status === 'queued';
}

const STALLED_RUNNING_HOST_LABELS = new Set(['推进中断']);

/**
 * Legacy goal projection emits `"推进中断"` when `plan.status === 'executing'` while
 * `runner.status === 'idle'`, even when canonical session status is still actively
 * `'running'` / `'starting'`. Surface calm, honest running copy instead of alarming
 * interruption wording until execution has actually stopped or failed.
 */
export function isStalledRunningStatusLabel(status: string, statusLabel?: string | null): boolean {
  return (status === 'running' || status === 'starting')
    && typeof statusLabel === 'string'
    && STALLED_RUNNING_HOST_LABELS.has(statusLabel.trim());
}

export function formatDrawerSessionStatus(session: DrawerSession, i18n: Pick<I18nRuntime, 't' | 'locale'>,
  fallback?: string, parentActive = false, verificationV2?: VerificationV2, matterGit?: MatterGit | null): string {
  const isZh = i18n.locale.startsWith('zh');
  // ADR 164 §5.2: Backend MatterPresentationV1 is the single source of truth when present.
  if (session.presentation) {
    return session.presentation.badgeLabel[isZh ? 'zh' : 'en'];
  }
  const known = WORK_SESSION_STATUSES.find(status => status === session.status);
  const blockedCode = deterministicGateBlockedCode(verificationV2 ?? session.verificationV2, matterGit);
  if (session.coordinationDecision) return coordinationText(i18n, 'projectAgent.coordination.needsYou');
  if (session.blockedReason && session.coordinationWakeFailure && !parentActive) {
    const { code, retryAtMs } = session.coordinationWakeFailure;
    const key = retryAtMs === null ? 'projectAgent.coordination.wakeFailed' : 'projectAgent.coordination.wakeRetry';
    const reason = code === 'model_timeout' ? i18n.t('projectAgent.matterFailure.model_timeout')
      : code === 'model_transport_failed' ? i18n.t('projectAgent.matterFailure.model_transport_failed') : code;
    return coordinationText(i18n, key).replace('{code}', reason);
  }
  if (session.blockedReason) return coordinationWaitLabel(i18n, session.blockedReason, parentActive);
  if (isActivelyVerifying(session)) return i18n.t('projectAgent.chat.activity.verification');
  if (blockedCode) return formatDeterministicGateFact(blockedCode, isZh);
  if (isVerificationFailed(session)) return i18n.t('projectAgent.chat.work.verificationFailed');
  if (isAwaitingBotReport(session)) return i18n.t('projectAgent.chat.work.awaitingReport');
  if (session.status === 'blocked') return i18n.t('projectAgent.lineage.blocked');
  if (['stopping','awaiting_outcome'].includes(session.status)) return i18n.t(`projectAgent.chat.sessionState.${session.status}` as 'projectAgent.chat.sessionState.stopping' | 'projectAgent.chat.sessionState.awaiting_outcome');
  if (session.coordination?.action === 'handoff' && session.coordination.phase === 'stopping') return i18n.t('projectAgent.task.coordination.handoff');
  if (session.resourceBlocker?.kind === 'protection') return i18n.t(session.resourceBlocker.code === 'execution_outcome_unknown'
    ? 'projectAgent.drawer.resourceOutcomeUnknown' : 'projectAgent.drawer.resourceStopUnconfirmed');
  if (session.resourceBlocker?.kind === 'recovery') return i18n.t('projectAgent.drawer.resourceRecovery');
  if (session.queueReason === 'dependency_missing') return i18n.t('projectAgent.drawer.dependencyMissing');
  if (session.queueReason === 'disk_space') return i18n.t('projectAgent.drawer.diskSpace');
  if (session.queueReason === 'isolation_failed') return i18n.t('projectAgent.drawer.isolationFailed');
  if (session.queuedBehind?.length) {
    return i18n.t(session.queueReason === 'dependency_failed'
      ? 'projectAgent.drawer.dependencyFailed' : 'projectAgent.drawer.queuedBehind',
      { tasks: session.queuedBehind.map(item => item.title).join(', ') });
  }
  if (isStalledRunningStatusLabel(session.status, session.statusLabel)
    || isStalledRunningStatusLabel(session.status, fallback)) {
    return i18n.t('projectAgent.chat.sessionState.runningAwaitingOutput');
  }
  return fallback || session.statusLabel || (known === 'waiting_user' ? i18n.t('projectAgent.chat.work.waiting') : known ? i18n.t(`projectAgent.chat.sessionState.${known}`) : i18n.t('projectAgent.chat.work.unavailable'));
}

function planInteger(value: unknown, minimum: number): value is number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= minimum;
}

function planText(value: unknown, maxChars: number): value is string {
  return typeof value === 'string' && value.trim().length > 0 && Array.from(value).length <= maxChars;
}

function planStepStatus(value: unknown): value is WorkingPlanStepStatus {
  return value === 'pending' || value === 'in_progress' || value === 'completed' || value === 'blocked';
}

const WORKING_PLAN_TIMESTAMP = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}:\d{2})$/i;

function readWorkingPlan(raw: unknown): WorkingPlanView | undefined {
  if (!raw || typeof raw !== 'object') return;
  const { epoch, revision, updatedAt, summary, invariants, completed, total, blocked, steps } = raw as Record<string, unknown>;
  if (!planInteger(epoch, 0) || !planInteger(revision, 1)
    || typeof updatedAt !== 'string' || updatedAt.length > 64
    || !WORKING_PLAN_TIMESTAMP.test(updatedAt) || !Number.isFinite(Date.parse(updatedAt))
    || (summary != null && !planText(summary, 200))
    || (invariants !== undefined && (!Array.isArray(invariants) || invariants.length > 6 || !invariants.every(item => planText(item, 160))))
    || !planInteger(completed, 0) || !planInteger(blocked, 0) || !planInteger(total, 1)
    || !Array.isArray(steps) || steps.length !== total || total > 12) return;

  const parsedSteps: WorkingPlanStepView[] = [];
  let completedCount = 0;
  let blockedCount = 0;
  let inProgressCount = 0;
  for (const step of steps) {
    if (!step || typeof step !== 'object') return;
    const { title, status, check, note } = step as Record<string, unknown>;
    if (!planText(title, 120) || !planStepStatus(status)
      || (check != null && !planText(check, 160))
      || (note != null && !planText(note, 200))) return;
    completedCount += Number(status === 'completed');
    blockedCount += Number(status === 'blocked');
    inProgressCount += Number(status === 'in_progress');
    parsedSteps.push({ title, status, ...(check != null ? { check } : {}), ...(note != null ? { note } : {}) });
  }
  if (completedCount !== completed || blockedCount !== blocked || inProgressCount > 1) return;
  return {
    epoch, revision, updatedAt, completed, total, blocked, steps: parsedSteps,
    ...(summary != null ? { summary } : {}),
    ...(invariants !== undefined ? { invariants: [...invariants] } : {}),
  };
}

export function readDrawerSession(raw: unknown): DrawerSession | null {
  if (!raw || typeof raw !== 'object') return null;
  const record = raw as Record<string, unknown>;
  const sessionId = readString(record.sessionId);
  if (!sessionId) return null;
  const origin = record.origin && typeof record.origin === 'object'
    ? record.origin as Record<string, unknown>
    : {};
  const cancellation = origin.cancellation && typeof origin.cancellation === 'object'
    ? origin.cancellation as Record<string, unknown> : {};
  const withdrawalUnknownCallIds = record.status === 'cancelled' && cancellation.phase === 'completed'
    && cancellation.disposition === 'user_withdrawn' ? readStringList(cancellation.evidenceCalls) : [];
  const report = record.report && typeof record.report === 'object'
    ? record.report as Record<string, unknown>
    : {};
  const verification = readVerification(report.verification, sessionId);
  const verificationV2 = readVerificationV2(record.verificationV2);
  const progress = record.verificationProgress as VerificationProgress | undefined;
  const validProgress = progress && typeof progress.continuationId === 'string'
    && Number.isSafeInteger(progress.observationCount) && progress.observationCount >= 0
    && Number.isFinite(Date.parse(progress.startedAt)) && Number.isFinite(Date.parse(progress.lastProgressAt))
    && ['ready', 'requesting', 'tools', 'completed'].includes(progress.phase);
  const runtimeIdentity = readRuntimeIdentity(record.runtimeIdentity);
  const epoch = record.followUpEpoch;
  const workingPlan = readWorkingPlan(record.workingPlan);
  const rawTaskPlan = record.taskPlan && typeof record.taskPlan === 'object'
    ? record.taskPlan as Record<string, unknown>
    : null;
  const taskPlan = rawTaskPlan && readString(rawTaskPlan.planId) && readString(rawTaskPlan.conversationId)
    ? rawTaskPlan as unknown as GoalPlan
    : undefined;
  const deliveryBinding = projectWorkSessionDeliveryBinding(record.deliveryBinding);
  const presentation = isMatterPresentationV1(record.presentation) ? record.presentation : undefined;
  const workspaceBinding = record.workspaceBinding === 'git_worktree' || record.workspaceBinding === 'in_place'
    ? record.workspaceBinding
    : undefined;
  return {
    sessionId,
    ...(presentation ? { presentation } : {}),
    ...(workspaceBinding ? { workspaceBinding } : {}),
    ...(runtimeIdentity ? { runtimeIdentity } : {}),
    ...(record.matterId === null || typeof record.matterId === 'string' ? { matterId: record.matterId } : {}),
    ...(workingPlan ? { workingPlan } : {}),
    ...(taskPlan ? { taskPlan } : {}),
    workerPhase: record.status === 'running' ? readPhase(record.workerPhase) : undefined,
    ...(deliveryBinding ? { deliveryBinding } : {}),
    ...(typeof epoch === 'number' && Number.isSafeInteger(epoch) && epoch >= 0 ? { followUpEpoch: epoch } : {}),
    ...(readString(origin.parentSessionId) ? { parentSessionId: readString(origin.parentSessionId) } : {}),
    ...(readString(report.planId) || readString(record.planId) ? { planId: readString(report.planId) || readString(record.planId) } : {}),
    ...(readString(record.resultRevision) ? { resultRevision: readString(record.resultRevision) } : {}),
    sourceRevision: readString(record.sourceRevision),
    observationRevision: readString(record.observationRevision),
    ...(verification ? { verification } : {}),
    ...(verificationV2 ? { verificationV2 } : {}),
    ...(typeof record.verificationActive === 'boolean' ? { verificationActive: record.verificationActive } : {}),
    ...(validProgress ? { verificationProgress: progress } : {}),
    ...(readFollowUpProjection(record.followUp) ? { followUp: readFollowUpProjection(record.followUp) } : {}),
    ...(record.status === 'waiting_user' ? { coordinationDecision: readCoordinationDecision(record.coordinationDecision) } : {}),
    ...(record.status === 'waiting_agent' ? {
      blockedReason: readParentCoordinationWait(record.blockedReason),
      coordinationWakeFailure: readWakeFailure(record.coordinationWakeFailure),
    } : {}),
    ...(readCoordination(record.coordination) ? {coordination:readCoordination(record.coordination)} : {}),
    ...(withdrawalUnknownCallIds.length ? { withdrawalUnknownCallIds } : {}),
    title: readString(record.title) || sessionId,
    status: readString(record.status),
    statusLabel: readString(record.statusLabel),
    ...(typeof record.cancelable === 'boolean' ? {cancelable:record.cancelable} : {}),
    spawnedAt: readString(record.spawnedAt),
    ...(readString(record.updatedAt) ? { updatedAt: readString(record.updatedAt) } : {}),
    ...(readString(record.startedAt) ? { startedAt: readString(record.startedAt) } : {}),
    ...(readString(record.endedAt) ? { endedAt: readString(record.endedAt) } : {}),
    conversationId: readString(record.conversationId),
    anchorMessageId: readString(origin.anchorMessageId),
    ...(readString(origin.objectiveId) ? {objectiveId:readString(origin.objectiveId)} : {}),
    ...readFrozenWorkerModel(origin.modelSelection),
    // This drawer field is the task instruction disclosure. Worker output now
    // has a distinct source; it must not be relabeled as task instructions.
    summary: readString(report.taskBrief) || (report.contentSource ? '' : readString(report.summary)),
    ...(report.contentSource && readString(report.summary)
      ? { workerOutput: readString(report.summary) }
      : readString(origin.lastWorkerOutput)
        ? { workerOutput: readString(origin.lastWorkerOutput) }
        : {}),
    ...(readSessionFailure(report.failure, origin.error) ? { failure: readSessionFailure(report.failure, origin.error) } : {}),
    evidenceRefs: readStringList(report.evidenceRefs),
    progress: readString(record.statusLabel),
    queueReason: readString(record.queueReason),
    ...(readResourceBlocker(record.resourceBlocker) ? { resourceBlocker: readResourceBlocker(record.resourceBlocker) } : {}),
    ...(readClaimClosure(record.executionClaimClosure) ? { executionClaimClosure: readClaimClosure(record.executionClaimClosure) } : {}),
    ...(readRetainedUnknownCalls(record.retainedUnknowns).length ? { retainedUnknownCalls: readRetainedUnknownCalls(record.retainedUnknowns) } : {}),
    supersededBy: readString(record.supersededBy),
    supersedes: readString(record.supersedes) || readString(origin.supersedes),
    workId: readString(origin.workId),
    queuedBehind: Array.isArray(record.queuedBehind) ? record.queuedBehind.flatMap(item => {
      if (!item || typeof item !== 'object') return [];
      const row = item as Record<string, unknown>;
      const id = readString(row.sessionId);
      return id ? [{ sessionId: id, title: readString(row.title) || id }] : [];
    }) : [],
  };
}

export function readMemoryItems(raw: unknown): DrawerMemoryItem[] {
  return readMemoryRecords(raw)
    .filter((item) => item.status === 'active' && !item.needsReverify)
    .map((item) => ({
      id: item.id,
      kind: item.kind,
      text: item.text,
      trust: item.trust,
      status: item.status,
      pinned: item.pinned,
    }));
}

export function readMemoryRecords(raw: unknown): MemoryRecord[] {
  if (!Array.isArray(raw)) return [];
  const items: MemoryRecord[] = [];
  for (const item of raw) {
    if (!item || typeof item !== 'object') continue;
    const record = item as Record<string, unknown>;
    const id = readString(record.id);
    const text = readString(record.text);
    if (!id || !text) continue;
    items.push({
      id,
      ...(readString(record.scope) ? {scope: readString(record.scope)} : {}),
      ...(readString(record.revision) ? {revision: readString(record.revision)} : {}),
      kind: readString(record.kind) || 'fact',
      text,
      trust: readString(record.trust) || 'stated',
      status: readString(record.status) || 'active',
      pinned: record.pinned === true,
      needsReverify: record.needsReverify === true,
      sourceRefs: readStringList(record.sourceRefs),
    });
  }
  return items;
}

export function filterMemoryRecords(items: readonly MemoryRecord[], filter: MemoryFilter): MemoryRecord[] {
  return items.filter((item) => {
    if (filter.kind && item.kind !== filter.kind) return false;
    if (filter.trust && item.trust !== filter.trust) return false;
    if (filter.status && item.status !== filter.status) return false;
    return true;
  });
}

export function conversationModelLabel(preview: unknown): string {
  if (!preview || typeof preview !== 'object') return '';
  const resolutions = (preview as { resolutions?: unknown }).resolutions;
  if (!Array.isArray(resolutions)) return '';
  for (const row of resolutions) {
    if (!row || typeof row !== 'object') continue;
    const record = row as Record<string, unknown>;
    if (record.role !== 'project_agent') continue;
    return readString(record.label);
  }
  return '';
}

export function briefFromMemories(items: readonly DrawerMemoryItem[]): string {
  const pinned = items.find((item) => item.kind === 'responsibility') ?? items[0];
  return pinned?.text ?? '';
}

function isPlaceholderModelToken(value: string) {
  return value.trim().toLowerCase() === 'default';
}

function readFrozenWorkerModel(selection: unknown): Pick<DrawerSession, 'modelLabel' | 'modelProviderId' | 'modelId' | 'modelEffort'> {
  const worker = (selection as { worker?: unknown } | null)?.worker;
  const record = worker && typeof worker === 'object' ? worker as Record<string, unknown> : {};
  const modelId = readString(record.modelId);
  const modelProviderId = readString(record.modelProviderId);
  const usableId = isPlaceholderModelToken(modelId) ? '' : modelId;
  const usableProvider = isPlaceholderModelToken(modelProviderId) || modelProviderId.toLowerCase() === 'native' ? '' : modelProviderId;
  const usableLiteral = isPlaceholderModelToken(readString(worker)) ? '' : readString(worker);
  const modelEffort = record.reasoningEffort;
  return {
    modelLabel: usableId || usableProvider || usableLiteral,
    ...(usableId ? { modelId: usableId } : {}),
    ...(usableProvider ? { modelProviderId: usableProvider } : {}),
    ...(isModelReasoningEffort(modelEffort) ? { modelEffort } : {}),
  };
}

function readWakeFailure(value: unknown): CoordinationWakeFailure | undefined {
  if (!value || typeof value !== 'object') return;
  const { code, retryAtMs } = value as Record<string, unknown>;
  if (typeof code !== 'string' || !/^[a-zA-Z0-9_.-]{1,100}$/.test(code)) return;
  if (retryAtMs === null || (typeof retryAtMs === 'number' && Number.isFinite(retryAtMs))) return { code, retryAtMs };
}

function readStringList(value: unknown): string[] {
  if (!Array.isArray(value)) return [];
  return value.filter((item): item is string => typeof item === 'string' && item.trim() !== '').map((item) => item.trim());
}

function readString(value: unknown): string {
  return typeof value === 'string' ? value.trim() : '';
}

function readSessionFailure(
  rawFailure: unknown,
  originError: unknown,
): WorkSessionFailure | undefined {
  if (rawFailure && typeof rawFailure === 'object') {
    const rec = rawFailure as Record<string, unknown>;
    const code = readString(rec.code) || readString(originError);
    if (code) {
      const message = readString(rec.message);
      const at = readString(rec.at);
      return {
        code,
        ...(message && message !== code ? { message } : {}),
        ...(at ? { at } : {}),
        ...readMatterFailureDiagnostic(rec),
        ...(typeof rec.failureSummary === 'string' && rec.failureSummary.trim()
          ? { failureSummary: rec.failureSummary.trim().slice(0, 240) } : {}),
      };
    }
  }
  const fallback = readString(originError);
  return fallback ? { code: fallback } : undefined;
}

function readVerificationV2(value: unknown): VerificationV2 | undefined {
  if (!value || typeof value !== 'object') return undefined;
  const row = value as Record<string, unknown>;
  const gate = row.deterministic_gate;
  if (!gate || typeof gate !== 'object') return undefined;
  const gateRecord = gate as Record<string, unknown>;
  const state = gateRecord.state;
  if (state !== 'passed' && state !== 'pending' && state !== 'blocked') return undefined;
  const codes = state === 'blocked'
    ? (Array.isArray(gateRecord.codes) ? gateRecord.codes.filter((c): c is string => typeof c === 'string' && c.trim() !== '') : [])
    : undefined;
  const deterministic_gate: VerificationV2['deterministic_gate'] = state === 'blocked'
    ? { state: 'blocked', codes: codes ?? [] }
    : { state };
  const semRaw = row.semantic_verification;
  let semantic_verification: VerificationV2['semantic_verification'] = null;
  if (semRaw && typeof semRaw === 'object') {
    const sem = semRaw as Record<string, unknown>;
    if (sem.state === 'passed' || sem.state === 'rejected' || sem.state === 'infra_unavailable' || sem.state === 'skipped') {
      semantic_verification = sem as VerificationV2['semantic_verification'];
    }
  }
  const execStatus = typeof row.execution_status === 'string' ? row.execution_status : 'completed';
  const validity = typeof row.delivery_validity === 'string' ? row.delivery_validity : 'valid';
  return {
    revision: typeof row.revision === 'string' ? row.revision : '',
    execution_status: execStatus as VerificationV2['execution_status'],
    delivery_validity: validity as VerificationV2['delivery_validity'],
    deterministic_gate,
    semantic_verification,
  };
}

function readVerification(value: unknown, sessionId: string): SessionVerificationDetail | undefined {
  if (!value || typeof value !== 'object') return undefined;
  const row = value as SessionVerificationDetail;
  if (row.sessionId !== sessionId || !['passed', 'failed', 'partial', 'unverifiable'].includes(row.outcome)
    || !Array.isArray(row.checks) || !Array.isArray(row.reviewAttempts) || !Array.isArray(row.outputs)) return undefined;
  const summary = readString((row as { summary?: unknown }).summary);
  const error = readString((row as { error?: unknown }).error);
  return { ...row,
    ...(summary ? { summary } : {}),
    ...(error ? { error } : {}),
    checks: row.checks.filter(check => check && typeof check.name === 'string'
    && ['passed', 'failed'].includes(check.result) && Array.isArray(check.evidenceRefs)),
    reviewAttempts: row.reviewAttempts.filter(attempt => attempt && typeof attempt.verifierRunId === 'string'
      && typeof attempt.failureReason === 'string' && Array.isArray(attempt.failedCriteria) && Array.isArray(attempt.missingEvidence)),
    outputs: row.outputs.filter(output => output && typeof output.evidenceRef === 'string' && typeof output.summary === 'string') };
}

function readCoordination(value: unknown): CoordinationSessionFacts | undefined {
  if (!value || typeof value !== 'object') return undefined;
  const row=value as Record<string,unknown>;
  const action=['parallel','augment','revise','query','answer','cancel','replace','handoff','resume'].find(item=>item===row.action);
  const phase=['recorded','stopping','awaiting_outcome','ready','started','completed','blocked'].find(item=>item===row.phase);
  if (!action || !phase || !readString(row.operationId) || !Number.isSafeInteger(row.goalRevision)) return undefined;
  return {operationId:readString(row.operationId), action:action as CoordinationSessionFacts['action'], phase:phase as CoordinationSessionFacts['phase'],
    executionAdmission: ['queued', 'admitted', 'rejected'].includes(String(row.executionAdmission)) ? row.executionAdmission as CoordinationSessionFacts['executionAdmission'] : undefined,
    executionEffect: ['pending', 'applied', 'unknown', 'rejected'].includes(String(row.executionEffect)) ? row.executionEffect as CoordinationSessionFacts['executionEffect'] : undefined,
    executionAttemptRef: readString(row.executionAttemptRef),
    goalRevision:row.goalRevision as number, reason:readString(row.reason), priorSessionId:readString(row.priorSessionId),
    replacementSessionId:readString(row.replacementSessionId), replacementTitle:readString(row.replacementTitle)};
}



/**
 * 宿主下发的跟进责任（ADR 110）。`inCurrentList` 是宿主派生事实：与 `owner` 不一致时按
 * `owner` 纠正，renderer 不能据此伪造“退出列表”或“留在列表”。字段残缺返回 undefined，
 * 由消费端 fail closed。`reason` 只作诊断。
 */
function readFollowUpProjection(value: unknown): import('@peer-agent/protocol').FollowUpProjection | undefined {
  if (!value || typeof value !== 'object') return undefined;
  const record = value as Record<string, unknown>;
  const owner = record.owner;
  const reason = readString(record.reason);
  if ((owner !== 'bot' && owner !== 'user' && owner !== 'none') || !reason) return undefined;
  return {
    owner,
    inCurrentList: owner !== 'none',
    reason: reason as import('@peer-agent/protocol').FollowUpProjection['reason'],
  };
}

function readClaimClosure(raw: unknown): ExecutionClaimClosure | undefined {
  if (!raw || typeof raw !== 'object') return undefined;
  const row = raw as Record<string, unknown>;
  const execution = row.execution;
  if (!execution || typeof execution !== 'object') return undefined;
  const scope = execution as Record<string, unknown>;
  if (typeof row.closureId !== 'string' || typeof row.claimId !== 'string' || typeof row.resourceRef !== 'string'
    || typeof row.authorityRef !== 'string' || typeof row.at !== 'string' || !Array.isArray(row.unknownCalls)
    || !['verified_dead', 'legacy_user_confirmed'].includes(String(row.proof))
    || typeof scope.planId !== 'string' || typeof scope.sessionId !== 'string' || typeof scope.executionEpoch !== 'string') return undefined;
  return { closureId: row.closureId, claimId: row.claimId, claimRevision: Number(row.claimRevision) || 0,
    execution: { planId: scope.planId, sessionId: scope.sessionId, executionEpoch: scope.executionEpoch },
    resourceRef: row.resourceRef, unknownCalls: row.unknownCalls.filter((id): id is string => typeof id === 'string'),
    authorityRef: row.authorityRef, proof: row.proof as 'verified_dead' | 'legacy_user_confirmed', scope: 'managed_execution', at: row.at };
}
function readRetainedUnknownCalls(raw: unknown): readonly string[] {
  if (!Array.isArray(raw)) return [];
  return [...new Set(raw.flatMap(row => row && typeof row === 'object' && Array.isArray((row as Record<string, unknown>).unknownCalls)
    ? ((row as Record<string, unknown>).unknownCalls as unknown[]).filter((id): id is string => typeof id === 'string') : []))];
}
function readResourceBlocker(raw: unknown): ExecutionResourceBlocker | undefined {
  if (!raw || typeof raw !== 'object') return undefined;
  const row = raw as Record<string, unknown>;
  if (row.kind === 'recovery' && readString(row.code)) return { kind: 'recovery', code: readString(row.code), nextAction: 'inspect_resource_recovery', resourceRef: readString(row.resourceRef) || undefined };
  const resourceRef = readString(row.resourceRef), claimId = readString(row.claimId);
  if (!resourceRef || !claimId) return undefined;
  if (row.kind === 'owner' && row.code === 'resource_busy' && readString(row.sessionId)) return {
    kind: 'owner', code: 'resource_busy', resourceRef, claimId, sessionId: readString(row.sessionId), title: readString(row.title) };
  if (row.kind === 'protection' && (row.code === 'execution_outcome_unknown' || row.code === 'execution_stop_unconfirmed')) {
    // The declared scope names what an unknown outcome actually protects (ADR 127 §5.7).
    // An unparseable scope is dropped, never guessed: the resourceRef still carries the raw identity.
    const scope = normalizeExecutionResourceScope(row.scope);
    return {
      kind: 'protection', code: row.code, resourceRef, claimId, sessionId: readString(row.sessionId) || undefined,
      nextAction: row.code === 'execution_outcome_unknown' ? 'reconcile_execution_outcome' : 'confirm_execution_stopped',
      operationId: readString(row.operationId) || undefined, evidenceCalls: readStringList(row.evidenceCalls),
      closeClaimAvailable: row.closeClaimAvailable === true, ...(scope ? { scope } : {}) };
  }
  return undefined;
}
