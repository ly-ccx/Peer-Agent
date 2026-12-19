import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';
import { test } from 'node:test';

const mainSource = readFileSync(new URL('./main.mjs', import.meta.url), 'utf8');
const readOnlyViewSource = readFileSync(
  new URL('../../renderer/src/project-agent/drawer/ReadOnlyConversationView.tsx', import.meta.url),
  'utf8',
);
const botConversationSource = readFileSync(
  new URL('../../renderer/src/project-agent/conversation/BotConversation.tsx', import.meta.url),
  'utf8',
);
const nativeHostSource = readFileSync(
  new URL('../../../../crates/peer-runtime/src/conversation_host.rs', import.meta.url),
  'utf8',
);
const nativeClassicConversationsSource = readFileSync(
  new URL('../../../../crates/peer-core-rpc/src/classic_conversations.rs', import.meta.url),
  'utf8',
);

test('conversation send, restore and TUI resume share the canonical history seam', () => {
  assert.equal(existsSync(new URL('../../../../packages/runtime-node', import.meta.url)), false);
  assert.match(mainSource, /classicCoreBridge\.chatContextRestored/);
  assert.doesNotMatch(mainSource, /async function handleChatContextRestored/);
  assert.doesNotMatch(mainSource, /projectConversationHistory\(conv\.messages\)/);
  assert.match(nativeClassicConversationsSource, /pub async fn handle_context_restored/);
  assert.match(nativeClassicConversationsSource, /read_context_snapshot/);
  assert.match(nativeHostSource, /canonical_history::project_history\(&history\.history\.messages\)/);
});

test('Renderer conversation views never build provider history or revive retired Classic ChatSurface', () => {
  assert.equal(existsSync(new URL('../../renderer/src/chat/components/ChatSurface.tsx', import.meta.url)), false);
  for (const rendererSource of [readOnlyViewSource, botConversationSource]) {
    assert.doesNotMatch(rendererSource, /toApiMessages\(contextMessages\)/);
    assert.doesNotMatch(rendererSource, /chatSend\(\{\s*messages:/);
    assert.doesNotMatch(rendererSource, /buildConversationContinuityContext\(/);
  }
});

test('legacy host-specific history projectors cannot return to production paths', () => {
  assert.doesNotMatch(mainSource, /function\s+toProjectionMessages\s*\(/);
  assert.doesNotMatch(mainSource, /function\s+toRuntimeMessages\s*\(/);
  assert.doesNotMatch(mainSource, /function\s+continuityContextFromMessages\s*\(/);
  assert.doesNotMatch(nativeHostSource, /fn\s+model_messages_from_stored\s*\(/);
});
