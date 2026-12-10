import assert from 'node:assert/strict';
import test from 'node:test';
import { createI18n } from '@peer-agent/i18n';
import { resolveSettingsSection, settingsNavigation } from './settingsNavigation.ts';

const zh = createI18n('zh-CN');
const en = createI18n('en-US');

test('settings has the same 11 destinations in four groups in both languages', () => {
  const groups = [
    ['general', 'appearance', 'instructions', 'shortcuts'],
    ['runtimes', 'providers', 'routing', 'usage'],
    ['rules', 'remote'],
    ['updates'],
  ];
  assert.deepEqual(settingsNavigation(zh, '').map(group => group.label), ['个人', 'AI', '安全与连接', '应用']);
  assert.deepEqual(settingsNavigation(en, '').map(group => group.label), ['Personal', 'AI', 'Security & Connectivity', 'Application']);
  for (const i18n of [zh, en]) {
    assert.deepEqual(settingsNavigation(i18n, '').map(group => group.items.map(item => item.id)), groups);
  }
});

test('existing general, approval and model routes resolve to their current destinations', () => {
  for (const [input, expected] of [
    ['git', 'general'], ['rules', 'rules'], ['providers', 'providers'],
    ['model', 'providers'], ['models', 'providers'], ['runtimes', 'runtimes'],
    ['archived', 'general'], ['developer', 'general'], ['skills', 'general'],
    ['unknown-section', 'general'], [null, 'general'],
  ] as const) assert.equal(resolveSettingsSection(input), expected);
});

test('search follows the moved controls and no longer returns retired Developer or Archived pages', () => {
  for (const [id, queries] of [
    ['general', [' Git ', '分支']],
    ['instructions', ['记忆', '全局规则']],
    ['runtimes', ['执行引擎', 'Codex', 'OpenCode', 'Claude', 'ACP']],
    ['providers', ['模型', '服务商', 'API']],
    ['updates', ['诊断']],
  ] as const) {
    for (const query of queries) {
      assert.ok(settingsNavigation(zh, query).flatMap(group => group.items).some(item => item.id === id), query);
    }
  }
  assert.deepEqual(settingsNavigation(zh, '开发者'), []);
  assert.deepEqual(settingsNavigation(en, 'Developer'), []);
  assert.deepEqual(settingsNavigation(zh, '已归档与历史'), []);
  assert.deepEqual(settingsNavigation(zh, '归档'), []);
  assert.deepEqual(settingsNavigation(en, 'Archived'), []);
});
