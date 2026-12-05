import assert from 'node:assert/strict';
import test from 'node:test';
import { routineCycle } from './routinePresentation.ts';

test('formats one-time schedules in the selected locale', () => {
  const at = '2026-12-08T03:30:00Z';
  for (const [zh, locale, label] of [
    [false, 'en-US', 'Runs once'],
    [true, 'zh-CN', '运行一次'],
  ] as const) {
    const date = new Intl.DateTimeFormat(locale, {
      dateStyle: 'medium',
      timeStyle: 'short',
    }).format(new Date(at));
    assert.equal(routineCycle({ kind: 'once', at }, zh), `${label} · ${date}`);
  }
});

test('renders a one-time schedule with an unreadable instant safely', () => {
  assert.equal(routineCycle({ kind: 'once', at: 'invalid' }, false), 'Runs once');
});
