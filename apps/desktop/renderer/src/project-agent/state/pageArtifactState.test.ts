import assert from 'node:assert/strict';
import test from 'node:test';
import { normalizeBotMessage } from './botConversationState.ts';

const artifact = {
  pageId: '01d249b0-page',
  title: '设置界面重设计 · 表面层 Demo',
  format: 'html_canvas',
  revision: 1,
  action: 'created',
};

test('agent replies keep page artifacts for the open card and leave the visible text alone', () => {
  const raw = {
    id: 'reply-1',
    role: 'assistant',
    kind: 'agent_reply',
    content: '设计稿已经放进文档库。',
    meta: {
      pageArtifacts: [
        artifact,
        { ...artifact, revision: 2, action: 'updated', content: '<h1>secret</h1>', apiKey: 'sk-live' },
        { pageId: 'bad id', title: 'Nope', format: 'html_canvas', revision: 1, action: 'created' },
        { pageId: 'notes', title: 'Notes', format: 'markdown', revision: 4, action: 'created' },
      ],
      turnActionSummary: { toolStepCount: 2, writtenFiles: ['settings-redesign-demo.html'] },
    },
  };
  const before = JSON.stringify(raw);
  const row = normalizeBotMessage(raw)!;
  assert.equal(row.content, '设计稿已经放进文档库。');
  assert.equal(row.content.includes('[Host fact:'), false);
  assert.deepEqual(row.meta.pageArtifacts, [
    { ...artifact, revision: 2, action: 'updated' },
    { pageId: 'notes', title: 'Notes', format: 'markdown', revision: 4, action: 'created' },
  ]);
  assert.equal(JSON.stringify(row.meta).includes('secret'), false);
  assert.equal(JSON.stringify(row.meta).includes('sk-live'), false);
  assert.equal(JSON.stringify(raw), before);
});

test('replies without page artifacts do not invent a card payload', () => {
  const row = normalizeBotMessage({
    id: 'reply-2',
    role: 'assistant',
    kind: 'agent_reply',
    content: '我先看一下。',
    meta: { pageArtifacts: [], turnActionSummary: { toolStepCount: 0, writtenFiles: [] } },
  })!;
  assert.equal(row.meta.pageArtifacts, undefined);
  assert.equal(row.content, '我先看一下。');
});
