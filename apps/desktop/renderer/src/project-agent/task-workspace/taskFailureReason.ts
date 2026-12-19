import type { I18nRuntime } from '@peer-agent/i18n';
import type { MatterRun } from '@peer-agent/protocol';
import type { DrawerSession } from '../state/drawerState';
import { matterFailureCopy } from '../state/matterFailurePresentation.ts';

export function taskFailure(i18n: I18nRuntime, session: DrawerSession, run?: MatterRun) {
  const matchingRun = run?.sessionId === session.sessionId
    && run.followUpEpoch === (session.followUpEpoch ?? 0) ? run : undefined;
  const unknown = matchingRun?.state === 'unknown'
    || session.status === 'awaiting_outcome' || session.status === 'interrupted';
  const failure = session.failure;
  const code = matchingRun?.failureCode ?? failure?.code ?? (unknown ? 'execution_outcome_unknown' : undefined);
  if (!unknown && session.status !== 'failed' && matchingRun?.failureStage !== 'verification') return undefined;
  const copy = matterFailureCopy(i18n, {
    failureCode: code,
    failureStage: matchingRun?.failureStage ?? failure?.failureStage ?? (unknown ? 'outcome_unknown' : undefined),
    failureReasonCode: matchingRun?.failureReasonCode ?? failure?.failureReasonCode,
    deliveryReasonCode: matchingRun?.deliveryReasonCode ?? failure?.deliveryReasonCode,
    workerDenial: matchingRun?.workerDenial ?? failure?.workerDenial,
  }, session.status);
  const diagnostic = (matchingRun?.failureSummary ?? failure?.failureSummary ?? failure?.message)?.trim();
  const displayCode = copy.displayedCode ?? (typeof code === 'string' && code.trim() ? code.trim() : undefined);
  const plainText = i18n.t('projectAgent.matterFailure.titleAndReason', {
    title: copy.title,
    reason: copy.plainReason,
  });
  return {
    ...copy,
    text: i18n.t('projectAgent.matterFailure.titleAndReason', copy),
    plainText,
    displayCode,
    code,
    diagnostic: diagnostic && diagnostic !== code && diagnostic !== copy.reason && diagnostic !== copy.plainReason ? diagnostic : undefined,
  };
}
