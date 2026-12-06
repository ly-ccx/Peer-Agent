import { setImmediate as yieldToEventLoop } from 'node:timers/promises';
import { CONTINUITY_CAPABILITY_IDS } from './working-context-specs.mjs';
import { INTERACTIVE_INSPECT_CAPABILITY, INTERACTIVE_PUBLISH_CAPABILITY } from '@peer-agent/protocol';
import { interactiveRoleAllows, workSessionCapabilityRequirements } from '../interactive-results/role-policy.mjs';
import { controlProjectWork } from './work-control.mjs';
import { executionAdmissionDenial } from './execution-admission.mjs';
import { createSessionControl } from './session-control.mjs';
import { createResourceWaitPort } from './resource-wait.ts';
import { createSessionResourceContention } from './session-resource-contention.mjs';
import { executionIdentity, sameExecution } from './session-control-kernel.mjs';
import { createSessionCancellation } from './session-cancellation.mjs';
import { createExecutionObligationService } from './execution-obligation.mjs';
import { createUnknownOutcomeResolver } from './unknown-outcome-resolution.mjs';
import { createUnknownOutcomeReconciler } from './unknown-outcome-reconciliation.mjs';
import { localRecorderIdentity } from './execution-recorder.mjs';
import { createSessionTakeover } from './session-takeover.mjs';
import { takeoverBlocker } from './session-repair.mjs';
import { supervisionRecovery } from './supervision-recovery.mjs';
import { createCoordinationLifecycle } from './coordination-lifecycle.mjs';
import { sessionExecutionCurrent } from './execution-ownership.mjs';
import { workBudgetBinding } from './work-budget.mjs';
import { createDelegatedPlanCatalog } from './delegated-plan-catalog.mjs';
import { createSessionReadQuery } from './session-read-query.mjs';
import { createSessionParentFacts } from './session-parent-facts.mjs';
import { createSessionConversationFacts } from './session-conversation-facts.mjs';
import { createAgentCommunication } from './agent-communication.mjs';
import { createLegacyCriterionRecovery } from './criterion-recovery.mjs';
import { verificationContentHash } from './verification-completion.mjs';
import { verificationProgressFromPlan } from './verification-progress.mjs';
import { buildVerificationDetail } from './verification-detail.mjs';
import { sessionFactsFromPlan } from './session-facts.mjs';
import { admitDelegationCriteria } from './criterion-authority.mjs';
import { delegationCapabilityRequirements, evaluateDelegationCapabilities, validCapabilityRequirements } from './capability-admission.mjs';
import { isHostHandoffPause } from './session-host-handoff.mjs';
import { hasCurrentUserUrgency, isCanonicalUserInput } from './user-priority.mjs';
import path from 'node:path';
import { createExecutionScheduler } from './execution-scheduler.mjs';
import { randomUUID } from 'node:crypto';

import { encodeResourceFeedbackTransport, normalizeResourceFeedbackList, restoreResourceFeedbackTransport, projectWorkSession, projectWorkSessionDeliveryBinding, resolveRoleModel } from '@peer-agent/protocol';

import { canConsumeRequestedUserInput } from '../goal-plan-store.mjs';
import { normalizeInputAttachments } from './input-queue.mjs';
import { createSnapshot } from '../memory/memory-snapshot.mjs';
import { decideSessionAcceptance } from './acceptance.mjs';
import { createSessionContinuity } from './session-continuity.mjs';
import { createSessionHandoff } from './session-handoff.mjs';
import { digestApprovalArgs } from './approval-store.mjs';
import { readLocalPlanApproval } from './local-plan-approval.mjs';
import { spawnIdentity, identityFromPlan } from './spawn-identity.mjs';
import { buildSessionReport } from './session-report.mjs';
import { sessionObservationRevision } from './session-observation-revision.mjs';
import { resultCanBeAccepted, needsCompletionReview, projectCompletionReview, confirmCompletionReview } from './session-completion.mjs';

/**
 * 开任务：冻结模型 → 子会话 → 委托消息 → GoalPlan → 排队或启动。
 * ExecutionScheduler 负责槽位、优先级与依赖；监督者只持久化准入并启动 Runner。
 * 只读写入判定在 evaluateWorkSessionWrite。协议里的 writeScope 只有 workspace_and_boundaries，不能用来表示禁止写。
 * 开任务时把当时的 active 记忆 id 冻成 memorySnapshotId。
 * 事件 kind 用 session_started / cancelled，收件箱映射留给 B2-05。
 * spawn(input, context)。调度端口把父会话、工作区和可选的历史背景快照一并传进来。
 * message intent amend 写入「来自项目代理转达：用户说……」。
 * 任务正在等用户时，这句话就是回答，并恢复执行。
 * 任务仍在跑时，只写入子会话和一条 user_correction，下一回合开始时生效，不取消未完成任务。
 * 聊天表面的纠正路由会收尾剩余工作，并入不能走那条取消。
 * spawn 带 supersedes 时先建好新会话，再停旧会话，并且不把名额让给更早的排队任务。
 * 新会话没建成时，旧会话保持原状。已经结束的会话不能 amend。
 * settle 在任务完成后计算结论。只有代理回复已经引用该任务、策略允许、关闭闸门通过，才写入代签。
 */

const TERMINAL = new Set(['completed', 'failed', 'cancelled']);
const WRITE_CAPABILITIES = new Set(['local.file.write', 'local.file.edit', 'local.shell.exec']);
const WRITE_KINDS = new Set(['file-write', 'shell']);
const WRITE_TOOLS = new Set(['write_file', 'edit_file', 'bash']);
const READ_ONLY_CAPABILITIES = new Set([
  ...CONTINUITY_CAPABILITY_IDS,
  'local.file.read', 'local.file.list', 'local.file.search', 'local.search.aggregate', 'local.image.read',
  'local.git.query',
  INTERACTIVE_INSPECT_CAPABILITY,
  'local.goal.get_plan', 'local.goal.update_task', 'local.goal.revise_plan',
  'local.goal.record_evidence', 'local.interaction.request_user_input',
  'local.goal.explore',
  'local.delegation.send_agent_message',
]);
const ROLE_SLOTS = [
  ['session_worker', 'worker'],
  ['explorer', 'explorer'],
  ['verifier', 'verifier'],
  ['visual_verifier', 'visualVerifier'],
];

export function evaluateWorkSessionWrite(plan, action = {}) {
  if (plan?.delegationOrigin && action.executionIdentity && !sameExecution(action.executionIdentity, executionIdentity(plan)))
    return { allowed: false, error: 'execution_revision_stale' };
  if (!sessionExecutionCurrent(plan)) return { allowed: false, error: 'work_execution_stopped' };
  const resourceDenial = executionAdmissionDenial(plan, action);
  if (resourceDenial) return { allowed: false, error: resourceDenial };
  const requiredCapabilities = workSessionCapabilityRequirements(plan?.delegationOrigin);
  if (!interactiveRoleAllows(action.capabilityId, action.turnProfile, requiredCapabilities)) return { allowed: false, error: 'interactive_role_denied' };
  if (action.capabilityId === INTERACTIVE_PUBLISH_CAPABILITY && (!plan?.delegationOrigin || !action.executionIdentity
    || !sameExecution(action.executionIdentity, executionIdentity(plan)))) return { allowed: false, error: 'interactive_execution_stale' };
  if (plan?.delegationOrigin?.readOnly !== true) return { allowed: true };
  return readOnlyWorkCapabilityAllowed(action, requiredCapabilities) ? { allowed: true } : { allowed: false, error: 'read_only', message: '只读任务不能写入。' };
}

/** Inventory has no execution grant. Actual dispatch additionally checks plan/epoch above. */
export function readOnlyWorkCapabilityAllowed(action = {}, requiredCapabilities = undefined) {
  const capabilityId = typeof action.capabilityId === 'string' ? action.capabilityId : '';
  const permissionKind = typeof action.permissionKind === 'string' ? action.permissionKind : '';
  const toolName = typeof action.toolName === 'string'
    ? action.toolName
    : (typeof action.name === 'string' ? action.name : '');
  const writing = WRITE_CAPABILITIES.has(capabilityId)
    || WRITE_KINDS.has(permissionKind)
    || WRITE_TOOLS.has(toolName);
  // Bookkeeping of task facts and loading Skill text do not execute project mutations.
  const reading = READ_ONLY_CAPABILITIES.has(capabilityId) || capabilityId.startsWith('local.skill.')
    || (capabilityId.startsWith('local.mcp.') && ['L0_inert', 'L1_local_read'].includes(action.riskLevel));
  const internalPublication = capabilityId === INTERACTIVE_PUBLISH_CAPABILITY
    && (action.riskLevel === undefined || ['L2_local_write', 'L2_low_write'].includes(action.riskLevel));
  return !writing && (reading || internalPublication) && interactiveRoleAllows(capabilityId, action.turnProfile, requiredCapabilities);
}

export function resolvePlanApproval(policy, input = {}) {
  const mode = policy === 'always' || policy === 'writes' ? policy : 'never';
  if (mode === 'always') return true;
  if (mode === 'writes') return input?.readOnly !== true;
  return false;
}

