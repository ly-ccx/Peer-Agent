import assert from 'node:assert/strict';
import test from 'node:test';
import { createI18n } from '@peer-agent/i18n';
import { readDrawerSession } from './drawerState.ts';
import { formatDuration, isExecutionTicking, taskExecutionLabel, taskExecutionTitle } from './taskExecutionDuration.ts';

const zh = createI18n('zh-CN');
const en = createI18n('en-US');
const running = { status: 'running', spawnedAt: '2026-11-26T00:00:00Z', startedAt: '2026-11-26T00:02:00Z' };
const sinceStart = (seconds: number) => Date.parse(running.startedAt) + seconds * 1000;

test('formatDuration is the single unified duration formatter and never fabricates 0 ms', () => {
  assert.equal(formatDuration(undefined), null);
  assert.equal(formatDuration(null), null);
  assert.equal(formatDuration(0), null);
  assert.equal(formatDuration(-500), null);
  assert.equal(formatDuration(250), '<1s');
  assert.equal(formatDuration(42_000), '42s');
  assert.equal(formatDuration(60_000), '1m 00s');
  assert.equal(formatDuration(204_000), '3m 24s');
  assert.equal(formatDuration(3_912_000), '1h 05m');
});

test('header and sidebar use the same canonical formatDuration from worker start, not spawn', () => {
  for (const [seconds, expected] of [
    [0, '<1s'],
    [42, '42s'],
    [60, '1m 00s'],
    [204, '3m 24s'],
    [3912, '1h 05m'],
  ] as const) {
    assert.equal(taskExecutionLabel(running, 'header', sinceStart(seconds), zh), expected);
    assert.equal(taskExecutionLabel(running, 'sidebar', sinceStart(seconds), zh), expected);
  }
});

test('both surfaces show identical unified elapsed time fixed at the first recorded end or presentation durationMs', () => {
  for (const [seconds, expected] of [
    [0.25, '<1s'],
    [42, '42s'],
    [204, '3m 24s'],
    [3912, '1h 05m'],
  ] as const) {
    for (const status of ['result_ready', 'accepted', 'completed', 'failed', 'cancelled', 'verification_failed']) {
      const finished = { ...running, status, endedAt: new Date(sinceStart(seconds)).toISOString() };
      assert.equal(taskExecutionLabel(finished, 'header', sinceStart(5000), zh), expected);
      assert.equal(taskExecutionLabel(finished, 'sidebar', sinceStart(5000), zh), expected);
      assert.equal(taskExecutionLabel(finished, 'header', sinceStart(5000), en), expected);
      assert.equal(isExecutionTicking(finished), false);
    }
  }
  assert.equal(taskExecutionLabel({ status: 'accepted', durationMs: 125_000 }, 'sidebar', 0, zh), '2m 05s');
  assert.equal(taskExecutionLabel({ status: 'accepted', durationMs: 0 }, 'sidebar', 0, zh), null);
});

test('queue, missing and invalid timestamps do not create fake or negative durations', () => {
  const legacy = readDrawerSession({ sessionId: 'legacy', status: 'running', spawnedAt: running.spawnedAt });
  assert.ok(legacy);
  assert.equal(Object.hasOwn(legacy, 'startedAt'), false);
  for (const timing of [legacy, { ...running, status: 'queued' }, { ...running, status: 'starting' },
    { ...running, status: 'accepted' }, { ...running, startedAt: 'invalid' },
    { ...running, endedAt: running.spawnedAt }, { ...running, endedAt: 'invalid' }]) {
    for (const surface of ['header', 'sidebar'] as const) {
      assert.equal(taskExecutionLabel(timing, surface, sinceStart(10), zh), null);
    }
    assert.equal(isExecutionTicking(timing), false);
  }
  assert.equal(taskExecutionLabel(running, 'header', sinceStart(-1), zh), null);
});

test('tooltip includes valid timestamps and meaningful queue wait, without inferring missing facts', () => {
  const endedAt = new Date(sinceStart(42)).toISOString();
  const timing = readDrawerSession({ ...running, sessionId: 'timed', status: 'result_ready', endedAt });
  assert.ok(timing);
  assert.equal(timing.startedAt, running.startedAt);
  assert.equal(timing.endedAt, endedAt);
  const format = new Intl.DateTimeFormat(zh.locale, { dateStyle: 'medium', timeStyle: 'medium' });
  assert.equal(taskExecutionTitle(timing, zh), [
    `发起：${format.format(Date.parse(running.spawnedAt))}`,
    `开始处理：${format.format(Date.parse(running.startedAt))}`,
    `结束：${format.format(Date.parse(endedAt))}`,
    '排队等待：2 分 0 秒',
  ].join('\n'));
  assert.match(taskExecutionTitle({ status: 'queued', spawnedAt: running.spawnedAt }, zh) ?? '', /^发起：[^\n]+$/);
  assert.equal(taskExecutionTitle({ status: 'running', spawnedAt: 'invalid' }, zh), undefined);
});
