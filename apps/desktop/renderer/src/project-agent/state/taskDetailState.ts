import type { DrawerSession } from './drawerState';
import { formatDrawerSessionStatus, isActivelyVerifying, isAwaitingBotReport, isStalledRunningStatusLabel, isVerificationFailed, readDrawerSession } from './drawerState.ts';
import { WORK_SESSION_STATUSES } from '@peer-agent/protocol';
import type { I18nRuntime } from '@peer-agent/i18n';
import type { TaskConversationContext } from './taskConversationState';

export type TaskReportState = 'loading' | 'ready' | 'unavailable';

export interface TaskReportRead {
  readonly detail: DrawerSession | null;
  readonly state: TaskReportState;
  readonly refresh: () => void;
}

/** Failed refreshes retain a matching report; deletion and foreign IDs cannot supply it. */
export function settleTaskReport(sessionId: string, result: { ok?: boolean; session?: unknown; code?: string } | null,
  previous: DrawerSession | null): { detail: DrawerSession | null; state: TaskReportState } {
  const detail = result?.ok ? readDrawerSession(result.session) : null;
  if (detail?.sessionId === sessionId) return { detail, state: 'ready' };
  return { detail: result?.code === 'NOT_FOUND' ? null : previous?.sessionId === sessionId ? previous : null, state: 'unavailable' };
}

/** Live list facts own status; the matching detail supplies the report omitted by lists. */
export function mergeTaskDetail(selected: DrawerSession | null, detail: DrawerSession | null): DrawerSession | null {
  if (!selected) return detail;
  if (!detail || detail.sessionId !== selected.sessionId) return selected;
  const current = (!selected.sourceRevision || selected.sourceRevision === detail.sourceRevision)
    && (!selected.observationRevision || selected.observationRevision === detail.observationRevision);
  const model = selected.modelLabel ? selected : detail;
  return { ...detail, ...selected, summary: detail.summary,
    deliveryBinding: selected.deliveryBinding ?? (current ? detail.deliveryBinding : undefined),
    modelLabel: model.modelLabel, modelProviderId: model.modelProviderId, modelId: model.modelId, modelEffort: model.modelEffort,
    coordinationDecision: selected.coordinationDecision,
    blockedReason: selected.blockedReason,
    verificationActive: selected.verificationActive,
    verificationProgress: selected.verificationProgress ?? (current && isActivelyVerifying(selected) ? detail.verificationProgress : undefined),
    workerOutput: detail.workerOutput ?? selected.workerOutput,
    workingPlan: detail.workingPlan ?? selected.workingPlan,
    taskPlan: detail.taskPlan ?? selected.taskPlan,
    failure: detail.failure ?? selected.failure,
    evidenceRefs: detail.evidenceRefs,
    verification: current ? detail.verification : undefined };
}

export function taskWorkspaceSession(live: DrawerSession | null, report: TaskReportRead, sessionsAvailable: boolean,
  i18n: I18nRuntime): DrawerSession | null {
  const merged = mergeTaskDetail(live, report.detail);
  if (!merged) return null;
  if (live && !sessionsAvailable) return {
    ...merged, status: 'unavailable', statusLabel: i18n.t('projectAgent.chat.work.unavailable'), cancelable: false, verification: undefined,
    coordinationDecision: undefined, blockedReason: undefined,
  };
  const verification = report.state === 'ready' && !['queued', 'starting', 'running', 'verifying', 'awaiting_approval'].includes(merged.status)
    ? merged.verification : undefined;
  const status = WORK_SESSION_STATUSES.find(value => value === merged.status);
  const rawStatusLabel = isStalledRunningStatusLabel(merged.status, merged.statusLabel)
    ? i18n.t('projectAgent.chat.sessionState.runningAwaitingOutput')
    : merged.statusLabel;
  const statusLabel = rawStatusLabel || (status ? i18n.t(status === 'waiting_user' ? 'projectAgent.chat.work.waiting'
    : status === 'result_ready' ? 'projectAgent.chat.work.resultReady' : `projectAgent.chat.sessionState.${status}`) : merged.status);
  return { ...merged, statusLabel, verification,
    coordinationDecision: live || report.state === 'ready' ? merged.coordinationDecision : undefined,
  };
}

/** Current host blockers outrank a historical bot note; task instructions are never progress. */
export function taskProgressPreview(session: DrawerSession, context: TaskConversationContext | null, i18n: I18nRuntime): string {
  const current = formatDrawerSessionStatus(session, i18n);
  if (session.resourceBlocker || session.queuedBehind?.length || session.queueReason
    || session.coordination?.phase === 'stopping'
    || ['queued', 'starting', 'stopping', 'awaiting_outcome', 'cancelled', 'accepted', 'failed', 'unavailable'].includes(session.status)) return current;
  if (isActivelyVerifying(session)) return session.verificationProgress
    ? i18n.t('projectAgent.chat.agent.verificationProgress', { count: session.verificationProgress.observationCount })
    : current;
  if (isAwaitingBotReport(session) || isVerificationFailed(session)) return current;
  const status = WORK_SESSION_STATUSES.find(value => value === session.status);
  if (status && session.statusLabel && session.statusLabel !== i18n.t(`projectAgent.chat.sessionState.${status}`)) return current;
  const related = context?.sessionId === session.sessionId ? context : null;
  const needsYou = session.followUp ? session.followUp.owner === 'user' : session.status === 'waiting_user' || session.status === 'result_ready';
  const note = needsYou ? related?.question?.content : related?.content;
  const text = note?.replace(/\s+/g, ' ').trim();
  if (text) {
    const preview = text.length > 120 ? `${text.slice(0, 120)}…` : text;
    return needsYou ? preview : i18n.t('projectAgent.drawer.task.progressNote', { content: preview });
  }
  if (needsYou || session.status === 'result_ready') return current;
  return i18n.t('projectAgent.drawer.task.progressPending');
}