export function createSessionSupervisor({
  conversationStore,
  goalPlanStore,
  goalRunner = null,
  objectives = null,
  executionScheduler = goalRunner?.executionScheduler ?? null,
  isolationPlanner = goalRunner?.isolationPlanner ?? null,
  canManageWorkspace = () => true,
  unknownOutcomePolicy = null,
  catalog = [],
  resolveModel = null,
  memoryStore = null,
  captureMemorySnapshot = true,
  routing = null,
  projectPolicy = null,
  abortStream = null,
  deferRecovery = false,
  emitEvent = null,
  resolveAcceptancePolicy = null,
  readSessionFacts = null,
  approvalStore = null,
  readPlanApproval = null,
  readManualCriterionAuthorities = null,
  readLegacyCriterionProvenance = () => null,
  readDelegationCapabilities = null,
  onObligationChanged = null,
  readResourceFeedback = null,
  projectReportEvidence = null,
  recoverStoppedPublications = null,
  autonomousCoordinationEnabled = () => process.env.PEER_AUTONOMOUS_COORDINATION !== '0',
  now = () => new Date().toISOString(),
} = {}) {
  if (!conversationStore || !goalPlanStore) {
    throw new Error('createSessionSupervisor requires conversationStore and goalPlanStore');
  }
  const readQuery = createSessionReadQuery();
  const planCatalog = createDelegatedPlanCatalog({ directory: () => goalPlanStore.getStoreDir(), readPlan: id => goalPlanStore.getPlan(id), incremental: true });
  const conversationFacts = createSessionConversationFacts(conversationStore);
  const parentFacts = createSessionParentFacts(conversationStore);
  const readConversationFacts = id => readQuery.memo(`conversation:${id}`, () => conversationFacts(id));

  executionScheduler ??= createExecutionScheduler({ rootDir: path.join(path.dirname(goalPlanStore.getStoreDir()), 'project-runtime'), now });
  executionScheduler.configure({ ownsWorkspace: canManageWorkspace, currentPlan: plan => goalPlanStore.getPlan(plan.planId) || plan,
    onResourceChanged: () => { void reconcileSessions().catch(() => {}); } });
  const sessionControl = createSessionControl({ goalPlanStore, goalRunner, executionScheduler, canManageWorkspace, abortStream,
    readMessages: id => conversationStore.getPersistedConversationHistory?.(id)?.messages || [],
    onStopReceipt: () => { void reconcileSessions().catch(() => {}); }, now });
  const resourceContention = createSessionResourceContention({ goalPlanStore, sessionControl, canManageWorkspace, exclusive, promote });
  executionScheduler.configure({ onResourceConflict: (plan, blocker) => resourceContention.request(plan, blocker) });
  const communication = createAgentCommunication({ conversationStore, goalPlanStore, goalRunner, findSession: findBySession,
    listSessions: delegatedPlans, canManageWorkspace, emitEvent, now });
  const recoveryHeld = plan => Boolean(plan && executionScheduler.inspect(plan).reason === 'coordination_reconciliation_required');
  const handoff = createSessionHandoff({ findBySession, goalPlanStore, goalRunner, canManageWorkspace, isRecoveryHeld: recoveryHeld, conversationStore, promote, now });
  const continuity = createSessionContinuity({ sessionControl, goalPlanStore, conversationStore, goalRunner, executionScheduler,
    findBySession, canManageWorkspace, abortStream, emit, now });
  const legacyCriteria = createLegacyCriterionRecovery({ store: goalPlanStore, readProvenance: readLegacyCriterionProvenance,
    holdsLease: planId => canManageWorkspace(goalPlanStore.getPlan(planId)?.delegationOrigin?.workspaceId), now });
  let tail = Promise.resolve();
  let coordination;
  let depth = 0;
  function exclusive(task) {
    const run = tail.then(() => {
      depth += 1;
      return Promise.resolve().then(task).finally(() => { depth -= 1; });
    }, () => {
      depth += 1;
      return Promise.resolve().then(task).finally(() => { depth -= 1; });
    });
    tail = run.then(() => undefined, () => undefined);
    return run;
  }

  function emit(event) {
    if (['cancelled', 'session_resumed', 'interrupted'].includes(event.kind)) queueMicrotask(() => {
      // Background recovery keeps its durable pending state; explicit callers still receive failures.
      void coordination?.recover(event.workspaceId).catch(() => {});
    });
    try {
      emitEvent?.({ ...event, at: event.at || now() });
    } catch {
      // 收件箱尚未接入。事件投递失败不回滚已经落盘的任务。
    }
  }

  const cancellation = createSessionCancellation({ sessionControl, findBySession, goalPlanStore, goalRunner, executionScheduler, canManageWorkspace,
    abortStream, isolationPlanner, exclusive, project, emit, promote,
    readMessages: id => conversationStore.getPersistedConversationHistory?.(id)?.messages || [], now });
  const takeover = createSessionTakeover({ sessionControl, findBySession, goalPlanStore, goalRunner, executionScheduler, exclusive, canManageWorkspace,
    abortStream, promote, emit, now, humanGateOf });
  const resourceWaits = createResourceWaitPort({ readPlan: findBySession, inspectPlan: plan => executionScheduler.inspect(plan, delegatedPlans()),
    executionOf: executionIdentity, readClaims: () => executionScheduler.resourceSnapshot(), ownsWorkspace: canManageWorkspace });
  coordination = createCoordinationLifecycle({ readSession: input => get(input), resourceWaits,
    readGoalFacts: sessionId => { const plan = findBySession(sessionId); return plan ? hostFacts(plan).hostAuthority : null; },
    verifyGoal: input => goalRunner?.verifyDelegatedSession?.(input),
    admitTask: (input, context) => checkDelegationCapabilities(input, context),
    readSessionSummary: input => {
      const plan = findBySession(input.sessionId);
      return plan ? summaries({ workspaceId: plan.delegationOrigin.workspaceId, sessionIds: [input.sessionId] })[0] : null;
    },
    checkTakeover: (id, action) => {
      const plan = findBySession(id);
      return takeoverBlocker(plan, action, plan && humanGateOf(plan));
    },
    readMessages: id => conversationStore.getPersistedConversationHistory?.(id)?.messages || [],
    spawn: (input, context) => exclusive(() => spawnLocked(input, context)), requestCancel: cancellation.request,
    send: (input, context) => exclusive(() => communication.send(input, context)), takeover: takeover.request,
    holdsLease: canManageWorkspace, canExecute: workspaceId => executionScheduler.isWorkspaceReady(workspaceId), isEnabled: autonomousCoordinationEnabled, now });

  /** @type {{ epoch: number, plans: any[] } | null} */
  let reconcilePlans = null;
  let reconcileDepth = 0;
  function delegatedPlans() {
    return readQuery.memo('delegated-plans', () => {
      const epoch = typeof goalPlanStore.planWriteEpoch === 'function' ? goalPlanStore.planWriteEpoch() : null;
      if (reconcileDepth > 0 && reconcilePlans && epoch !== null && reconcilePlans.epoch === epoch) return reconcilePlans.plans;
      const plans = planCatalog.read();
      if (reconcileDepth > 0 && epoch !== null) reconcilePlans = { epoch, plans };
      return plans;
    });
  }

  function delegatedPlansForWorkspace(workspaceId) {
    const id = text(workspaceId);
    if (!id) return delegatedPlans();
    if (readQuery.has('delegated-plans')) {
      return delegatedPlans().filter(plan => plan.delegationOrigin.workspaceId === id);
    }
    return readQuery.memo(`delegated-plans:workspace:${id}`, () => {
      const epoch = typeof goalPlanStore.planWriteEpoch === 'function' ? goalPlanStore.planWriteEpoch() : null;
      if (reconcileDepth > 0 && reconcilePlans && epoch !== null && reconcilePlans.epoch === epoch) {
        return reconcilePlans.plans.filter(plan => plan.delegationOrigin.workspaceId === id);
      }
      return planCatalog.read({ workspaceId: id });
    });
  }

  /** A closed claim stays visible with its retained unknown calls; it is never a live blocker. */
  function claimClosureFacts(plan) {
    const closure = plan.delegationOrigin?.executionClaimClosure;
    if (!closure || !sameExecution(closure.execution, executionIdentity(plan))) return {};
    const recorded = (executionScheduler.retainedUnknowns?.(plan) || []).map(row => ({
      closureId: row.closureId, unknownCalls: Array.isArray(row.unknownCalls) ? row.unknownCalls : [], at: row.at,
      proof: row.proof === 'verified_dead' ? 'verified_dead' : 'legacy_user_confirmed',
    }));
    // The closure receipt is the durable fallback after a device ledger rebuild.
    const retained = recorded.length ? recorded : [{ closureId: closure.closureId, unknownCalls: closure.unknownCalls,
      at: closure.at, proof: closure.proof }];
    return { executionClaimClosure: closure, retainedUnknowns: retained };
  }

  // ADR 127 UO-06: the ask card and task detail see the policy tier and reconciliation verdict.
  // These are advisory projections; they never enter evidenceRevision, a grant, or a receipt.
  const unknownOutcomeResources = {
    claimsFor: plan => (executionScheduler.resourceSnapshot() || []).filter(row => sameExecution(row.execution, executionIdentity(plan))),
    reconciliationEvidenceFor: claimId => executionScheduler.reconciliationEvidenceFor(claimId),
    closeClaim: (plan, closure) => executionScheduler.closeClaim(plan, closure),
  };
  const unknownOutcomeResolver = createUnknownOutcomeResolver({ resources: unknownOutcomeResources, readPolicy: unknownOutcomePolicy });
  const unknownOutcomeReconciler = createUnknownOutcomeReconciler({
    resources: { claimsFor: unknownOutcomeResources.claimsFor, recordReconciliation: evidence => executionScheduler.recordReconciliation(evidence) },
    recorderIdentity: localRecorderIdentity,
  });

  const obligations = createExecutionObligationService({
    plans: delegatedPlans, readControl: plan => sessionControl.read(plan), scheduler: executionScheduler, canManage: canManageWorkspace,
    unknownOutcome: unknownOutcomeResolver,
    storeFor: workspaceId => workBudgetBinding(workspaceId)?.store, identity: localRecorderIdentity,
    writerEpochFor: workspaceId => workBudgetBinding(workspaceId)?.store?.writerEpoch?.(),
    onChanged: onObligationChanged,
    recordClosure: (plan, closure) => {
      const fresh = goalPlanStore.getPlan(plan.planId);
      goalPlanStore.revisePlan(plan.planId, { delegationOrigin: { ...fresh.delegationOrigin, executionClaimClosure: closure } },
        { reason: 'execution claim closed', changedBy: 'execution-obligation' });
    },
    now,
  });

  function findBySession(sessionId) {
    const id = text(sessionId);
    if (!id) return null;
    if (readQuery.has('delegated-plans')) {
      return delegatedPlans().find((plan) => plan.delegationOrigin.sessionId === id) ?? null;
    }
    const epoch = typeof goalPlanStore.planWriteEpoch === 'function' ? goalPlanStore.planWriteEpoch() : null;
    if (reconcileDepth > 0 && reconcilePlans && epoch !== null && reconcilePlans.epoch === epoch) {
      return reconcilePlans.plans.find((plan) => plan.delegationOrigin.sessionId === id) ?? null;
    }
    return readQuery.memo(`delegated-plan:session:${id}`, () => planCatalog.read({ sessionId: id })[0] ?? null);
  }

  function findByKey(key, parentConversationId, input) {
    return delegatedPlans().find((plan) => plan.delegationOrigin.idempotencyKey === key
      || identityFromPlan(plan, parentConversationId, input) === key) ?? null;
  }

  function openPlans(workspaceId) {
    return delegatedPlans().filter((plan) => plan.delegationOrigin.workspaceId === workspaceId
      && !TERMINAL.has(plan.status)
      && (plan.delegationOrigin.phase === 'running' || plan.delegationOrigin.phase === 'queued'));
  }

  function finalFailureReleased(plan) {
    if (plan?.status !== 'interrupted') return false;
    const runner = plan.runner;
    const runnerStatus = runner?.status;
    if (runnerStatus === 'running' || runnerStatus === 'exploring' || runnerStatus === 'waiting_user') return false;
    const interruption = runner?.interruption;
    if (interruption?.recoverable === true) {
      const limit = runner?.maxRecoverableInterruptionRetries;
      const used = runner?.recoverableInterruptionCount;
      if (!Number.isFinite(limit) || !Number.isFinite(used) || used < limit) return false;
    }
    return runnerStatus === 'failed';
  }

  function occupiesRunningSlot(plan) {
    return plan?.delegationOrigin?.phase === 'running'
      && !TERMINAL.has(plan.status)
      && !finalFailureReleased(plan);
  }

  function settled(plan) {
    return TERMINAL.has(plan?.status) || finalFailureReleased(plan);
  }

  function snapshotOf(plan) {
    // 生命周期结论只由 protocol 的 decideLifecycle 给出；适配器只交原始事实，不再私改状态。
    const facts = sessionFactsFromPlan(plan);
    return {
      planId: plan.planId,
      status: plan.status,
      title: typeof plan.title === 'string' ? plan.title : '',
      runnerStatus: plan.runner?.status,
      needsUser: facts.needsUser,
      executionOwnership: facts.executionOwnership,
      blockedReason: facts.blockedReason,
      agentWaiting: Boolean(plan.delegationOrigin?.agentWaitMessageId) || plan.runner?.blockedReason === 'waiting_parent_agent',
      delegated: Boolean(plan.delegationOrigin),
      updatedAt: plan.updatedAt,
      conversationId: plan.conversationId,
      progress: plan.progress,
      interrupted: Boolean(plan.runner?.interruption),
      interruptionOrigin: plan.runner?.interruption?.origin,
    };
  }

  function approvalPolicy(workspaceId, context) {
    const fromContext = text(context?.planApproval);
    if (fromContext === 'never' || fromContext === 'writes' || fromContext === 'always') return fromContext;
    let fromProfile = '';
    try {
      fromProfile = text(typeof readPlanApproval === 'function' ? readPlanApproval(workspaceId) : '');
    } catch {
      fromProfile = '';
    }
    if (fromProfile === 'writes' || fromProfile === 'always') return fromProfile;
    return 'never';
  }

  function project(plan, plans = null) {
    const origin = { ...plan.delegationOrigin, executionControl: sessionControl.read(plan) };
    const coordinationFacts = coordination?.forSession(origin.workspaceId, origin.sessionId);
    const conversation = readConversationFacts(plan.conversationId);
    const humanGate = humanGateOf(plan);
    const session = projectWorkSession(snapshotOf(plan), {
      deliveryBinding: projectWorkSessionDeliveryBinding(plan.deliveryBinding),
      sessionId: origin.sessionId,
      workspaceId: origin.workspaceId || '',
      acceptance: 'confirm',
      accepted: Boolean(plan.resultAcceptance?.acceptedAt),
      resultConfirmationRequired: humanGate,
      spawnedAt: conversation?.createdAt || plan.createdAt || '',
      startedAt: plan.sessionExecution?.startedAt,
      endedAt: plan.sessionExecution?.endedAt,
      ...(typeof plan.conversationId === 'string' && plan.conversationId ? { conversationId: plan.conversationId } : {}),
      ...(sessionFactsFromPlan(plan).verificationActive ? { verifying: true } : {}),
      origin,
      ...claimClosureFacts(plan),
      ...(obligations.dispositionFor(origin.workspaceId, origin.sessionId) ? { obligationDisposition: obligations.dispositionFor(origin.workspaceId, origin.sessionId) } : {}),
      ...(coordinationFacts ? { coordination: coordinationFacts } : {}),
      ...(origin.supersededBy ? { supersededBy: origin.supersededBy } : {}),
      ...(origin.phase === 'paused' ? { phase: 'paused' } : {}),
      ...(origin.phase === 'queued'
        ? (({ queuedBehind, reason, blocker }) => ({ queuedBehind, queueReason: reason, ...(blocker ? { resourceBlocker: blocker } : {}) }))(executionScheduler.inspect(plan, Array.isArray(plans) ? plans : delegatedPlansForWorkspace(origin.workspaceId))) : {}),
    });
    const report = buildReport(plan, session);
    if (sessionFactsFromPlan(plan).verificationActive) {
      const verificationProgress = verificationProgressFromPlan(plan);
      if (verificationProgress) session.verificationProgress = verificationProgress;
    }
    const completionReview = projectCompletionReview(plan, report);
    if (completionReview && !completionReview.confirmed) session.completionReviewRequired = true;
    if (session.status === 'result_ready') {
      session.resultConfirmationRequired = humanGate;
    }
    session.sourceRevision = reportSourceRevision(plan, report);
    session.observationRevision = sessionObservationRevision(plan, session.sourceRevision);
    const interventions = interventionsOf(plan.conversationId);
    return interventions.length > 0 ? { ...session, interventions } : session;
  }

  function interventionsOf(conversationId) {
    return readConversationFacts(conversationId)?.interventions || [];
  }

  function buildReport(plan, session) {
    const history = readConversationFacts(plan.conversationId);
    return buildSessionReport(plan, session, history);
  }
  function reportSourceRevision(plan, { status, ...body }) {
    return verificationContentHash(plan, body);
  }
  function publicReport(plan, session) {
    const report = buildReport(plan, session);
    return typeof projectReportEvidence === 'function'
      ? { ...report, evidenceRefs: projectReportEvidence(plan, report.evidenceRefs) } : report;
  }

  function freezeModels(input, workspaceId) {
    const source = {};
    const slots = {};
    let worker = null;
    let autoReason = null;
    for (const [role, slot] of ROLE_SLOTS) {
      const preference = role === 'session_worker' ? input.modelPreference : null;
      const request = {
        role,
        catalog,
        routing: routing || { tiers: {}, roles: {}, verifierPreferDifferentFamily: false },
        projectPolicy,
        requestPreference: preference?.modelProviderId
          ? { modelProviderId: preference.modelProviderId, reason: preference.reason }
          : null,
        workerModel: worker,
        taskRequiresVision: role === 'session_worker' && input.kind === 'ui',
        workspaceId,
      };
      const resolved = typeof resolveModel === 'function' ? resolveModel(request) : resolveRoleModel(request);
      if (!resolved?.ok) {
        if (role === 'visual_verifier' && input.kind !== 'ui') continue;
        return { ok: false, missing: resolved?.missing || '没有可用的模型' };
      }
      if (role === 'session_worker') worker = resolved.selection;
      slots[slot] = role === 'verifier'
        ? { ...resolved.selection, sameFamilyAsWorker: resolved.sameFamilyAsWorker === true }
        : resolved.selection;
      source[slot] = resolved.source;
      if (role === 'session_worker' && preference?.reason) autoReason = preference.reason;
    }
    return {
      ok: true,
      snapshot: {
        ...slots,
        source,
        ...(autoReason ? { autoReason } : {}),
        resolvedAt: now(),
      },
    };
  }

  function abandon(childId, reason) {
    try {
      conversationStore.appendMessage(childId, {
        id: randomUUID(),
        role: 'assistant',
        content: `任务未能建立：${reason}`,
      });
    } catch {
      // 原因写不进去时仍然归档，避免留下活跃的半成品会话。
    }
    try {
      conversationStore.archiveConversation(childId);
    } catch {
      // 归档失败留在调用方的错误返回里。
    }
  }

  async function checkDelegationCapabilities(input, { workspaceId } = {}) {
    if (input.requiredCapabilities !== undefined && !validCapabilityRequirements(input.requiredCapabilities)
      || (input.successCriteria || []).some(criterion => criterion.requiredCapabilities !== undefined && !validCapabilityRequirements(criterion.requiredCapabilities))) {
      return { ok: false, error: 'invalid_capability_requirements' };
    }
    let availableCapabilities;
    try { availableCapabilities = await readDelegationCapabilities?.({ readOnly: input.readOnly === true, workspaceId,
      requiredCapabilities: delegationCapabilityRequirements(input).required }); }
    catch { availableCapabilities = undefined; }
    const worker = evaluateDelegationCapabilities(input, availableCapabilities);
    if (!worker.ok || !worker.required.includes(INTERACTIVE_PUBLISH_CAPABILITY)) return worker;
    let verifierCapabilities;
    try { verifierCapabilities = await readDelegationCapabilities?.({ readOnly: true, workspaceId, agentKind: 'verifier' }); }
    catch { verifierCapabilities = undefined; }
    const verifier = evaluateDelegationCapabilities({ requiredCapabilities: [INTERACTIVE_INSPECT_CAPABILITY] }, verifierCapabilities);
    return verifier.ok ? worker : { ...verifier, diagnostic: { ...verifier.diagnostic, role: 'verifier' } };
  }

  async function spawnLocked(input, context) {
    const parentConversationId = text(context?.parentConversationId);
    const workspaceId = text(context?.workspaceId);
    let anchorMessageIds = stringList(input?.anchorMessageIds);
    let title = text(input?.title);
    let brief = text(input?.brief);
    let objectiveActionId = null;
    if (!parentConversationId || !workspaceId || anchorMessageIds.length === 0 || !title || !brief) {
      return { error: 'invalid_input', message: 'spawn input is incomplete' };
    }
    if (input?.objectiveId || context?.objectiveWakeEvents?.length&&!context?.currentInputAnchors?.length || context?.objectiveProposalAnswer) {
      if (typeof objectives?.prepareSpawn !== 'function') return {error:'objectives_unavailable'};
      const authorized = objectives.prepareSpawn(input, context);
      if (!authorized?.ok) return authorized;
      input = authorized.input || input;
      objectiveActionId = authorized.objectiveActionId || null;
      anchorMessageIds = stringList(input.anchorMessageIds); title = text(input.title); brief = text(input.brief);
    }
    const admitted = admitDelegationCriteria(input.successCriteria, {
      anchorMessageIds,
      manualAuthorities: typeof readManualCriterionAuthorities === 'function' ? readManualCriterionAuthorities({ workspaceId, anchorMessageIds }) : context?.manualCriterionAuthorities || [],
    });
    if (!admitted.ok) return admitted;
    const admittedCriteria = admitted.criteria;
    if (input.requiredCapabilities !== undefined && !validCapabilityRequirements(input.requiredCapabilities)) return { error: 'invalid_capability_requirements' };
    const supersedes = text(input?.supersedes);
    const key = objectiveActionId ? spawnIdentity(parentConversationId, {objectiveActionId}) : spawnIdentity(parentConversationId, {
      ...(context.coordinationOperationId ? { coordinationOperationId: context.coordinationOperationId } : {}),
      anchorMessageIds,
      title,
      brief,
      kind: input?.kind,
      readOnly: input?.readOnly,
      successCriteria: input?.successCriteria,
      ...(input.requiredCapabilities ? { requiredCapabilities: input.requiredCapabilities } : {}),
      dependsOn: input?.dependsOn,
      isolation: input?.isolation || 'auto',
      ...(input.objectiveId ? {objectiveId:input.objectiveId} : {}),
      ...(supersedes ? { supersedes } : {}),
    });
    const replay = findByKey(key, parentConversationId, input);
    if (replay) {
      if (input.objectiveId) objectives.linkSession(workspaceId,input.objectiveId,replay.delegationOrigin.sessionId);
      return {
        sessionId: replay.delegationOrigin.sessionId,
        status: replay.delegationOrigin.phase || project(replay).status,
        replayed: true,
      };
    }

    const capabilityAdmission = await checkDelegationCapabilities({ ...input, successCriteria: admittedCriteria }, { workspaceId });
    if (!capabilityAdmission.ok) return capabilityAdmission;

    const dependencies = stringList(input?.dependsOn);
    if (dependencies.some(id => findBySession(id)?.delegationOrigin.workspaceId !== workspaceId)) {
      return { error: 'invalid_dependency', message: 'dependencies must be existing sessions in this project' };
    }
    if (input?.priority != null && !['high', 'normal', 'low'].includes(input.priority)) {
      return { error: 'invalid_input', message: 'priority must be high, normal, or low' };
    }
    if (input?.priority === 'high' && !hasCurrentUserUrgency({ conversationStore, ...context, anchorMessageIds })) return { error: 'urgency_required' };
    if (input?.isolation != null && !['auto', 'none', 'worktree'].includes(input.isolation)) {
      return { error: 'invalid_input', message: 'isolation must be auto, none, or worktree' };
    }
    const frozen = freezeModels(input || {}, workspaceId);
    if (!frozen.ok) return { error: 'model_unavailable', missing: frozen.missing };

    const history = conversationStore.getPersistedConversationHistory?.(parentConversationId);
    if (!history || !Array.isArray(history.messages)) {
      return { error: 'invalid_input', message: 'parent conversation is missing' };
    }
    const known = new Set(history.messages.map((message) => message?.id).filter(Boolean));
    if (anchorMessageIds.some((id) => !known.has(id))) {
      return { error: 'invalid_input', message: 'anchor message is missing' };
    }
    const previous = supersedes ? findBySession(supersedes) : null;
    if (supersedes && !previous) {
      return { error: 'session_not_found', message: 'superseded session was not found' };
    }
    if (previous) {
      const checked = continuity.replacement(supersedes, { workspaceId, parentConversationId });
      if (!checked.ok) return checked;
    }
    const replacingOpen = Boolean(previous && !TERMINAL.has(previous.status));
    const replacingHolder = Boolean(replacingOpen && occupiesRunningSlot(previous));

    let child = null;
    let planId = null;
    let spawnedSessionId = null;
    let releasedHolder = false;
    try {
      const sessionId = randomUUID();
      const inputId = text(context?.inputId) || randomUUID();
      const anchorMessageId = anchorMessageIds[0];
      const workspacePath = text(context?.workspacePath);
      const presetSnapshotId = text(context?.backgroundSnapshotId);
      // A delegation admits its explicit anchors, not an implicit fork of all
      // prior chat. Missing admitted material and explicit snapshots still ask.
      const attachments = attachmentsFromMessages(history.messages, anchorMessageIds);
      const resourceFeedback = resourceFeedbackFromMessages(history.messages, anchorMessageIds,
        { recipient: { workspaceId, conversationId: parentConversationId }, readResourceFeedback });
      const feedbackTransport = encodeResourceFeedbackTransport(resourceFeedback, attachments);
      const carried = attachmentRefsFromMessages(history.messages, anchorMessageIds);
      const completeInlineAttachments = !presetSnapshotId
        && inlineAttachmentsCoverOmissions(history.messages, anchorMessageIds);
      child = conversationStore.createChildConversation({
        parentConversationId,
        role: 'work_session',
        anchorMessageId,
        title,
        workspacePath: workspacePath || null,
        workspaceId,
        mode: 'goal',
        modelProviderId: frozen.snapshot.worker.modelProviderId,
        effort: frozen.snapshot.worker.reasoningEffort ?? 'default',
        delegation: { sessionId, anchorMessageId, inputId },
        runtimeState: {
          conversationId: parentConversationId,
          contentRevision: history.contentRevision,
          status: 'idle',
        },
        capturedAt: now(),
        ...(presetSnapshotId ? { backgroundSnapshotId: presetSnapshotId } : {}),
        ...(!presetSnapshotId ? { backgroundMessageIds: anchorMessageIds } : {}),
        ...(context?.confirmMissing === true || completeInlineAttachments ? { confirmMissing: true } : {}),
      });
      const messageId = randomUUID();
      const stored = conversationStore.appendMessage(child.id, {
        id: messageId,
        role: 'user',
        createdAt: now(),
        content: delegationMessage({
          brief,
          successCriteria: input.successCriteria,
          quotes: quotesFor(anchorMessageIds, history.messages),
          readOnly: input.readOnly === true,
        }),
        ...(carried.length > 0 ? { attachmentRefs: carried } : {}),
        ...feedbackTransport,
      });
      if (!stored) throw new Error('delegation message was not stored');

      const snapshot = captureMemorySnapshot ? createSnapshot(workspaceId, memoryStore ? { store: memoryStore } : {}) : null;
      if (snapshot && (!snapshot.ok || typeof snapshot.snapshotId !== 'string')) {
        const error = new Error(snapshot.reason || 'memory snapshot failed');
        error.code = 'memory_snapshot_failed';
        throw error;
      }
      const hold = resolvePlanApproval(approvalPolicy(workspaceId, context), input);
      const phase = hold
        ? 'awaiting_approval'
        : 'queued';
      const plan = goalPlanStore.createGoalContract({
        conversationId: child.id,
        title,
        goal: brief,
        successCriteria: admittedCriteria,
        status: phase === 'running' ? 'executing' : 'paused',
        ...(workspacePath ? { targetWorkspacePath: workspacePath, originWorkspacePath: workspacePath } : {}),
        createdBy: 'project_agent',
        activation: { sourceMessageId: messageId, acceptedBy: 'project_agent' },
        delegationOrigin: {
          anchorMessageId,
          inputId,
          ...(text(context?.workId) ? { workId: text(context.workId) } : {}),
          ...(context?.coordinationBinding ? { coordinationBinding: { ...structuredClone(context.coordinationBinding), sessionId } } : {}),
          surface: surfaceOf(context?.surface),
          ...(snapshot ? { memorySnapshotId: snapshot.snapshotId } : {}),
          modelSelection: frozen.snapshot,
          depth: Number.isInteger(context?.depth) && context.depth >= 0 ? context.depth : 1,
          workspaceId,
          sessionId,
          parentConversationId,
          readOnly: input.readOnly === true,
          priority: input.priority || 'normal',
          capabilityAdmission: { required: capabilityAdmission.required, inventoryHash: capabilityAdmission.inventoryHash,
            inventoryKnown: capabilityAdmission.inventoryKnown, requirementsDeclared: capabilityAdmission.requirementsDeclared, checkedAt: now() },
          isolation: input.isolation || 'auto',
          ...(input.objectiveId ? {objectiveId:input.objectiveId} : {}),
          ...(objectiveActionId ? {objectiveActionId} : {}),
          phase,
          idempotencyKey: key,
          ...(text(context?.parentSessionId) ? { parentSessionId: text(context.parentSessionId) } : {}),
          ...(Array.isArray(input.dependsOn) && input.dependsOn.length > 0 ? { dependsOn: input.dependsOn } : {}),
        },
      });
      planId = plan?.planId || null;
      spawnedSessionId = sessionId;
      if (!plan?.delegationOrigin?.sessionId) throw new Error('delegationOrigin was not stored');
      if (context.coordinationBinding) workBudgetBinding(workspaceId)?.store.bindSession(context.coordinationBinding.workId,
        context.coordinationBinding.goalRevision, sessionId, { ...context.coordinationBinding, sessionId });
      if (!hold && isolationPlanner && canManageWorkspace(workspaceId) === true) await isolationPlanner.prepare(plan, delegatedPlans());
      if (hold) recordPlanApproval({ workspaceId, sessionId, plan, title, brief, successCriteria: input.successCriteria });
      if (replacingOpen) {
        const suspended = await continuity.suspend(supersedes, sessionId, { workspaceId, parentConversationId });
        if (!suspended.ok) throw new Error(suspended.error);
        releasedHolder = replacingHolder;
      }
      if (replacingHolder && !hold) {
        const current = goalPlanStore.getPlan(plan.planId) || plan;
        if (executionScheduler.inspect(current, delegatedPlans()).allowed && executionScheduler.reserveResources(current).allowed) {
          goalPlanStore.revisePlan(plan.planId, { status: 'executing', delegationOrigin: { ...current.delegationOrigin, phase: 'running' } },
            { reason: 'replacement inherited available slot', changedBy: 'session-supervisor' });
          executionScheduler.reconcile(delegatedPlans());
          if (typeof goalRunner?.start !== 'function') throw new Error('goal runner unavailable');
          if (!executionScheduler.activateResources(goalPlanStore.getPlan(plan.planId))) throw new Error('execution_resource_owner_changed');
          await goalRunner.start(plan.planId, { awaitIdle: false });
        }
      }
      await promote(plan.planId);
      const reportedPhase = goalPlanStore.getPlan(plan.planId)?.delegationOrigin.phase || phase;
      const queuedBehind = reportedPhase === 'queued'
        ? openPlans(workspaceId).filter((item) => item.delegationOrigin.phase === 'queued'
          || occupiesRunningSlot(item)).length - 1
        : 0;
      const queueReason = executionScheduler.inspect(goalPlanStore.getPlan(plan.planId) || plan, delegatedPlans()).reason;
      // All fallible spawn work must finish before a durable objective link is added.
      if (input.objectiveId && !objectives.linkSession(workspaceId,input.objectiveId,sessionId)?.ok) throw new Error('objective binding failed');
      emit({ kind: 'session_started', sessionId, planId: plan.planId, workspaceId });
      return {
        sessionId,
        status: reportedPhase,
        ...(queueReason ? { queueReason } : {}),
        ...(queuedBehind > 0 ? { queuedBehind } : {}),
      };
    } catch (error) {
      const reason = error?.code || error?.message || 'spawn failed';
      if (releasedHolder && planId && spawnedSessionId) {
        goalPlanStore.setPlanStatus(planId, 'failed');
        goalPlanStore.setRunnerState(planId, { status: 'failed', lastError: reason });
        await sessionControl.settleEnded(goalPlanStore.getPlan(planId));
        if (isolationPlanner) await isolationPlanner.cleanup(goalPlanStore.getPlan(planId));
        await promote();
        if (input.objectiveId) objectives.linkSession(workspaceId,input.objectiveId,spawnedSessionId);
        return { sessionId: spawnedSessionId, status: 'failed', error: 'spawn_failed', message: reason };
      }
      if (planId) {
        const failedPlan = goalPlanStore.getPlan(planId);
        if (isolationPlanner && failedPlan?.deliveryBinding?.worktreePath) {
          const cleaned = await isolationPlanner.cleanup({ ...failedPlan, status: 'cancelled' });
          if (cleaned?.deliveryBinding?.worktreePath) {
            goalPlanStore.setPlanStatus(planId, 'failed');
            await isolationPlanner.cleanup(goalPlanStore.getPlan(planId));
            if (input.objectiveId) objectives.linkSession(workspaceId,input.objectiveId,spawnedSessionId);
            return { sessionId: spawnedSessionId, status: 'failed', error: 'spawn_failed', message: reason };
          }
        }
        try { goalPlanStore.deletePlan(planId); } catch { /* 计划已不在 */ }
      }
      if (child?.id) abandon(child.id, reason);
      return { error: 'spawn_failed', message: reason };
    }
  }

  async function promote(spawningPlanId = null) {
    const eligible = plan => canManageWorkspace(plan.delegationOrigin.workspaceId) === true
      && executionScheduler.isWorkspaceReady(plan.delegationOrigin.workspaceId)
      && executionScheduler.inspect(plan).reason !== 'coordination_reconciliation_required'
      && (autonomousCoordinationEnabled() || plan.delegationOrigin.phase !== 'queued'
        || coordination.forSession(plan.delegationOrigin.workspaceId, plan.delegationOrigin.sessionId)?.replacementSessionId !== plan.delegationOrigin.sessionId);
    let observed = delegatedPlans();
    executionScheduler.reconcile(observed);
    if (isolationPlanner) {
      const virtual = observed.filter(eligible);
      let preparedAny = false;
      for (const plan of virtual) {
        if (plan.delegationOrigin.phase !== 'queued' || TERMINAL.has(plan.status) || plan.runner?.status === 'waiting_user') continue;
        const prepared = await isolationPlanner.prepare(plan, virtual);
        preparedAny = true;
        const index = virtual.findIndex(item => item.planId === plan.planId);
        virtual[index] = prepared.plan;
        if (prepared.ok && executionScheduler.inspect(prepared.plan, virtual).allowed) {
          virtual[index] = { ...prepared.plan, delegationOrigin: { ...prepared.plan.delegationOrigin, phase: 'running' } };
        }
      }
      if (preparedAny) observed = delegatedPlans();
    }
    const plans = observed.filter(eligible);
    const { start, blocked } = executionScheduler.select(plans, { allPlans: observed });
    for (const plan of blocked) {
      goalPlanStore.revisePlan(plan.planId, {
        status: 'executing',
        delegationOrigin: { ...plan.delegationOrigin, phase: 'queued' },
      }, { reason: 'dependency requires a user decision', changedBy: 'session-supervisor' });
      goalPlanStore.setRunnerState(plan.planId, { status: 'waiting_user', phase: 'waiting_user',
        blockedReason: '前置任务未成功签收，请取消或重新安排依赖任务。' });
    }
    // Reserve every selected slot before any asynchronous Runner startup.
    if (typeof goalRunner?.start !== 'function') {
      if (start.length) throw new Error('goal runner unavailable');
      return;
    }
    for (const plan of start) {
      goalPlanStore.revisePlan(plan.planId, {
        status: 'executing', delegationOrigin: { ...plan.delegationOrigin, phase: 'running' },
      }, { reason: 'scheduler admitted session', changedBy: 'session-supervisor' });
    }
    executionScheduler.reconcile(start.length || blocked.length ? delegatedPlans() : observed);
    let spawnError;
    let failedStart = false;
    for (const plan of start) {
      try {
        const fresh = goalPlanStore.getPlan(plan.planId);
        if (!sessionExecutionCurrent(fresh) || !executionScheduler.activateResources(fresh)) throw new Error('execution_resource_owner_changed');
        if (fresh.delegationOrigin.executionControl?.kind === 'resume' && typeof goalRunner.resume === 'function')
          await goalRunner.resume(plan.planId, { awaitIdle: false, intent: fresh.runner?.intent || 'execute' });
        else await goalRunner.start(plan.planId, { awaitIdle: false });
      }
      catch (error) {
        failedStart = true;
        goalPlanStore.setPlanStatus(plan.planId, 'failed');
        goalPlanStore.setRunnerState(plan.planId, { status: 'failed', lastError: error?.message || 'runner start failed' });
        await sessionControl.settleEnded(goalPlanStore.getPlan(plan.planId));
        if (plan.planId === spawningPlanId) spawnError = error;
      }
    }
    if (failedStart) await promote();
    if (spawnError) throw spawnError;
  }


  function summaries(input = {}) {
    const ids = new Set(input.sessionIds || []), anchors = new Set(input.anchorMessageIds || []);
    const related = plan => input.all === true || ids.has(plan.delegationOrigin.sessionId)
      || input.workId && plan.delegationOrigin.workId === input.workId || anchors.has(plan.delegationOrigin.anchorMessageId);
    const userFollowUp = plan => input.kind === 'user' && input.conversationId === plan.delegationOrigin.parentConversationId;
    return delegatedPlansForWorkspace(input.workspaceId).filter(plan => plan.delegationOrigin.workspaceId === input.workspaceId && (related(plan) || userFollowUp(plan)))
      .map(plan => {
        const origin = { ...plan.delegationOrigin, executionControl: sessionControl.read(plan) };
        const summary = { ...projectWorkSession(snapshotOf(plan), { deliveryBinding: projectWorkSessionDeliveryBinding(plan.deliveryBinding), sessionId: origin.sessionId, workspaceId: origin.workspaceId,
          acceptance: 'confirm', accepted: Boolean(plan.resultAcceptance?.acceptedAt), resultConfirmationRequired: humanGateOf(plan), spawnedAt: plan.createdAt || '',
          startedAt: plan.sessionExecution?.startedAt, endedAt: plan.sessionExecution?.endedAt,
          conversationId: plan.conversationId, origin, ...(sessionFactsFromPlan(plan).verificationActive ? { verifying: true } : {}),
          ...claimClosureFacts(plan),
          ...(origin.supersededBy ? { supersededBy: origin.supersededBy } : {}),
          ...(origin.phase === 'paused' ? { phase: 'paused' } : {}),
          ...(origin.phase === 'queued' ? (({ queuedBehind, reason, blocker }) => ({ queuedBehind, queueReason: reason, resourceBlocker: blocker }))(executionScheduler.inspect(plan)) : {}) }),
          ...(sessionFactsFromPlan(plan).blockedReason ? { blockedReason: sessionFactsFromPlan(plan).blockedReason } : {}),
          metadataRevision: plan.updatedAt || plan.createdAt || '' };
        return { plan, summary };
      }).filter(({plan,summary}) => related(plan) || userFollowUp(plan) && summary.followUp.inCurrentList)
      .sort((a,b) => Number(ids.has(b.plan.delegationOrigin.sessionId)) - Number(ids.has(a.plan.delegationOrigin.sessionId))
        || Number(Boolean(related(b.plan))) - Number(Boolean(related(a.plan)))
        || String(b.plan.updatedAt || '').localeCompare(String(a.plan.updatedAt || '')))
      .slice(0, 24).map(({summary}) => summary);
  }

  function presentSession(plan, plans = null) {
    try { return project(plan, plans); }
    catch (error) {
      // A torn transcript must not hide every other task. Execution still uses project().
      if (typeof error?.code === 'string' && error.code.startsWith('BACKGROUND_')) return null;
      throw error;
    }
  }

  function list(input = {}) {
    const limit = Number.isInteger(input?.limit) && input.limit > 0 ? Math.min(input.limit, 50) : 50;
    const workspaceId = text(input?.workspaceId);
    const status = text(input?.status);
    const scopedPlans = workspaceId ? delegatedPlansForWorkspace(workspaceId) : delegatedPlans();
    return scopedPlans
      .filter((plan) => !workspaceId || plan.delegationOrigin.workspaceId === workspaceId)
      .filter(plan => !input.workId && !input.sessionIds?.length || plan.delegationOrigin.workId === input.workId || input.sessionIds?.includes(plan.delegationOrigin.sessionId))
      .flatMap(plan => {
        const session = presentSession(plan, scopedPlans);
        return session ? [session] : [];
      })
      .filter((session) => !status || session.status === status)
      .slice(0, limit);
  }

  function get(input = {}) {
    const plan = findBySession(text(input?.sessionId));
    if (!plan) return null;
    const session = project(plan);
    if (input?.detail === 'report') {
      const authority = hostFacts(plan).hostAuthority || {};
      const reviewed = plan.hostVerification?.verdictRef || authority.reviewAttempts?.length
        || ['passed', 'failed', 'not_required'].includes(authority.independentVerifier);
      const journal = workBudgetBinding(plan.delegationOrigin.workspaceId)?.store;
      const agentSupervision = journal?.querySupervision ? {
        requests: journal.querySupervision('agentRequests', 'sessionId', session.sessionId, { pendingOnly: true, limit: 16 }),
        receipts: journal.querySupervision('agentCommands', 'sessionId', session.sessionId, { limit: 16 }),
      } : undefined;
      if (agentSupervision) {
        const facts = journal.readLifecycleFacts();
        const workId = text(plan.delegationOrigin.workId);
        agentSupervision.recovery = supervisionRecovery({plan,session,
          work:workId ? journal.readWork(workId) : null,mandate:workId ? facts.mandates?.[workId] : undefined,
          transitions:Object.values(facts.transitions || {}),receipts:agentSupervision.receipts,requests:agentSupervision.requests,
          relatedWorks:Object.values(journal.readSnapshot().works).filter(row => row.parentConversationId === plan.delegationOrigin.parentConversationId
            && row.sessionIds?.includes(session.sessionId) && row.state === 'blocked_system').slice(-8)});
      }
      return { ...session, report: { ...publicReport(plan, session), ...(agentSupervision ? { agentSupervision } : {}), ...(reviewed ? {
        verification: buildVerificationDetail({ ...authority, plan, sessionId: session.sessionId, evidenceIndex: indexedRefs(plan) }),
      } : {}) } };
    }
    return session;
  }

  function policyFor(workspaceId, plan) {
    const fallback=plan?.delegationOrigin?.objectiveId?'confirm':'auto';
    if (typeof resolveAcceptancePolicy !== 'function') return fallback;
    try {
      return resolveAcceptancePolicy(workspaceId, plan) === 'confirm' ? 'confirm' : 'auto';
    } catch {
      return fallback;
    }
  }

  function hostFacts(plan) {
    if (typeof readSessionFacts !== 'function') return {};
    try {
      const facts = readSessionFacts(plan);
      return facts && typeof facts === 'object' ? facts : {};
    } catch {
      return {};
    }
  }

  function filesOf(plan) {
    const files = [];
    for (const item of Array.isArray(plan?.involvedFiles) ? plan.involvedFiles : []) {
      if (typeof item === 'string') files.push(item);
      else if (typeof item?.path === 'string') files.push(item.path);
    }
    return files;
  }

  function parentMessages(plan) {
    const id = plan?.delegationOrigin?.parentConversationId;
    return readQuery.memo(`parent:${id}`, () => parentFacts(id)) || [];
  }

  function replyCites(message, sessionId) {
    if (!message || message.kind !== 'agent_reply' || !sessionId) return false;
    const sources = [
      ...(Array.isArray(message.sources) ? message.sources : []),
      ...(Array.isArray(message.meta?.sources) ? message.meta.sources : []),
    ];
    return sources.includes(sessionId);
  }

  function indexedRefs(plan) {
    if (typeof goalPlanStore.listEvidenceIndexForPlan === 'function') {
      try {
        return (goalPlanStore.listEvidenceIndexForPlan(plan) || [])
          .map((record) => record.evidenceRef)
          .filter((ref) => typeof ref === 'string' && ref.trim());
      } catch {
        return [];
      }
    }
    if (typeof goalPlanStore.listEvidenceIndex !== 'function') return [];
    let records = [];
    try {
      records = goalPlanStore.listEvidenceIndex(plan) || [];
    } catch {
      return [];
    }
    const conversationId = plan?.conversationId;
    return records
      .filter((record) => record?.planId === plan?.planId
        || (conversationId && record?.conversationId === conversationId))
      .map((record) => record.evidenceRef)
      .filter((ref) => typeof ref === 'string' && ref.trim());
  }

  function humanGateOf(plan) {
    const decision = resultCanBeAccepted(plan) ? decideSessionAcceptance(acceptanceFacts(plan)) : null;
    return decision?.mode === 'confirm' && decision.closeGatePassed === true;
  }

  function acceptanceFacts(plan) {
    const origin = plan.delegationOrigin || {};
    const messages = parentMessages(plan);
    const anchor = messages.find((message) => message?.id === origin.anchorMessageId);
    const extra = hostFacts(plan);
    const hostAuthority = extra.hostAuthority && typeof extra.hostAuthority === 'object' ? extra.hostAuthority : {};
    let sourceRevision, observationRevision;
    const reported = messages.some(message => {
      if (!replyCites(message, origin.sessionId)) return false;
      const states = message.meta?.sessionStates;
      // Preserve the historical citation contract for replies written before state receipts.
      if (states === undefined) return true;
      return states.some(state => {
        if (state.sessionId !== origin.sessionId || !['result_ready', 'accepted'].includes(state.status)) return false;
        sourceRevision ??= reportSourceRevision(plan, buildReport(plan, { sessionId: origin.sessionId }));
        observationRevision ??= sessionObservationRevision(plan, sourceRevision);
        return state.sourceRevision === sourceRevision && state.observationRevision === observationRevision;
      });
    });
    return {
      plan,
      sessionId: origin.sessionId,
      policy: policyFor(origin.workspaceId, plan),
      reported,
      readOnly: origin.readOnly === true,
      changedFiles: Array.isArray(extra.changedFiles) ? extra.changedFiles : filesOf(plan),
      irreversible: extra.irreversible === true,
      anchorText: typeof anchor?.content === 'string' ? anchor.content : '',
      manualCriteriaPending: extra.manualCriteriaPending === true,
      externalSideEffects: extra.externalSideEffects === true,
      outOfScopeWrite: extra.outOfScopeWrite === true,
      verificationBelowFloor: extra.verificationBelowFloor === true
        || !['passed', 'not_required'].includes(hostAuthority.independentVerifier),
      hostAuthority,
      evidenceIndex: indexedRefs(plan),
    };
  }

  function writeAcceptance(plan, acceptedBy, verdictRef) {
    return goalPlanStore.revisePlan(plan.planId, {
      resultAcceptance: {
        acceptedAt: now(),
        acceptedBy,
        verdictRef,
      },
      ...(acceptedBy === 'policy' && hostFacts(plan).autoHandoffOnPolicyAccept === true
        ? { delegationOrigin: { ...plan.delegationOrigin, handoffAuthorizedAt: now() } } : {}),
    }, { reason: acceptedBy === 'policy' ? 'policy acceptance' : 'user acceptance', changedBy: 'session-supervisor' });
  }

  async function settleLocked(sessionId, knownPlan = null) {
    const wanted = text(sessionId);
    // 同一轮里每个已完成计划再全表 findBySession，会把目录读取放大成计划数的平方。
    // 调用方已经拿着这份计划时，只按 planId 读当前正文。
    const plan = knownPlan?.planId
      ? goalPlanStore.getPlan(knownPlan.planId)
      : findBySession(wanted);
    if (!plan || plan.delegationOrigin?.sessionId !== wanted) return null;
    if (recoveryHeld(plan)) return { ok: false, error: 'coordination_reconciliation_required' };
    if (!sessionExecutionCurrent(plan)) return { ok: false, error: 'execution_revision_stale' };
    if (plan.resultAcceptance?.acceptedAt) {
      return { ok: true, alreadyAccepted: true, resultAcceptance: plan.resultAcceptance };
    }
    if (!resultCanBeAccepted(plan)) return { ok: false, error: 'session_not_completed' };
    const decision = decideSessionAcceptance(acceptanceFacts(plan));
    emit({
      kind: 'session_verified',
      sessionId: plan.delegationOrigin.sessionId,
      planId: plan.planId,
      workspaceId: plan.delegationOrigin.workspaceId,
      mode: decision.mode,
      verdictRef: decision.verdictRef,
    });
    if (decision.acceptedBy !== 'policy') return { ok: true, accepted: false, ...decision };
    try {
      const saved = writeAcceptance(plan, 'policy', decision.verdictRef);
      await handoff.afterAcceptance(saved);
      await promote();
      return {
        ok: true,
        accepted: true,
        ...decision,
        resultAcceptance: saved?.resultAcceptance ?? null,
      };
    } catch (error) {
      return { ok: false, error: error?.code || 'close_gate', ...decision };
    }
  }

  async function confirmLocked(sessionId) {
    const plan = findBySession(text(sessionId));
    if (!plan) return null;
    if (recoveryHeld(plan)) return { ok: false, error: 'coordination_reconciliation_required' };
    if (plan.resultAcceptance?.acceptedAt) {
      return { ok: true, alreadyAccepted: true, resultAcceptance: plan.resultAcceptance };
    }
    if (!resultCanBeAccepted(plan)) return { ok: false, error: 'session_not_completed' };
    const decision = decideSessionAcceptance(acceptanceFacts(plan), { userConfirm: true });
    if (decision.acceptedBy !== 'user') return { ok: false, error: 'not_confirmable', ...decision };
    try {
      const saved = writeAcceptance(plan, 'user', decision.verdictRef);
      await handoff.afterAcceptance(saved);
      await promote();
      return {
        ok: true,
        accepted: true,
        ...decision,
        resultAcceptance: saved?.resultAcceptance ?? null,
      };
    } catch (error) {
      return { ok: false, error: error?.code || 'close_gate', ...decision };
    }
  }

  async function messageLocked(input, context) {
    const plan = findBySession(text(input?.sessionId));
    const body = text(input?.text);
    if (!plan || !body) return null;
    if (recoveryHeld(plan)) return { error: 'coordination_reconciliation_required' };
    const origin = plan.delegationOrigin;
    if (!context || context.role !== 'project_agent' || context.workspaceId !== origin.workspaceId
      || context.conversationId !== origin.parentConversationId || !canManageWorkspace(origin.workspaceId)) {
      return { error: 'agent_out_of_scope' };
    }
    const anchors = new Set(context.currentInputAnchors || []);
    const human = conversationStore.getPersistedConversationHistory(origin.parentConversationId)?.messages
      ?.find(row => anchors.has(row.id) && row.kind === 'user_input' && row.role === 'user'
        && typeof row.content === 'string' && row.content.trim() === body);
    if (!human) return { error: 'current_user_required', message: 'Use send_agent_message for autonomous work information.' };
    if (['paused', 'superseded'].includes(plan.delegationOrigin.phase)) return { error: 'session_not_running', message: 'Resume the paused session before sending instructions.' };
    if (input?.intent === 'amend' && TERMINAL.has(plan.status)) {
      return {
        error: 'session_not_running',
        message: 'amend only applies to a session that can still run',
      };
    }
    const amended = input?.intent === 'amend';
    const relay = amended ? `来自项目代理转达：用户说${body}` : body;
    const waiting = canConsumeRequestedUserInput(plan);
    if (waiting && plan.delegationOrigin.phase === 'queued') {
      return { error: 'dependency_requires_replan', message: '请取消或重新安排依赖任务。' };
    }
    if (waiting && plan.delegationOrigin.phase === 'awaiting_approval') {
      return { error: 'plan_approval_required', message: 'Use the local plan approval before resuming this task.' };
    }
    conversationStore.appendMessage(plan.conversationId, {
      id: randomUUID(),
      role: 'user',
      content: relay,
      ...(amended || waiting ? { kind: 'user_input', routeIntent: waiting ? 'answer' : 'correction' } : {}),
      ...(amended ? { relayFrom: 'project_agent' } : {}),
    });
    if (waiting) {
      if (typeof goalPlanStore.consumeRequestedUserInput === 'function') {
        goalPlanStore.consumeRequestedUserInput(plan.planId, {
          type: 'message_routed',
          summary: relay,
          payload: {
            source: 'project_agent',
            summaryCode: 'msg_follow_up',
            intent: 'follow_up',
            messageText: relay,
            ...(amended ? { relayFrom: 'project_agent' } : {}),
          },
        });
      }
      if (typeof goalRunner?.resume === 'function') await goalRunner.resume(plan.planId);
      const fresh = goalPlanStore.getPlan(plan.planId) || plan;
      return { ...project(fresh), delivered: true, delivery: 'answer', ...(amended ? { relayFrom: 'project_agent' } : {}) };
    }
    if (!amended) return project(goalPlanStore.getPlan(plan.planId) || plan);
    if (typeof goalPlanStore.appendRunEvent === 'function') {
      goalPlanStore.appendRunEvent(plan.planId, {
        type: 'user_correction',
        summary: relay,
        payload: {
          source: 'project_agent',
          summaryCode: 'msg_correction',
          intent: 'correction',
          messageText: relay,
          relayFrom: 'project_agent',
          effect: 'next_turn',
        },
      });
    }
    const fresh = goalPlanStore.getPlan(plan.planId) || plan;
    return { ...project(fresh), delivered: true, delivery: 'next_turn', relayFrom: 'project_agent' };
  }

  function recordPlanApproval({ workspaceId, sessionId, plan, title, brief, successCriteria }) {
    if (!approvalStore || typeof approvalStore.append !== 'function') return null;
    const criteria = Array.isArray(successCriteria) ? successCriteria.map(item => typeof item === 'string' ? item : item?.description).filter(Boolean) : [];
    return approvalStore.append({
      approvalId: `plan:${sessionId}`,
      workspaceId,
      sessionId,
      planId: plan.planId,
      conversationId: plan.conversationId,
      capabilityId: 'goal.plan',
      kind: 'plan_approval',
      taskName: title,
      summary: [title, brief, ...criteria].filter(Boolean).join('；'),
      riskLevel: 'plan',
      argsDigest: digestApprovalArgs({ title, brief, successCriteria: criteria }),
      state: 'open',
      createdAt: now(),
    });
  }

  function deliverAnswerLocked(input = {}) {
    const plan = findBySession(text(input.sessionId));
    const body = text(input.text);
    const answerTo = text(input.answerTo);
    const workspaceId = text(input.workspaceId);
    if (!plan || !body || !answerTo || !workspaceId) return { ok: false, error: 'workspace_mismatch' };
    if (plan.delegationOrigin?.workspaceId !== workspaceId) return { ok: false, error: 'workspace_mismatch' };
    const id = randomUUID();
    conversationStore.appendMessage(plan.conversationId, {
      id,
      role: 'user',
      content: body,
      answerTo,
      kind: 'user_input',
    });
    return { ok: true, userIntervened: true, messageId: id, session: project(plan) };
  }

  async function resumeFromApprovalLocked(approval = {}) {
    const sessionId = text(approval.sessionId);
    const plan = sessionId ? findBySession(sessionId) : null;
    const planId = text(approval.planId) || plan?.planId;
    if (!planId) return { ok: false, reason: 'missing_plan' };
    const current = goalPlanStore.getPlan(planId) || plan;
    if (!current) return { ok: false, reason: 'missing_plan' };
    if (recoveryHeld(current)) return { ok: false, reason: 'coordination_reconciliation_required', planId };
    if (['paused', 'superseded'].includes(current.delegationOrigin?.phase)) return { ok: false, reason: 'session_not_paused_by_approval', planId };
    if (current.delegationOrigin?.phase === 'awaiting_approval') {
      const decision = readLocalPlanApproval(current, approvalStore);
      if (!decision) return { ok: false, reason: 'plan_approval_required', planId };
      goalPlanStore.revisePlan(planId, {
        approval: decision, status: 'paused', delegationOrigin: { ...current.delegationOrigin, phase: 'queued' },
      }, { reason: 'plan approved', changedBy: 'session-supervisor' });
      await promote();
      const started = goalPlanStore.getPlan(planId)?.delegationOrigin.phase === 'running';
      return { ok: true, planId, ...(started ? { started: true } : { queued: true }) };
    }
    if (current.delegationOrigin?.phase === 'queued') {
      return { ok: false, reason: 'scheduler_not_admitted', planId };
    }
    if (typeof goalRunner?.resume !== 'function') return { ok: false, reason: 'runner_unavailable', planId };
    const resumed = await goalRunner.resume(planId);
    return { ok: Boolean(resumed), planId, resumed };
  }

  // 完成、失败、取消，以及重试已经用尽的失败，才让出名额。
  // failPlanRun 会带上 interruption，计划状态因此经常落成 interrupted 而不是 failed。
  // 可恢复、预算还没用完的中断仍占着名额。
  async function releaseSlotLocked(input = {}) {
    const planId = text(typeof input === 'string' ? input : input?.planId);
    if (!planId) return { ok: false, reason: 'missing_plan' };
    const plan = goalPlanStore.getPlan(planId);
    const origin = plan?.delegationOrigin;
    if (!origin?.sessionId || !origin.workspaceId) return { ok: false, reason: 'not_delegated' };
    if (recoveryHeld(plan)) return { ok: false, reason: 'coordination_reconciliation_required' };
    if (occupiesRunningSlot(plan) && !['completed', 'failed', 'cancelled', 'stopped'].includes(plan.runner?.status)) return { ok: false, reason: 'still_running' };
    if (origin.phase !== 'running' || !settled(plan)) return { ok: false, reason: 'not_slot_holder' };
    if (!await sessionControl.settleEnded(plan)) return { ok: false, reason: 'execution_stop_unconfirmed' };
    if (isolationPlanner) await isolationPlanner.cleanup(plan);
    await promote();
    return { ok: true, planId };
  }

  function releaseSlot(input) {
    const job = () => releaseSlotLocked(input || {});
    if (depth > 0) {
      return new Promise((resolve, reject) => {
        setImmediate(() => {
          exclusive(job).then(resolve, reject);
        });
      });
    }
    return exclusive(job);
  }

  if (typeof goalRunner?.setOnPlanTerminal === 'function') {
    goalRunner.setOnPlanTerminal((event) => {
      void releaseSlot({ planId: event?.planId }).catch(() => {});
    });
  }

  async function reconcilePersistedQueues() {
    for (const plan of delegatedPlans()) {
      if (canManageWorkspace(plan.delegationOrigin.workspaceId) !== true || !executionScheduler.isWorkspaceReady(plan.delegationOrigin.workspaceId)) continue;
      if (recoveryHeld(plan)) continue;
      if (plan.delegationOrigin.phase === 'awaiting_approval' && readLocalPlanApproval(plan, approvalStore)) {
        await resumeFromApprovalLocked({ sessionId: plan.delegationOrigin.sessionId, planId: plan.planId });
      }
      if (isolationPlanner && !plan.delegationOrigin.cancellation && (TERMINAL.has(plan.status)
        || plan.status === 'interrupted' && plan.runner?.status === 'failed')) await isolationPlanner.cleanup(plan);
      if (plan.status === 'completed' && plan.resultAcceptance?.acceptedAt && plan.delegationOrigin.handoffAuthorizedAt
        && plan.deliveryHandoff?.status !== 'delivered' && plan.deliveryHandoff?.status !== 'stopped'
        && typeof goalRunner?.handoffDelegatedPlan === 'function') await handoff.afterAcceptance(plan);
      if (TERMINAL.has(plan.status) && executionScheduler.hasResourceClaim(plan)) await sessionControl.settleEnded(plan);
      if (plan.status === 'completed' && !plan.resultAcceptance?.acceptedAt) await settleLocked(plan.delegationOrigin.sessionId, plan);
    }
    communication.recover({ includeLegacy: false, recoveringStarted: false });
    await promote();
  }

  async function reconcileExpired() {
    for (const plan of delegatedPlans().filter(continuity.expired)) {
      if (canManageWorkspace(plan.delegationOrigin.workspaceId)) await cancellation.cancel({ sessionId: plan.delegationOrigin.sessionId,
        reason: 'supersession_expired', promote: false });
    }
  }
  async function reconcileControls(workspaceId) {
    const plans = delegatedPlans().filter(plan => !workspaceId || plan.delegationOrigin.workspaceId === workspaceId);
    const failures = await sessionControl.reconcile(plans);
    if (typeof recoverStoppedPublications === 'function') {
      const workspaces = new Set(plans.map(plan => plan.delegationOrigin.workspaceId));
      for (const id of workspaces) if (canManageWorkspace(id)) await recoverStoppedPublications(id);
    }
    return failures;
  }
  async function recoverStops() {
    const workspaces = new Set(delegatedPlans().map(plan => plan.delegationOrigin.workspaceId));
    for (const workspaceId of workspaces) if (canManageWorkspace(workspaceId)) {
      obligations.suspendLive(delegatedPlans().filter(plan => plan.delegationOrigin.workspaceId === workspaceId));
      await cancellation.recover(delegatedPlans().filter(plan => plan.delegationOrigin.workspaceId === workspaceId));
      await coordination.recover(workspaceId);
    }
  }
  function reconcileSessions() {
    reconcileDepth += 1;
    if (reconcileDepth === 1) reconcilePlans = null;
    return reconcileControls().then(() => recoverStops()).then(() => resourceContention.reconcile(delegatedPlans()))
      .then(() => reconcileExpired()).then(() => exclusive(() => reconcilePersistedQueues()))
      .finally(() => {
        reconcileDepth -= 1;
        if (reconcileDepth === 0) reconcilePlans = null;
      });
  }
  const reconciled = deferRecovery ? Promise.resolve() : reconcileControls().then(() => reconcileExpired()).then(() => exclusive(() => reconcilePersistedQueues()));

  return {
    executionScheduler,
    sessionControl,
    resourceWaits,
    async readWorkHistory(input, context) {
      const work = workBudgetBinding(context.workspaceId)?.store.readWork(input.workId);
      if (!work) return { error: 'work_not_found' };
      const target = input.conversationId || context.conversationId;
      if (context.role === 'project_agent') {
        if (work.parentConversationId !== context.conversationId) return { error: 'history_out_of_scope' };
        if (target !== context.conversationId && !delegatedPlans().some(plan => plan.conversationId === target
          && plan.delegationOrigin.workId === work.workId)) return { error: 'history_out_of_scope' };
      } else if (context.role !== 'work_session' || target !== context.conversationId
        || context.workId !== work.workId || findBySession(context.sessionId)?.conversationId !== target) return { error: 'history_out_of_scope' };
      if (typeof conversationStore.readInteractionPage !== 'function') return { error: 'history_unavailable' };
      const page = await conversationStore.readInteractionPage(target, { before: input.before, limit: Math.min(50, input.limit || 20) });
      return page || { error: 'source_unavailable' };
    },
    summaries: input => readQuery.run(() => summaries(input)),
    coordinateWork: (input, context) => coordination.coordinate(input, context),
    coordinationFacts: (workspaceId, conversationId, scope) => coordination.facts(workspaceId, conversationId, scope),
    recoverCoordination: workspaceId => coordination.recover(workspaceId),
    sendAgentMessage: (input, context) => exclusive(() => communication.send(input, context)),
    recoverAgentMessages: () => exclusive(() => communication.recover()),
    auditLegacyCriteria(planId, criterionIds) { return legacyCriteria.audit(planId, criterionIds); },
    recoverLegacyCriteria(audit) {
      return exclusive(async () => {
        const revised = legacyCriteria.apply(audit);
        // Recheck the retained report under the revised authority; never launch a replacement task.
        if (typeof goalRunner?.start === 'function') await goalRunner.start(revised.planId, { awaitIdle: true });
        return goalPlanStore.getPlan(revised.planId);
      });
    },
    recoverQueue(workspaceId) {
      return exclusive(() => {
        if (!canManageWorkspace(workspaceId)) throw new Error('lease_unavailable');
        communication.recover();
        return executionScheduler.reconcile(delegatedPlans(), { workspaceId });
      });
    },
    resumeRecovered(workspaceId) {
      return reconcileControls(workspaceId).then(() => resourceContention.reconcile(delegatedPlans().filter(plan => plan.delegationOrigin.workspaceId === workspaceId)))
        .then(() => { obligations.suspendLive(delegatedPlans().filter(plan => plan.delegationOrigin.workspaceId === workspaceId)); return cancellation.recover(delegatedPlans().filter(plan => plan.delegationOrigin.workspaceId === workspaceId)); }).then(() => coordination.recover(workspaceId)).then(async () => {
        for (const plan of delegatedPlans().filter(plan => plan.delegationOrigin.workspaceId === workspaceId && isHostHandoffPause(plan))) {
          if (canManageWorkspace(workspaceId) && executionScheduler.isWorkspaceReady(workspaceId))
            await sessionControl.prepareResume(plan, `host-handoff:${plan.planId}:${plan.delegationOrigin.pausedRunnerIntent || plan.runner?.intent || 'execute'}`, exclusive);
        }
      }).then(() => exclusive(async () => {
        if (!executionScheduler.isWorkspaceReady(workspaceId) || !canManageWorkspace(workspaceId)) return;
        for (const plan of delegatedPlans().filter(plan => plan.delegationOrigin.workspaceId === workspaceId)) {
          if (executionScheduler.inspect(plan).reason === 'coordination_reconciliation_required') continue;
          if (isHostHandoffPause(plan)) {
            const { pausedFromPhase, pausedRunnerIntent, ...origin } = plan.delegationOrigin;
            await sessionControl.resume(plan, `host-handoff:${plan.planId}:${plan.delegationOrigin.pausedRunnerIntent || plan.runner?.intent || 'execute'}`);
            goalPlanStore.revisePlan(plan.planId, {delegationOrigin:{...origin,
              executionControl: goalPlanStore.getPlan(plan.planId).delegationOrigin.executionControl,
              executionGeneration: goalPlanStore.getPlan(plan.planId).delegationOrigin.executionGeneration, phase:'queued'}},
              {reason:'host handoff recovered', changedBy:'session-supervisor'});
            goalPlanStore.setRunnerState(plan.planId, { status: 'paused', intent: pausedRunnerIntent || 'execute' });
            continue;
          }
          if (plan.delegationOrigin.phase !== 'running' || !['executing', 'interrupted'].includes(plan.status)
            || plan.runner?.status === 'waiting_user' || ['blocked', 'paused', 'budget_exhausted', 'failed', 'completed'].includes(plan.runner?.status)) continue;
          if (typeof goalRunner?.resume === 'function') await goalRunner.resume(plan.planId, { awaitIdle: false });
        }
        await reconcilePersistedQueues();
        // Startup queue repair runs before workspace readiness. Retry durable mail
        // only after the host has activated its execution admission gate.
        communication.recover();
      }));
    },
    async cancelWorkspace(workspaceId) {
      if (!canManageWorkspace(workspaceId)) return { ok: false, error: 'lease_unavailable' };
      for (const plan of delegatedPlans().filter(plan => plan.delegationOrigin.workspaceId === workspaceId)) {
        if (['completed', 'failed'].includes(plan.status) || plan.resultAcceptance?.acceptedAt) continue;
        const result = await cancellation.cancel({ sessionId: plan.delegationOrigin.sessionId, reason: 'bot_deleted', promote: false });
        if (result?.error) return { ok: false, ...result };
      }
      return { ok: true };
    },
    reconcile: reconcileSessions,
    spawn(input, context) {
      return exclusive(() => spawnLocked(input, context || {}));
    },
    async resume(input, context = {}) {
      const prepared = await continuity.prepareResume(input, context, exclusive);
      if (!prepared.ok) return prepared;
      return exclusive(async () => {
        const result = await continuity.resume(input, context);
        if (!result.ok) return result;
        if (!result.replayed) await promote();
        return { ...project(goalPlanStore.getPlan(result.plan.planId)), ...(result.replayed ? { replayed: true } : {}) };
      });
    },
    reprioritize(input, context = {}) {
      return exclusive(async () => {
        const result = continuity.reprioritize(input, context);
        if (!result.ok) return result;
        await promote();
        return project(goalPlanStore.getPlan(result.plan.planId));
      });
    },
    async controlWork(input, context = {}) {
      const checked = await exclusive(() => {
        const plan = findBySession(input.sessionId);
        const history = conversationStore.getPersistedConversationHistory?.(context.parentConversationId);
        if (!plan || plan.delegationOrigin.workspaceId !== context.workspaceId
          || plan.delegationOrigin.parentConversationId !== context.parentConversationId
          || !context.currentInputAnchors?.includes(input.anchorMessageId)
          || !history?.messages?.some(row => row.id === input.anchorMessageId && isCanonicalUserInput(row))) return { error: 'current_user_required' };
        return { session: project(plan) };
      });
      if (checked.error) return checked;
      const controlled = await controlProjectWork({ session: checked.session, action: input.action, anchorMessageId: input.anchorMessageId, context,
        sessions: () => delegatedPlans().filter(row => row.delegationOrigin.workspaceId === context.workspaceId).map(project),
        pause: id => continuity.suspend(id, null, context),
        cancel: id => cancellation.cancel({ sessionId: id, reason: 'user cancelled work', anchorMessageId: input.anchorMessageId }, context),
        resume: async (sessionId, anchorMessageId) => {
          const prepared = await continuity.prepareResume({ sessionId, anchorMessageId }, context, exclusive);
          return prepared.ok ? exclusive(() => continuity.resume({ sessionId, anchorMessageId }, context)) : prepared;
        },
      });
      if (controlled.ok && input.action === 'resume') await exclusive(() => promote());
      return controlled;
    },
    readQuery: readQuery.run,
    list: input => readQuery.run(() => list(input)),
    /** One fresh plan read for a presentation query; same default bound/order as list(). */
    listByWorkspaceIds(workspaceIds) {
      return readQuery.run(() => {
        const grouped = new Map(workspaceIds.map(id => [id, []]));
        if (!grouped.size) return grouped;
        const plans = readQuery.has('delegated-plans')
          ? delegatedPlans()
          : planCatalog.read({ workspaceIds: new Set(grouped.keys()) });
        for (const plan of plans) {
          const rows = grouped.get(plan.delegationOrigin.workspaceId);
          const session = rows && rows.length < 50 ? presentSession(plan, plans) : null;
          if (session) rows.push(session);
        }
        return grouped;
      });
    },
    async listAttentionSessions(workspaceIds) {
      const grouped = new Map(workspaceIds.map(id => [id, []]));
      if (!grouped.size) return grouped;
      const plans = await planCatalog.readAsync({ workspaceIds: new Set(grouped.keys()) });
      for (const plan of plans) {
        const rows = grouped.get(plan.delegationOrigin.workspaceId);
        if (!rows || rows.length >= 50) continue;
        await yieldToEventLoop();
        const session = readQuery.run(() => presentSession(plan, plans));
        if (session) rows.push(session);
      }
      return grouped;
    },
    /** Complete project facts for the host; model-facing list() remains bounded. */
    sessionsForProject(workspaceId) {
      return readQuery.run(() => {
      const workspace = text(workspaceId);
      if (!workspace) return [];
      const plans = delegatedPlansForWorkspace(workspace);
      return plans.flatMap(plan => {
        const session = presentSession(plan, plans);
        return session ? [session] : [];
      });
      });
    },
    get: input => readQuery.run(() => get(input)),
    /** Verification input is canonical content, independent of acceptance/session projection. */
    readReportSummary(sessionId, knownPlan = null) {
      return readQuery.run(() => {
        const wanted = text(sessionId);
        const plan = knownPlan && typeof knownPlan === 'object' && knownPlan.delegationOrigin?.sessionId === wanted
          ? knownPlan
          : findBySession(wanted);
        return plan ? buildReport(plan, {sessionId:plan.delegationOrigin.sessionId}).summary : '';
      });
    },
    deliveryFacts: id => readQuery.run(() => handoff.facts(id)),
    handleHandoffAnswer(input) { return exclusive(() => handoff.answer(input || {})); },
    inspectExecutionObligations: input => obligations.inspect(input || {}),
    // ADR 127 UO-06 host seams: bounded probes and the policy-delegated gate, host-invoked only.
    reconcileUnknownOutcome: (plan, input) => unknownOutcomeReconciler.reconcile(plan, input || {}),
    resolveUnknownOutcomeBotVerified: (plan, input) => unknownOutcomeResolver.resolveBotVerified(plan, input || {}),
    listPendingObligationGrants: (workspaceId, parentConversationId) => ({ ok: true, grants: obligations.pendingGrants(workspaceId, parentConversationId) }),
    requestObligationAuthorization: input => obligations.requestAuthorization(input || {}),
    confirmObligationGrant: input => obligations.confirm(input || {}),
    revokeObligationGrant: input => obligations.revoke(input || {}),
    resolveExecutionObligation: input => obligations.resolve(input || {}),
    cancel(input, context = {}) {
      return cancellation.cancel(input || {}, context);
    },
    waitForCoordinationIdle: workspaceId => coordination.waitForIdle(workspaceId),
    requestCancel: input => cancellation.request(input || {}),
    recoverCancellations: workspaceId => { obligations.suspendLive(delegatedPlans().filter(plan => plan.delegationOrigin.workspaceId === workspaceId)); return cancellation.recover(delegatedPlans().filter(plan => plan.delegationOrigin.workspaceId === workspaceId)); },
    message(input, context) {
      return exclusive(() => messageLocked(input || {}, context));
    },
    deliverAnswer(input) {
      return exclusive(() => deliverAnswerLocked(input || {}));
    },
    resumeFromApproval(approval) {
      return exclusive(() => resumeFromApprovalLocked(approval || {}));
    },
    settle(sessionId) {
      return exclusive(() => settleLocked(sessionId));
    },
    acceptance(sessionId) {
      return readQuery.run(() => {
      const plan = findBySession(text(sessionId));
      return resultCanBeAccepted(plan) ? decideSessionAcceptance(acceptanceFacts(plan)) : null;
      });
    },
    completionReview(sessionId) {
      return readQuery.run(() => {
      const plan = findBySession(text(sessionId));
      return needsCompletionReview(plan) ? projectCompletionReview(plan, buildSessionReport(plan, project(plan),
        conversationStore.getPersistedConversationHistory(plan.conversationId))) : null;
      });
    },
    confirmCompletion(input) {
      return exclusive(async () => {
        const plan = findBySession(text(input?.sessionId));
        if (!plan || !canManageWorkspace(plan.delegationOrigin.workspaceId)) return { ok: false, error: 'not_found' };
        if (recoveryHeld(plan)) return { ok: false, error: 'coordination_reconciliation_required' };
        try {
          const report = buildSessionReport(plan, project(plan), conversationStore.getPersistedConversationHistory(plan.conversationId));
          return await confirmCompletionReview({ plan, report, review: projectCompletionReview(plan, report),
          reviewToken: input.reviewToken, store: goalPlanStore, runner: goalRunner, now });
        } catch (error) { return { ok: false, error: error?.code || 'completion_confirmation_failed' }; }
      });
    },
    confirmResult(sessionId) {
      return exclusive(() => confirmLocked(sessionId));
    },
    evaluateWrite(sessionId, action) {
      const plan = findBySession(text(sessionId));
      return evaluateWorkSessionWrite(plan, action);
    },
    releaseSlot,
    reconciled,
  };
}

