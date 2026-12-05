import assert from 'node:assert/strict';
import test from 'node:test';
import type { GroupChatEvent } from '@peer-agent/protocol';
import { editMentions, groupApprovalOwner } from './groupMessageState.ts';

const event: GroupChatEvent = {
  type: 'approval_ref',
  groupId: 'team',
  eventId: 'event',
  seq: 11,
  turnId: 'turn',
  at: '',
  authorKind: 'bot',
  authorBotId: 'alice',
  payload: {
    workspaceId: 'alice',
    conversationId: 'alice-thread',
    turnId: 'turn',
    groupChatId: 'team',
    approvalId: 'permission',
  },
};

test('an approval is admitted only for the same group, turn and speaking Bot', () => {
  assert.deepEqual(groupApprovalOwner(event, 'team'), {
    workspaceId: 'alice',
    conversationId: 'alice-thread',
    approvalId: 'permission',
  });
  assert.equal(groupApprovalOwner(event, 'other'), null);
  for (const change of [
    { workspaceId: 'bob' },
    { turnId: 'old' },
    { approvalId: '' },
    { conversationId: null },
    { groupChatId: 'another' },
  ]) {
    assert.equal(groupApprovalOwner({ ...event, payload: { ...event.payload, ...change } }, 'team'), null);
  }
});

test('mention edits preserve UTF-16 offsets and remove the identity of a rewritten token', () => {
  const text = '🐱 @Alice and @Bob';
  const mentions = [
    { botId: 'a', start: 3, end: 9 },
    { botId: 'b', start: 14, end: 18 },
  ];
  const edit = '🐱 @Amy and @Bob';
  assert.deepEqual(editMentions(text, edit, mentions), [{ botId: 'b', start: 12, end: 16 }]);
  assert.deepEqual(editMentions(text, text + '!', mentions), mentions);
});
