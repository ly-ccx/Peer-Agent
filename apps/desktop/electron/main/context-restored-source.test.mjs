import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import test from 'node:test';

test('observed-only restore delegates to Rust Peer Core and never uses billing totals', async () => {
  const mainSource = await readFile(new URL('./main.mjs', import.meta.url), 'utf8');
  assert.match(mainSource, /classicCoreBridge\.chatContextRestored/);
  assert.doesNotMatch(mainSource, /async function handleChatContextRestored/);
  assert.doesNotMatch(mainSource, /latestObservedUsageFromMessages/);
  assert.doesNotMatch(mainSource, /conversationStore\.getLatestObservedUsage/);

  const rustSource = await readFile(
    new URL('../../../../crates/peer-core-rpc/src/classic_conversations.rs', import.meta.url),
    'utf8',
  );
  assert.match(rustSource, /pub async fn handle_context_restored/);
  assert.match(rustSource, /read_context_snapshot/);
  assert.doesNotMatch(rustSource, /latest_observed_usage_from_messages|get_latest_observed_usage/);
});