function delegationMessage({ brief, successCriteria, quotes, readOnly }) {
  const criteria = (Array.isArray(successCriteria) ? successCriteria : [])
    .map(item => typeof item === 'string' ? item : item?.description)
    .filter(item => typeof item === 'string' && item.trim())
    .map(item => `- ${item.trim()}`)
    .join('\n');
  const anchors = quotes.filter(Boolean).map((quote) => `> ${quote}`).join('\n');
  const constraint = readOnly
    ? '约束：只读。不要写入、修改或执行会改变工作区的操作。'
    : '约束：可以在工作区边界内修改。';
  return ['委托说明', `目标：${brief}`, '完成标准：', criteria, '锚点原文：', anchors, constraint].join('\n');
}

function inlineAttachmentsCoverOmissions(messages, anchorMessageIds) {
  const rows = Array.isArray(messages) ? messages : [];
  const wanted = new Set(anchorMessageIds);
  const slice = rows.filter(row => wanted.has(row?.id));
  let sawAttachment = false;
  for (const row of slice) {
    if (!row || row.role === 'system' || row.role === 'developer') continue;
    if (row.role === 'tool') return false;
    if (row.tool_calls?.length) return false;
    if (Array.isArray(row.segments) && row.segments.some((segment) => segment?.type !== 'text' && segment?.type !== 'thinking')) {
      return false;
    }
    if (row.content != null && typeof row.content !== 'string') return false;
    const attachments = Array.isArray(row.attachments) ? row.attachments : [];
    if (attachments.length === 0) continue;
    const carried = normalizeInputAttachments(attachments);
    if (carried.length !== attachments.length || carried.some(item => (
      item.kind === 'image' ? !item.dataUrl : item.kind !== 'text' || typeof item.text !== 'string'
    ))) return false;
    sawAttachment = true;
  }
  return sawAttachment;
}

