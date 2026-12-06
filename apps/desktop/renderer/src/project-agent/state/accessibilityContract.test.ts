import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { createI18n } from '@peer-agent/i18n';
const source = (name: string) => readFileSync(new URL('../../' + name, import.meta.url), 'utf8');
test('touched project controls use locale keys, custom controls and SVG icons', () => {
  for (const name of ['project-agent/BotList.tsx','project-agent/drawer/BotProfileDrawer.tsx','project-agent/conversation/UserBubble.tsx','app/components/GeneralPanel.tsx','workbench/BackgroundRuntimePanel.tsx']) {
    assert.doesNotMatch(source(name), /isZh\s*\?/, name);
  }
  const title = 'projectAgent.drawer.leaseTimeline';
  assert.ok(source('project-agent/drawer/BotProfileDrawer.tsx').includes(`i18n.t('${title}')`));
  assert.equal(createI18n('zh-CN').t(title), '跨 Bot 租约时间线');
  assert.equal(createI18n('en').t(title), 'Cross-Bot lease timeline');
  assert.doesNotMatch(source('app/components/GeneralPanel.tsx'), /type="(?:checkbox|time)"/);
  for (const name of ['project-agent/conversation/QuoteChip.tsx','workbench/BackgroundRuntimePanel.tsx']) {
    assert.doesNotMatch(source(name), /[‹×]/); assert.match(source(name), /PeerIcon/);
  }
});
