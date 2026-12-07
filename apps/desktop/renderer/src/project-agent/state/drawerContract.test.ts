import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

const rendererSrc = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');

function source(relativePath: string): string {
  return readFileSync(path.join(rendererSrc, relativePath), 'utf8');
}

function lineCount(relativePath: string): number {
  const text = source(relativePath);
  if (!text) return 0;
  return text.split('\n').length - (text.endsWith('\n') ? 1 : 0);
}

test('关闭抽屉时把焦点还给触发按钮', () => {
  const drawer = source('project-agent/drawer/BotProfileDrawer.tsx');
  assert.match(drawer, /useBotDrawerFocus\([\s\S]*bodyRef, triggerRef, close/);
  assert.match(drawer, /restoreFocusRef=\{triggerRef\}/);
  assert.match(source('project-agent/drawer/useBotDrawerFocus.ts'), /useFocusScope\(body, active, \{ trap: false, restore: trigger/);
  assert.match(source('app/hooks/useFocusScope.ts'), /previous\?\.isConnected[\s\S]*focusWithoutScroll\(previous\)/);
  assert.match(source('app/hooks/focusScope.ts'), /target\.focus\(\{ preventScroll: true \}\)/);
  assert.match(source('project-agent/drawer/useBotDrawerFocus.ts'), /body\.current\?\.contains\(target\)[\s\S]*close\.current\(\)/);
  assert.match(drawer, /from '\.\.\/\.\.\/app\/components\/Drawer'/);
});

test('记忆页动作和回复芯片都经记忆 IPC', () => {
  const page = source('project-agent/drawer/MemoryTab.tsx');
  const candidates = source('project-agent/drawer/MemoryCandidates.tsx');
  const calls = [...(page + candidates).matchAll(/clientApi\.(\w+)/g)].map((match) => match[1]);
  assert.deepEqual([...new Set(calls)].sort(), [
    'onProjectAgentChanged',
    'openPath',
    'projectMemoryCandidatesList',
    'projectMemoryCandidatesResolve',
    'projectMemoryConsolidate',
    'projectMemoryEdit',
    'projectMemoryExport',
    'projectMemoryForget',
    'projectMemoryList',
    'projectMemoryPin',
    'projectMemoryPurge',
    'projectMemoryRestore',
    'projectMemorySetSwitches',
  ]);
  assert.equal(page.includes('localStorage'), false);
  assert.equal(page.includes('child_process'), false);
  const bubble = source('project-agent/conversation/ReplyContext.tsx');
  assert.match(bubble, /projectMemoryList/);
  assert.match(bubble, /projectMemoryLearnedReceipt/);
  assert.match(bubble, /projectMemoryProposeUndo/);
  assert.match(bubble, /projectMemoryProposeRescope/);
  assert.match(bubble, /aria-expanded/);
  assert.equal(bubble.includes('<span>{i18n.t(\'projectAgent.chat.memoryUsed\''), false);
});

test('设置项只经 IPC 写入', () => {
  const settings = source('project-agent/drawer/BotSettingsTab.tsx');
  const calls = [...settings.matchAll(/clientApi\.(\w+)/g)].map((match) => match[1]);
  assert.deepEqual([...new Set(calls)].sort(), ['getSettings', 'projectAgentDelete', 'projectAgentSetUnknownOutcomePolicy', 'projectAgentUpdateProfile', 'updateSettings']);
  assert.equal(settings.includes('localStorage'), false);
  assert.equal(settings.includes('child_process'), false);
  assert.equal(settings.includes('modelRoutingUpdate'), false);
});

test('ChatSurface 不超过原模块预算', () => {
  assert.ok(lineCount('chat/components/ChatSurface.tsx') <= 3306, '抽离逻辑可以减行，新增职责仍须放到独立模块');
});

test('档案抽屉与页签共用单行关闭栏，顶栏按钮跨页签直接开关', () => {
  const drawer = source('project-agent/drawer/BotProfileDrawer.tsx');
  assert.match(drawer, /!embedded && inspect \? <header className="bot-drawer-head">/);
  assert.match(drawer, /<div className="bot-drawer-bar">[\s\S]*<BotDrawerSegments[\s\S]*className="ui-button bot-drawer-close"/);
  const shell = source('project-agent/BotListShell.tsx');
  assert.match(shell, /aria-expanded=\{settingsOpen\}/);
  assert.match(shell, /settingsOpen && detailsVisible\s*\?\s*closeDrawer\(current\) : openDrawer\(current, 'general'\)/);
  assert.equal(/current\.tab === 'settings'/.test(shell), false);
});

test('settings segments expose four destinations while history and watches keep their detail entry points', () => {
  const drawer = source('project-agent/drawer/BotProfileDrawer.tsx');
  assert.match(drawer, /const TABS = \['general', 'brain', 'memory', 'permissions'\]/);
  assert.doesNotMatch(drawer, /TasksTab|memory\.tab === 'tasks'/);
  assert.match(drawer, /selected=\{settingsTab\}/);
  assert.match(drawer, /memory\.tab === 'timeline'[\s\S]*<InterBotTimeline/);
  assert.match(drawer, /memory\.tab === 'watch' \? \([\s\S]*<ObjectivesTab/);
  assert.match(drawer, /memory\.tab === 'memory' && visible \? \([\s\S]*<MemoryTab/);
  assert.match(drawer, /status: 'conflicted'/);
  assert.match(drawer, /<BotAccessControl workspaceId=\{workspaceId\} i18n=\{i18n\} variant="segments"/);
});
