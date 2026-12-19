import type { I18nRuntime, TranslationKey } from '@peer-agent/i18n';
import { WORK_SESSION_STATUSES } from '@peer-agent/protocol';

// Identical wire values can mean different things for mail, work and individual steps.
const labels = {
  trigger: {
    bot_bus_mail: 'projectAgent.quiet.triggerMail',
    worker_report: 'projectAgent.quiet.triggerReport',
    event_wait: 'projectAgent.quiet.triggerWait',
    routine: 'projectAgent.quiet.triggerRoutine',
    coordination: 'projectAgent.quiet.triggerCoordination',
    user: 'projectAgent.quiet.triggerUser',
  },
  waitKind: {
    workflow_run: 'projectAgent.quiet.workflow',
    pr: 'projectAgent.quiet.pullRequest',
    timer_once: 'projectAgent.quiet.timer',
    webhook: 'projectAgent.quiet.webhook',
    process_exit: 'projectAgent.quiet.process',
  },
  wait: {
    armed: 'projectAgent.quiet.waiting',
    fired: 'projectAgent.quiet.fired',
    expired: 'projectAgent.quiet.expired',
    cancelled: 'projectAgent.quiet.cancelled',
    failed: 'projectAgent.quiet.waitFailed',
  },
  mail: {
    completed: 'projectAgent.quiet.received',
    delivered: 'projectAgent.quiet.received',
    acked: 'projectAgent.quiet.confirmed',
    pending: 'projectAgent.quiet.pendingMail',
    expired: 'projectAgent.quiet.expired',
    failed: 'projectAgent.quiet.failure',
  },
  work: {
    pending: 'projectAgent.quiet.pending',
    waiting: 'projectAgent.quiet.waitingTask',
    in_progress: 'projectAgent.quiet.inProgress',
    delivered: 'projectAgent.quiet.delivered',
    completed: 'projectAgent.quiet.complete',
    verification_failed: 'projectAgent.chat.work.verificationFailed',
    error: 'projectAgent.quiet.failure',
    ok: 'projectAgent.quiet.complete',
  },
  step: {
    ok: 'projectAgent.quiet.complete',
    completed: 'projectAgent.quiet.complete',
    success: 'projectAgent.quiet.complete',
    failed: 'projectAgent.quiet.failure',
    error: 'projectAgent.quiet.failure',
    cancelled: 'projectAgent.quiet.cancelled',
    pending: 'projectAgent.quiet.pending',
    running: 'projectAgent.quiet.inProgress',
  },
} satisfies Record<string, Record<string, TranslationKey>>;

export function quietLabel(i18n: I18nRuntime, field: keyof typeof labels, value: string) {
  if (field === 'work') {
    const status = WORK_SESSION_STATUSES.find(key => key === value);
    if (status) return i18n.t(`projectAgent.chat.sessionState.${status}`);
  }
  const keys: Record<string, TranslationKey> = labels[field];
  return i18n.t(Object.hasOwn(keys, value) ? keys[value]! : 'projectAgent.quiet.unknown');
}

// Wait outcomes can be a readable summary or just a provider conclusion.
export function quietWaitSummary(i18n: I18nRuntime, value: string) {
  if (Object.hasOwn(labels.wait, value)) return quietLabel(i18n, 'wait', value);
  if (Object.hasOwn(labels.step, value)) return quietLabel(i18n, 'step', value);
  if (Object.hasOwn(labels.mail, value)) return quietLabel(i18n, 'mail', value);
  if (Object.hasOwn(labels.trigger, value)) return quietLabel(i18n, 'trigger', value);
  if (Object.hasOwn(labels.waitKind, value)) return quietLabel(i18n, 'waitKind', value);
  return value;
}
