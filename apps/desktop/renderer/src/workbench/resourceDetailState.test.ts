import assert from 'node:assert/strict';
import test from 'node:test';
import { resourceDetailKey, resourceDetailReturnLabel, sameResourceDetail } from './resourceDetailState.ts';
import { botDetailReference } from '../project-agent/drawer/botDetailReference.ts';

test('detail identity is scoped by Bot and domain ID, independently of labels and task status', () => {
  const task = { workspaceId: 'A', kind: 'task' as const, sessionId: 'work' };
  assert.equal(sameResourceDetail(task, { ...task }), true);
  assert.equal(sameResourceDetail(task, { ...task, workspaceId: 'B' }), false);
  assert.equal(sameResourceDetail(task, { ...task, sessionId: 'other' }), false);
  assert.notEqual(resourceDetailKey(task), resourceDetailKey({ workspaceId: 'A', kind: 'reply', replyId: 'work' }));
  assert.equal(resourceDetailReturnLabel(task, true), '返回任务');
  assert.equal(sameResourceDetail({ workspaceId: 'A', kind: 'evidence', evidenceRef: 'e', replyId: 'one' },
    { workspaceId: 'A', kind: 'evidence', evidenceRef: 'e', replyId: 'two' }), false);
});

test('the existing domain state selects Bot information, reply, reply thread, evidence and process without executing anything', () => {
  assert.equal(botDetailReference('A', null).kind, 'bot');
  assert.equal(botDetailReference('A', { replyId: 'reply', evidence: null, rounds: null }).kind, 'reply');
  const thread = botDetailReference('A', { replyThreadId: 'bot-1', evidence: null, rounds: null });
  assert.deepEqual(thread, { workspaceId: 'A', kind: 'reply_thread', replyThreadId: 'bot-1' });
  assert.notEqual(resourceDetailKey(thread), resourceDetailKey({ workspaceId: 'A', kind: 'reply', replyId: 'bot-1' }));
  assert.equal(resourceDetailReturnLabel(thread, true), '返回回复列表');
  assert.equal(resourceDetailReturnLabel(thread, false), 'Return to reply thread');
  assert.equal(botDetailReference('A', { evidence: null, rounds: [] }).kind, 'process');
  const evidence: any = { evidenceRef: 'record-1', ok: true };
  assert.deepEqual(botDetailReference('A', { replyId: 'reply', evidence, rounds: null }),
    { workspaceId: 'A', kind: 'evidence', evidenceRef: 'record-1', replyId: 'reply' });
});
