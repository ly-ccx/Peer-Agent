import assert from 'node:assert/strict';
import test from 'node:test';
import { createClassicCoreBridge } from './classic-core-bridge.mjs';

function makeBridge({ requestImpl, ...hooks } = {}) {
  const calls = [];
  const client = {
    isReady: () => true,
    request: async (method, params, options) => {
      calls.push({ method, params, options });
      return requestImpl ? requestImpl(method, params, options) : [];
    },
  };
  const broadcasted = [];
  const bridge = createClassicCoreBridge({
    getClient: () => client,
    broadcast: (channel, payload) => broadcasted.push({ channel, payload }),
    ...hooks,
  });
  return { bridge, calls, broadcasted };
}

test('classic-core-bridge forwards classic.llm.* RPCs and maintains read-only provider cache', async () => {
  const sample = [{ id: 'p1', groupId: 'g1', model: 'gpt-5', isDefault: true, apiKeyConfigured: true }];
  const { bridge, calls } = makeBridge({
    requestImpl: async (method) => {
      if (method === 'classic.llm.channels.list') return [{ id: 'openai' }];
      if (method === 'classic.llm.service_templates.list') return [{ id: 'openai-api' }];
      if (method === 'classic.llm.providers.list') return sample;
      if (method === 'classic.llm.providers.set_default') return sample;
      if (method === 'classic.llm.account_usage') return { success: true, status: 'ok' };
      return { ok: true };
    },
  });

  assert.deepEqual(await bridge.listLlmChannels(), [{ id: 'openai' }]);
  assert.deepEqual(await bridge.listLlmServiceTemplates(), [{ id: 'openai-api' }]);
  assert.deepEqual(await bridge.listLlmProviders(), sample);
  assert.deepEqual(bridge.getCachedLlmProviders(), sample);
  assert.deepEqual(await bridge.setDefaultLlmProvider('p1'), sample);
  assert.deepEqual(await bridge.fetchLlmAccountUsage('p1', true), { success: true, status: 'ok' });

  assert.deepEqual(
    calls.map((c) => c.method),
    [
      'classic.llm.channels.list',
      'classic.llm.service_templates.list',
      'classic.llm.providers.list',
      'classic.llm.providers.set_default',
      'classic.llm.account_usage',
    ],
  );
});

test('llm.oauth.prompt enforces https-only openExternal and routes device-flow events cleanly', async () => {
  const opened = [];
  const copied = [];
  const oauthEvents = [];
  const caller = { id: 7 };
  let capturedSession = null;

  const { bridge, broadcasted } = makeBridge({
    openExternal: async (url) => opened.push(url),
    writeClipboard: (text) => copied.push(text),
    sendOAuthEvent: (target, channel, payload) => oauthEvents.push({ target, channel, payload }),
    requestImpl: async (method) => {
      if (method === 'classic.llm.oauth.start') {
        capturedSession = 'sess-device-1';
        return {
          sessionId: capturedSession,
          flow: 'device',
          authorizationUrl: 'https://accounts.x.ai/activate',
          userCode: 'ABCD-1234',
          expiresAt: '2026-12-18T12:00:00Z',
        };
      }
      return [];
    },
  });

  // Non-https scheme MUST NOT invoke shell.openExternal!
  bridge.handleNotification('llm.oauth.prompt', {
    sessionId: 'bad',
    flow: 'pkce',
    authorizationUrl: 'javascript:alert(1)',
  });
  bridge.handleNotification('llm.oauth.prompt', {
    sessionId: 'bad2',
    flow: 'pkce',
    authorizationUrl: 'http://127.0.0.1:1455/evil',
  });
  assert.deepEqual(opened, []);

  // Valid https device flow prompt + completion resolves startLlmOAuth.
  const startPromise = bridge.startLlmOAuth(caller, { draft: { channelId: 'grok', authMethod: 'oauth_grok' } });
  await Promise.resolve();
  bridge.handleNotification('llm.oauth.prompt', {
    sessionId: 'sess-device-1',
    flow: 'device',
    authorizationUrl: 'https://accounts.x.ai/activate',
    userCode: 'ABCD-1234',
    expiresAt: '2026-12-18T12:00:00Z',
  });
  bridge.handleNotification('llm.oauth.authorized', { sessionId: 'sess-device-1' });
  bridge.handleNotification('llm.oauth.completed', {
    sessionId: 'sess-device-1',
    providerId: 'grok-1',
    provider: { id: 'grok-1', model: 'grok-4.5' },
    models: [{ id: 'grok-4.5' }],
  });

  const outcome = await startPromise;
  assert.equal(outcome.success, true);
  assert.equal(outcome.provider.id, 'grok-1');
  assert.deepEqual(opened, ['https://accounts.x.ai/activate']);
  assert.deepEqual(copied, ['ABCD-1234']);
  assert.equal(oauthEvents.some((e) => e.channel === 'llm:oauth:pending' && e.target === caller), true);
  assert.equal(oauthEvents.some((e) => e.channel === 'llm:oauth:authorized' && e.target === caller), true);
  assert.equal(broadcasted.some((b) => b.channel === 'llm:oauth:completed'), true);
});

test('unexpected core exit settles pending startLlmOAuth promises instead of hanging', async () => {
  const { bridge } = makeBridge({
    requestImpl: async (method) => {
      if (method === 'classic.llm.oauth.start') {
        return {
          sessionId: 'sess-hang',
          flow: 'pkce',
          authorizationUrl: 'https://auth.openai.com/oauth/authorize',
        };
      }
      return [];
    },
  });

  const pending = bridge.startLlmOAuth({ id: 1 }, { draft: { channelId: 'openai', authMethod: 'oauth_chatgpt' } });
  await new Promise((r) => setTimeout(r, 10));
  bridge.handleUnexpectedExit();
  const result = await pending;
  assert.equal(result.success, false);
  assert.equal(result.error, 'peer_core_exited_unexpectedly');
});