export function imageAttachmentsFromMessages(messages, anchorMessageIds) {
  return attachmentsFromMessages(messages, anchorMessageIds).filter(item => item.kind === 'image');
}

export function attachmentsFromMessages(messages, anchorMessageIds) {
  const wanted = new Set(Array.isArray(anchorMessageIds) ? anchorMessageIds : []);
  const images = [];
  const seen = new Set();
  for (const message of Array.isArray(messages) ? messages : []) {
    if (!wanted.has(message?.id)) continue;
    for (const image of normalizeInputAttachments(message?.attachments)) {
      const key = image.dataUrl || image.artifactRef || `${image.kind}:${image.id}`;
      if (!key || seen.has(key)) continue;
      seen.add(key);
      images.push(image);
      if (images.length > 8) throw new TypeError('anchored messages contain more than 8 attachments');
    }
  }
  return images;
}

export function attachmentRefsFromMessages(messages, anchorMessageIds) {
  const wanted = new Set(Array.isArray(anchorMessageIds) ? anchorMessageIds : []);
  const refs = [];
  for (const message of Array.isArray(messages) ? messages : []) {
    if (!wanted.has(message?.id)) continue;
    const values = Array.isArray(message?.attachmentRefs) ? message.attachmentRefs : [];
    for (const value of values) {
      if (typeof value !== 'string') continue;
      const ref = value.trim();
      if (!ref || ref.length > 500 || refs.includes(ref)) continue;
      refs.push(ref);
      if (refs.length >= 16) return refs;
    }
  }
  return refs;
}

