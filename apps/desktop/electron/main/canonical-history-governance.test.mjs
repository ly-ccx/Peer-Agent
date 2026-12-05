import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

const mainSource = readFileSync(new URL('./main.mjs', import.meta.url), 'utf8');
const goalRunnerHostSource = readFileSync(new URL('../../../../packages/runtime-node/src/project-agent/goal-runner-host.mjs', import.meta.url), 'utf8');
const rendererSource = readFileSync(
  new URL('../../renderer/src/chat/components/ChatSurface.tsx', import.meta.url),
  'utf8',
);
const nativeHostSource = readFileSync(
  new URL('../../../../crates/peer-runtime/src/conversation_host.rs', import.meta.url),
  'utf8',
);

test('conversation send, restore, Goal Runner and TUI resume share the canonical history seam', () => {
  assert.match(mainSource, /projectConversationHistory\(persistedConversation\.messages\)/);
  assert.match(goalRunnerHostSource, /projectConversationHistory\(conversation\.messages\)/);
  // Open-path restore must stay on the shared projector. It yields, and may
  // reuse the Send Prep load, instead of blocking on a sync full projection.
  assert.match(
    mainSource,
    /async function handleChatContextRestored[\s\S]*?peekConversationLoad\(conversationId\)[\s\S]*?projectConversationHistoryYielding\(conv\.messages\)/,
  );
  assert.doesNotMatch(mainSource, /projectConversationHistory\(conv\.messages\)/);
  assert.match(nativeHostSource, /canonical_history::project_history\(&history\.history\.messages\)/);
});

test('Renderer conversation send submits dispatch facts instead of provider history', () => {
  assert.doesNotMatch(rendererSource, /toApiMessages\(contextMessages\)/);
  assert.doesNotMatch(rendererSource, /chatSend\(\{\s*messages:/);
  assert.doesNotMatch(rendererSource, /buildConversationContinuityContext\(/);
  assert.match(
    rendererSource,
    /conversationsReplaceMessages\(\{\s*id:\s*conversationId,\s*messages:\s*serializeConversationMessages\(\[\.\.\.contextMessages,\s*newAssistant\]\)/,
  );
});

test('legacy host-specific history projectors cannot return to production paths', () => {
  assert.doesNotMatch(mainSource, /function\s+toProjectionMessages\s*\(/);
  assert.doesNotMatch(mainSource, /function\s+toRuntimeMessages\s*\(/);
  assert.doesNotMatch(mainSource, /function\s+continuityContextFromMessages\s*\(/);
  assert.doesNotMatch(nativeHostSource, /fn\s+model_messages_from_stored\s*\(/);
});
