import { createHash } from 'node:crypto';

/** Excludes transient runner state and reviews themselves, so checking cannot invalidate its own source. */
export function criterionSourceRevision(plan) {
  const tasks = nodes => (nodes || []).map(node => ({ taskId: node.taskId, status: node.status,
    result: node.result, evidenceRefs: node.evidenceRefs, subtasks: tasks(node.subtasks) }));
  const facts = [plan?.successCriteria, tasks(plan?.tasks), plan?.manualConfirmations, plan?.deliveryBinding,
    ...(plan?.delegationOrigin?.takeover?.repair === true ? [plan.delegationOrigin.takeover.binding?.executionEpoch] : [])];
  const goal = plan?.goal;
  const hash = createHash('sha256');
  // Legacy goals can be tens of MiB. Stream an unescaped string using the same
  // JSON bytes, avoiding a second copy of the goal on the desktop Main thread.
  if (typeof goal === 'string' && goal.length >= 256 * 1024 && !/["\\\u0000-\u001f\ud800-\udfff]/u.test(goal)) {
    return hash.update('[').update(JSON.stringify(plan?.planId) ?? 'null')
      .update(',"').update(goal).update('",').update(JSON.stringify(facts).slice(1)).digest('hex');
  }
  return hash.update(JSON.stringify([plan?.planId, goal, ...facts])).digest('hex');
}

export function currentModelReview(plan, criterionId) {
  const row = plan?.modelReviews?.findLast(item => item.criterionId === criterionId);
  return row?.sourceRevision === criterionSourceRevision(plan) ? row : null;
}

export function semanticGateCanRun(gate) {
  return gate?.passed === true || (gate?.unmet?.length > 0
    && gate.unmet.every(item => item.kind === 'model_review' || item.reason === 'manual_confirmation_required'));
}
