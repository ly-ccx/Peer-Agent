import assert from 'node:assert/strict';
import test from 'node:test';
import { createI18n } from '@peer-agent/i18n';
import { WORK_SESSION_STATUSES } from '@peer-agent/protocol';
import { quietLabel, quietWaitSummary } from './quietFeedLabels.ts';

const cases = {
  trigger: ['bot_bus_mail', 'worker_report', 'event_wait', 'routine', 'coordination', 'user'],
  waitKind: ['workflow_run', 'pr', 'timer_once', 'webhook', 'process_exit'],
  wait: ['armed', 'fired', 'expired', 'cancelled', 'failed'],
  mail: ['delivered', 'completed', 'acked', 'pending', 'expired'],
  work: ['pending', 'in_progress', 'waiting', 'delivered', 'completed', ...WORK_SESSION_STATUSES],
  step: ['ok', 'completed', 'failed', 'error'],
};
for (const locale of ['zh-CN', 'en-US']) {
  test('quiet inspector localizes every field and safely degrades new codes in ' + locale, () => {
    const i18n = createI18n(locale);
    for (const field of Object.keys(cases) as (keyof typeof cases)[]) {
      const unknown = i18n.t('projectAgent.quiet.unknown');
      assert.equal(quietLabel(i18n, field, '__proto__'), unknown);
      assert.equal(quietLabel(i18n, field, 'unrecognized'), unknown);
      for (const value of cases[field]) {
        const label = quietLabel(i18n, field, value);
        assert.notEqual(label, unknown, value);
        assert.notEqual(label, value);
        assert.doesNotMatch(label, /_|projectAgent\./);
      }
    }
    assert.equal(quietLabel(i18n, 'mail', 'completed'), quietLabel(i18n, 'mail', 'delivered'));
    assert.notEqual(quietLabel(i18n, 'step', 'completed'), quietLabel(i18n, 'mail', 'completed'));
    assert.equal(quietWaitSummary(i18n, 'ok'), quietLabel(i18n, 'step', 'completed'));
    assert.equal(quietWaitSummary(i18n, 'CI #42'), 'CI #42');
  });
}
