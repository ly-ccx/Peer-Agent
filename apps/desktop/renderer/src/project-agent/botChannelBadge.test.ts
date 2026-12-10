import assert from 'node:assert/strict';
import test from 'node:test';
import { botAvatarRuntimeProps, resolveBotChannelBadge } from './botChannelBadge.ts';

const PROVIDERS = ['minimax', 'zhipu', 'deepseek', 'openai'] as const;

const ENGINES = [
  { binding: { kind: 'codex' as const, instanceId: 'codex-default' }, executorKind: 'codex', manifestId: 'codex' },
  { binding: { kind: 'claude_code' as const }, executorKind: 'claude-code', manifestId: 'claude_code' },
  { binding: { kind: 'acp' as const, acpProductId: 'opencode', instanceId: 'opencode-default' }, executorKind: 'opencode', manifestId: 'opencode' },
  { binding: { kind: 'acp' as const, acpProductId: 'cursor', instanceId: 'cursor-default' }, executorKind: 'cursor', manifestId: 'cursor' },
  { binding: { kind: 'acp' as const, acpProductId: 'github-copilot-cli' }, executorKind: 'github-copilot-cli', manifestId: 'github-copilot-cli' },
  { binding: { kind: 'acp' as const, acpProductId: 'antigravity-acp' }, executorKind: 'antigravity-acp', manifestId: 'antigravity-acp' },
];

test('a Peer Core bot stays blank even when a model provider is configured', () => {
  for (const channelId of PROVIDERS) {
    const configured = {
      kind: 'project' as const,
      runtimeBinding: { kind: 'peer' as const },
      modelPolicy: { mode: 'fixed', channelId },
    };
    const props = botAvatarRuntimeProps(configured);
    assert.deepEqual(props, { executorKind: 'peer', runtimeManifestId: null });
    assert.equal(resolveBotChannelBadge(props), null, channelId);
  }
  assert.equal(resolveBotChannelBadge({ executorKind: 'peer', runtimeManifestId: 'peer' }), null);
  assert.equal(resolveBotChannelBadge({}), null);
});

test('an external engine wears its official mark from the live thread or the bot default', () => {
  for (const engine of ENGINES) {
    const fromProfile = botAvatarRuntimeProps({ kind: 'project', runtimeBinding: engine.binding });
    const fromActive = botAvatarRuntimeProps(
      { kind: 'project', runtimeBinding: { kind: 'peer' } },
      { activeRuntimeBinding: engine.binding },
    );
    for (const props of [fromProfile, fromActive]) {
      assert.equal(props.executorKind, engine.executorKind);
      assert.equal(props.runtimeManifestId, engine.manifestId);
      assert.deepEqual(resolveBotChannelBadge(props), {
        kind: 'engine', manifestId: engine.manifestId, executorKind: engine.executorKind,
      });
    }
  }
});

test('the open thread wins, a peer lock stays blank, and the global Peer bot wears its external engine', () => {
  const active = botAvatarRuntimeProps(
    { runtimeBinding: { kind: 'peer' } },
    { activeRuntimeBinding: { kind: 'codex', instanceId: 'codex-default' } },
  );
  assert.equal(active.runtimeManifestId, 'codex');

  const lockedPeer = botAvatarRuntimeProps(
    { runtimeBinding: { kind: 'codex' } },
    {
      activeRuntimeBinding: { kind: 'codex' },
      lockedRuntime: { kind: 'peer', instanceId: 'peer-builtin', manifestId: 'peer' },
    },
  );
  assert.equal(resolveBotChannelBadge(lockedPeer), null);

  const draft = botAvatarRuntimeProps(
    { runtimeBinding: { kind: 'peer' } },
    { draftBinding: { kind: 'acp', acpProductId: 'cursor' } },
  );
  assert.equal(draft.executorKind, 'cursor');
  assert.equal(draft.runtimeManifestId, 'cursor');

  const lookedUp = botAvatarRuntimeProps(
    { runtimeBinding: { kind: 'peer' } },
    {
      activeRuntimeBinding: { kind: 'acp', instanceId: 'cursor-default' },
      entries: [{ manifest: { id: 'cursor' }, instance: { instanceId: 'cursor-default' } }],
    },
  );
  assert.equal(lookedUp.executorKind, 'cursor');
  assert.equal(lookedUp.runtimeManifestId, 'cursor');

  const globalBot = botAvatarRuntimeProps({
    kind: 'global',
    runtimeBinding: { kind: 'codex', instanceId: 'codex-default' },
  });
  assert.equal(globalBot.runtimeManifestId, 'codex');
  assert.deepEqual(resolveBotChannelBadge(globalBot), {
    kind: 'engine', manifestId: 'codex', executorKind: 'codex',
  });

  const globalPeer = botAvatarRuntimeProps(
    { kind: 'global', runtimeBinding: { kind: 'codex' } },
    { lockedRuntime: { kind: 'peer', instanceId: 'peer-builtin', manifestId: 'peer' } },
  );
  assert.equal(resolveBotChannelBadge(globalPeer), null);

  // In-place engine switch (draftBinding) immediately updates the badge over the previous thread runtime.
  const switchedToCodex = botAvatarRuntimeProps(
    { kind: 'project', runtimeBinding: { kind: 'peer' } },
    {
      lockedRuntime: { kind: 'acp', instanceId: 'antigravity-acp-default', manifestId: 'antigravity_acp' },
      draftBinding: { kind: 'codex', instanceId: 'codex-default' },
    },
  );
  assert.equal(switchedToCodex.runtimeManifestId, 'codex');

  // Switching back to Peer Core immediately clears the engine badge.
  const switchedToPeer = botAvatarRuntimeProps(
    { kind: 'project', runtimeBinding: { kind: 'codex' } },
    {
      lockedRuntime: { kind: 'codex', instanceId: 'codex-default', manifestId: 'codex' },
      draftBinding: { kind: 'peer', instanceId: 'peer-builtin' },
    },
  );
  assert.equal(resolveBotChannelBadge(switchedToPeer), null);
});