function quotesFor(ids, messages) {
  const byId = new Map();
  for (const message of messages) {
    if (message?.id) byId.set(message.id, message);
  }
  return ids.map((id) => {
    const content = byId.get(id)?.content;
    return typeof content === 'string' ? content : '';
  });
}

function surfaceOf(value) {
  return ['desktop', 'quick_chat', 'tui', 'remote'].includes(value) ? value : 'desktop';
}

function text(value) {
  return typeof value === 'string' && value.trim() ? value.trim() : '';
}

function stringList(value) {
  if (!Array.isArray(value)) return [];
  return value.map((item) => text(item)).filter(Boolean);
}


/** Explicit delegation anchors only. Resource materials remain user context, not authority. */
export function resourceFeedbackFromMessages(messages, anchorMessageIds, { recipient, readResourceFeedback } = {}) {
  const anchors = new Set(anchorMessageIds), rows = new Map();
  for (const message of messages) {
    if (!anchors.has(message?.id)) continue;
    // Only canonical user material can admit a prior fixed result. Assistant
    // fields and prose cannot manufacture a frozen user selection.
    if (message.role !== 'user') continue;
    const refs = restoreResourceFeedbackTransport(message.resourceFeedback, message.attachments);
    if (refs.some(ref => ref.resource.kind === 'interactive')) {
      if (!recipient || typeof readResourceFeedback !== 'function') throw Object.assign(new TypeError('INTERACTIVE_FEEDBACK_UNAVAILABLE'), { code: 'INTERACTIVE_FEEDBACK_UNAVAILABLE' });
      const actual = readResourceFeedback(message, recipient.workspaceId);
      if (JSON.stringify(actual) !== JSON.stringify(refs)) throw Object.assign(new TypeError('INTERACTIVE_FEEDBACK_MISMATCH'), { code: 'INTERACTIVE_FEEDBACK_MISMATCH' });
    }
    for (const ref of refs) {
      if (recipient && (ref.recipient.workspaceId !== recipient.workspaceId || ref.recipient.conversationId !== recipient.conversationId)) throw new TypeError('RESOURCE_FEEDBACK_RECIPIENT_CHANGED');
      if (rows.has(ref.id) && JSON.stringify(rows.get(ref.id)) !== JSON.stringify(ref)) throw new TypeError('RESOURCE_FEEDBACK_ID_CONFLICT');
      rows.set(ref.id, ref);
    }
  }
  const result = normalizeResourceFeedbackList([...rows.values()]);
  if (!result) throw new TypeError('RESOURCE_FEEDBACK_LIMIT');
  return result;
}
