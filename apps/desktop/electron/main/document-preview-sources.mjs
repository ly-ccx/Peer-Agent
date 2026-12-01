import { realpathSync } from 'node:fs';
import path from 'node:path';
import { botResourceReferences } from '@peer-agent/protocol';
import { insideDocumentRoot } from './document-preview-path.mjs';

const physical = target => {
  try { return target && realpathSync(target); } catch { return undefined; }
};
const safeId = value => typeof value === 'string' && /^[\w.-]{1,256}$/u.test(value);

/** Resolve policy and provenance from local authorities, never from a renderer hint. */
export function createDocumentPreviewSources({ getProjectAccess, goalPlans, conversations, dataHome, getViewingWorkspace }) {
  function taskForPlan(plan, workspaceId, parent) {
    const origin = plan?.delegationOrigin;
    if (origin?.workspaceId !== workspaceId || origin.parentConversationId !== parent || !safeId(origin.sessionId)) return;
    const binding = plan.deliveryBinding;
    const root = binding?.executionIsolation === 'worktree' ? physical(binding.worktreePath) : undefined;
    return { task: { sessionId: origin.sessionId, planId: plan.planId }, conversationId: plan.conversationId, root };
  }

  async function verifyTask(access, workspaceId, task) {
    if (!task) return false;
    const sessionId = task.task.sessionId;
    const session = await (access.getSessionAsync?.(sessionId) ?? access.getSession?.(sessionId));
    return session?.workspaceId === workspaceId && session.sessionId === sessionId
      && (session.report?.planId ?? session.planId) === task.task.planId;
  }

  async function currentContext(reference, parent) {
    const access = getProjectAccess();
    const { workspaceId } = reference;
    if (!access || getViewingWorkspace() !== workspaceId || access.directory.conversationId(workspaceId) !== parent) return;
    const result = await access.readAccessPolicy({ workspaceId });
    const policy = result?.policy;
    if (!result?.ok || policy?.conversationId !== parent || policy.workspaceId !== workspaceId) return;
    const context = { key: `${workspaceId}:${parent}:${policy.revision}`, accessLevel: policy.accessLevel, conversationId: parent };

    if (reference.task) {
      const { planId, sessionId } = reference.task;
      if (!safeId(planId) || !safeId(sessionId)) return;
      const task = taskForPlan(goalPlans.getPlan(planId), workspaceId, parent);
      if (task?.task.sessionId !== sessionId || !task.conversationId || !await verifyTask(access, workspaceId, task)) return;
      return { ...context, key: `${context.key}:${planId}:${task.root}`, task: task.task, taskRoot: task.root, conversationId: task.conversationId };
    }
    const managedRoot = path.join(dataHome, 'goal-plans', 'worktrees');
    const physicalManagedRoot = physical(managedRoot);
    const worktreeRoot = [managedRoot, physicalManagedRoot].find(root => root && insideDocumentRoot(root, reference.path));
    if (!worktreeRoot) return context;
    // A managed worktree is addressed by its planId. Verify the current plan and Task Session
    // binding before exposing even one file under application storage.
    const [planId] = path.relative(worktreeRoot, reference.path).split(path.sep);
    if (!safeId(planId)) return context;
    const task = taskForPlan(goalPlans.getPlan(planId), workspaceId, parent);
    const absTarget = task?.root && physical(reference.path);
    if (!absTarget || !insideDocumentRoot(task.root, absTarget) || !await verifyTask(access, workspaceId, task)) return context;
    return { ...context, key: `${context.key}:${planId}:${task.root}`, task: task.task, taskRoot: task.root, taskFromPath: true };
  }

  async function hasSource({ reference, messageId, evidenceRef, context, target }) {
    if (messageId) {
      try {
        const history = await conversations.readInteractionProcess(context.conversationId, { messageId });
        const reply = history?.messages.find(row => row.id === messageId && row.kind === 'agent_reply');
        const turn = reply && history.messages.find(row => row.id === reply.turnId && row.kind === 'agent_turn');
        if (turn && botResourceReferences(turn.rounds).some(hint => path.isAbsolute(hint.path) && physical(hint.path) === target)) {
          return 'conversation';
        }
      } catch { /* Keep the normal access policy if source records are unavailable. */ }
    }
    if (evidenceRef) {
      try {
        const evidence = await getProjectAccess().readEvidence({ evidenceRef, context: {
          workspaceId: reference.workspaceId, ...(context.task ? { task: context.task } : {}),
        } });
        if (evidence?.deliveryStatus === 'available' && evidence.deliveries?.some(delivery =>
          typeof delivery.reference?.path === 'string' && path.isAbsolute(delivery.reference.path)
          && physical(delivery.reference.path) === target)) return 'conversation';
      } catch { /* Unconfirmed evidence cannot bind this file. */ }
    }
    try {
      const access = getProjectAccess();
      const workspace = access.directory.get(reference.workspaceId);
      if (workspace?.ok && !insideDocumentRoot(physical(workspace.path) || workspace.path, target)
        && await access.containsDocumentWorktree(reference.workspaceId, target)) return 'worktree';
    } catch { /* An unavailable Git source cannot confer access. */ }
    return null;
  }

  return { currentContext, hasSource };
}
