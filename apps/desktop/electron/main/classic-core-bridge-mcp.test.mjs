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
  const bridge = createClassicCoreBridge({
    getClient: () => client,
    ...hooks,
  });
  return { bridge, calls };
}

test('classic-core-bridge forwards all 17 MCP channels to classic.mcp.* RPCs with zero JS fallback', async () => {
  const { bridge, calls } = makeBridge({
    requestImpl: async (method) => {
      if (method === 'classic.mcp.uninstall') return { servers: [], boundCredentialRef: 'mcp-cred:c1', credentialDeleted: true };
      if (method === 'classic.mcp.credential_put') return { credentialRef: 'mcp-cred:c1', storage: 'vault' };
      if (method === 'classic.mcp.credential_delete') return { credentialRef: 'mcp-cred:c1', deleted: true };
      if (method === 'classic.mcp.test_connection') return { ok: true, toolsCount: 2 };
      if (method === 'classic.mcp.refresh_manifest') return { state: 'connected', ok: true, success: true, toolCount: 2 };
      if (method === 'classic.mcp.connect_and_register') return { state: 'connected', ok: true, success: true, toolCount: 2 };
      if (method === 'classic.mcp.read_resource') return { contents: [] };
      if (method === 'classic.mcp.get_prompt') return { messages: [] };
      if (method === 'classic.mcp.oauth_finish') return { ok: true };
      if (method === 'classic.mcp.oauth_cancel') return { success: true };
      return [];
    },
  });

  await bridge.listInstalledMcp();
  await bridge.listMcpCapabilities();
  await bridge.listMcpCredentials();
  assert.deepEqual(await bridge.putMcpCredential({ kind: 'http_bearer', secret: 'tok' }), { credentialRef: 'mcp-cred:c1', storage: 'vault' });
  assert.deepEqual(await bridge.deleteMcpCredential('mcp-cred:c1'), { credentialRef: 'mcp-cred:c1', deleted: true });
  await bridge.installMcpServer({ displayName: 'S1', url: 'https://mcp.example/mcp' });
  await bridge.upsertMcpServer({ id: 's1', displayName: 'S1' });
  await bridge.uninstallMcpServer('s1');
  await bridge.setMcpEnabled('s1', true);
  await bridge.setMcpToolVisibility('s1', 'echo', false);
  await bridge.testMcpConnection({ serverId: 's1' });
  await bridge.refreshMcpManifest('s1');
  await bridge.connectAndRegisterMcp('https://mcp.example/mcp', 'Example');
  await bridge.readMcpResource('s1', 'file:///a.md');
  await bridge.getMcpPrompt('s1', 'summarize', { lang: 'zh' });
  await bridge.finishMcpOAuth('s1', 'code-123');
  await bridge.cancelMcpOAuth({ serverId: 's1' });

  assert.deepEqual(
    calls.map((c) => c.method),
    [
      'classic.mcp.listInstalled',
      'classic.mcp.listCapabilities',
      'classic.mcp.listCredentials',
      'classic.mcp.credential_put',
      'classic.mcp.credential_delete',
      'classic.mcp.install',
      'classic.mcp.upsertServer',
      'classic.mcp.uninstall',
      'classic.mcp.setEnabled',
      'classic.mcp.setToolVisibility',
      'classic.mcp.test_connection',
      'classic.mcp.refresh_manifest',
      'classic.mcp.connect_and_register',
      'classic.mcp.read_resource',
      'classic.mcp.get_prompt',
      'classic.mcp.oauth_finish',
      'classic.mcp.oauth_cancel',
    ],
  );
});

test('mcp.oauth.prompt enforces https-only shell.openExternal and settles startMcpOAuth on completed/failed', async () => {
  const opened = [];
  const { bridge } = makeBridge({
    openExternal: async (url) => opened.push(url),
    requestImpl: async (method) => {
      if (method === 'classic.mcp.oauth_start') {
        return {
          sessionId: 'mcp-sess-1',
          serverId: 's1',
          flow: 'pkce',
          authorizationUrl: 'https://auth.example.com/authorize?state=abc',
        };
      }
      return {};
    },
  });

  // Non-https URLs MUST be blocked from shell.openExternal!
  bridge.handleNotification('mcp.oauth.prompt', {
    sessionId: 'bad-1',
    serverId: 's1',
    flow: 'pkce',
    authorizationUrl: 'javascript:alert(1)',
  });
  bridge.handleNotification('mcp.oauth.prompt', {
    sessionId: 'bad-2',
    serverId: 's1',
    flow: 'pkce',
    authorizationUrl: 'http://127.0.0.1:33418/evil',
  });
  assert.deepEqual(opened, []);

  // Valid https prompt opens external browser and completed notification resolves startMcpOAuth.
  const startPromise = bridge.startMcpOAuth('s1');
  await new Promise((resolve) => setImmediate(resolve));
  bridge.handleNotification('mcp.oauth.prompt', {
    sessionId: 'mcp-sess-1',
    serverId: 's1',
    flow: 'pkce',
    authorizationUrl: 'https://auth.example.com/authorize?state=abc',
  });
  bridge.handleNotification('mcp.oauth.completed', {
    sessionId: 'mcp-sess-1',
    serverId: 's1',
    oauth: 'connected',
    state: 'connected',
    ok: true,
    success: true,
    toolCount: 3,
  });

  const outcome = await startPromise;
  assert.equal(outcome.oauth, 'connected');
  assert.equal(outcome.toolCount, 3);
  assert.deepEqual(opened, ['https://auth.example.com/authorize?state=abc']);
});

test('mcp.oauth.failed and unexpected core exit reject pending startMcpOAuth cleanly', async () => {
  let seq = 0;
  const { bridge } = makeBridge({
    requestImpl: async (method) => {
      if (method === 'classic.mcp.oauth_start') {
        seq += 1;
        return {
          sessionId: `mcp-sess-fail-${seq}`,
          serverId: 's1',
          flow: 'pkce',
          authorizationUrl: 'https://auth.example.com/authorize',
        };
      }
      return {};
    },
  });

  const failedPromise = bridge.startMcpOAuth('s1');
  await new Promise((resolve) => setImmediate(resolve));
  bridge.handleNotification('mcp.oauth.failed', {
    sessionId: 'mcp-sess-fail-1',
    serverId: 's1',
    code: 'mcp_oauth_denied',
    message: 'mcp_oauth_denied',
  });
  await assert.rejects(failedPromise, /mcp_oauth_denied/);

  const exitPromise = bridge.startMcpOAuth('s1');
  await new Promise((resolve) => setImmediate(resolve));
  bridge.handleUnexpectedExit();
  await assert.rejects(exitPromise, /peer_core_exited_unexpectedly/);
});
