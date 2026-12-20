import assert from 'node:assert/strict';
import test from 'node:test';
import { createI18n } from '@peer-agent/i18n';
import { sidebarSubtaskActivity, sidebarSubtaskLabel, sidebarSubtaskOwner } from './sidebarSubtasks.ts';

const en = createI18n('en-US');
const zh = createI18n('zh-CN');

test('the sidebar counts running work and gives host decisions amber priority without double counting', () => {
  const tasks = ['running', 'waiting_user', 'accepted', 'failed', 'queued'].map(status => ({
    sessionId: status, title: status, status, updatedAt: '',
  }));
  assert.deepEqual(sidebarSubtaskActivity(tasks, 0, en), { running: 1, awaiting: 1 });
  assert.deepEqual(sidebarSubtaskActivity(tasks, 2, zh), { running: 1, awaiting: 2 });
  assert.equal(sidebarSubtaskLabel(en, 1, 2, 5, 'Draft'), '2 awaiting you');
  assert.equal(sidebarSubtaskLabel(zh, 1, 1, 5, 'Draft'), '1 项待你决定');
});

test('pinned activity and tray owner copy use singular, plural and neutral counts in both languages', () => {
  assert.equal(sidebarSubtaskLabel(en, 1, 0, 1, 'Draft'), '1 active subtask');
  assert.equal(sidebarSubtaskLabel(zh, 2, 0, 2, 'Draft'), '2 个子任务运行中');
  assert.equal(sidebarSubtaskLabel(en, 0, 0, 1, 'Draft'), 'Draft');
  assert.equal(sidebarSubtaskLabel(zh, 1, 0, 2, 'Draft'), '进行中的子任务 (2)');
  assert.equal(sidebarSubtaskOwner(en, 'Peer', 1), 'Peer · 1 subtask');
  assert.equal(sidebarSubtaskOwner(zh, 'Peer', 2), 'Peer · 2 个子任务');
});
