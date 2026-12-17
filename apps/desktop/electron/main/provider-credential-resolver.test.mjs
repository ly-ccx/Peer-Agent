import assert from 'node:assert/strict';
import { describe, it } from 'node:test';

import {
  createProviderCredentialError,
  getProviderCredentialErrorCode,
  getProviderCredentialErrorMessage,
  refreshExpiredOAuthProviders,
  resolveProviderCredential,
} from './provider-credential-resolver.mjs';

describe('provider credential resolver', () => {

  it('resolves ChatGPT subscription OAuth tokens and refreshes through the shared credential seam', async () => {
    const refreshedTokens = {
      access: 'fresh-access',
      refresh: 'fresh-refresh',
      expires: Date.now() + 3_600_000,
      accountId: 'acct-2',
    };
    const setCalls = [];

    const credential = await resolveProviderCredential({
      provider: { id: 'p1', authMethod: 'oauth_chatgpt' },
      llmConfigStore: {
        getCredential: () => ({
          tokens: {
            access: 'old-access',
            refresh: 'old-refresh',
            expires: Date.now() - 1,
            accountId: 'acct-1',
          },
        }),
        refreshOAuthTokens: async (id, tokens, refresh) => {
          const result = await refresh(tokens);
          if (result.refreshed) setCalls.push([id, result.tokens]);
          return result;
        },
        setOAuthTokens: () => { throw new Error('automatic refresh must use its transaction'); },
      },
      ensureFreshChatGptTokens: async () => ({ tokens: refreshedTokens, refreshed: true }),
    });

    assert.deepEqual(credential, {
      authMethod: 'oauth_chatgpt',
      apiKey: 'fresh-access',
      accountId: 'acct-2',
    });
    assert.deepEqual(setCalls, [['p1', refreshedTokens]]);
  });

  it('maps missing OAuth login to a stable credential error code', async () => {
    await assert.rejects(
      () => resolveProviderCredential({
        provider: { id: 'p1', authMethod: 'oauth_chatgpt' },
        llmConfigStore: { getCredential: () => ({ tokens: null }) },
        ensureFreshChatGptTokens: async () => {
          throw new Error('should not refresh without tokens');
        },
      }),
      (error) => {
        assert.equal(getProviderCredentialErrorCode(error), 'oauth_not_logged_in');
        return true;
      },
    );
  });
  it('虚拟记录用 credentialId 回退取/写 OAuth token（复合 id 在存储里不存在）', async () => {
    const refreshedTokens = {
      access: 'fresh-access',
      refresh: 'fresh-refresh',
      expires: Date.now() + 3_600_000,
      accountId: 'acct-2',
    };
    const getCalls = [];
    const setCalls = [];

    const credential = await resolveProviderCredential({
      // 展开出的订阅虚拟记录：id 是复合 id，credentialId 指向原始记录 id。
      provider: { id: 'chatgpt-1::gpt-5.4', credentialId: 'chatgpt-1', authMethod: 'oauth_chatgpt', model: 'gpt-5.4' },
      llmConfigStore: {
        getCredential: (id) => {
          getCalls.push(id);
          return {
            tokens: { access: 'old', refresh: 'old-r', expires: Date.now() - 1, accountId: 'acct-1' },
          };
        },
        refreshOAuthTokens: async (id, tokens, refresh) => {
          const result = await refresh(tokens);
          if (result.refreshed) setCalls.push([id, result.tokens]);
          return result;
        },
        setOAuthTokens: () => { throw new Error('automatic refresh must use its transaction'); },
      },
      ensureFreshChatGptTokens: async () => ({ tokens: refreshedTokens, refreshed: true }),
    });

    assert.equal(credential.apiKey, 'fresh-access');
    // 取 token 与回写都必须用 credentialId（原始记录 id），而非复合 id。
    assert.deepEqual(getCalls, ['chatgpt-1']);
    assert.deepEqual(setCalls, [['chatgpt-1', refreshedTokens]]);
  });

  it('resolves and persists refreshed Grok subscription tokens', async () => {
    const refreshedTokens = {
      access: 'grok-fresh',
      refresh: 'grok-refresh',
      expires: Date.now() + 3_600_000,
    };
    const setCalls = [];
    const credential = await resolveProviderCredential({
      provider: { id: 'grok-1', authMethod: 'oauth_grok', model: 'grok-4.5' },
      llmConfigStore: {
        getCredential: () => ({
          tokens: { access: 'grok-old', refresh: 'grok-refresh', expires: 0 },
        }),
        refreshOAuthTokens: async (id, tokens, refresh) => {
          const result = await refresh(tokens);
          if (result.refreshed) setCalls.push([id, result.tokens]);
          return result;
        },
        setOAuthTokens: () => { throw new Error('automatic refresh must use its transaction'); },
      },
      ensureFreshGrokAccessTokens: async () => ({ tokens: refreshedTokens, refreshed: true }),
    });

    assert.equal(credential.authMethod, 'oauth_grok');
    assert.equal(credential.apiKey, 'grok-fresh');
    assert.equal(credential.accountId, null);
    assert.deepEqual(setCalls, [['grok-1', refreshedTokens]]);
  });
});

describe('refreshExpiredOAuthProviders (settings list silent refresh)', () => {
  it('refreshes expired OAuth providers and dedupes shared credentialId', async () => {
    const resolveCalls = [];
    const result = await refreshExpiredOAuthProviders({
      llmConfigStore: {
        listProviders: () => ([
          { id: 'api-1', authMethod: 'api_key', oauthStatus: { status: 'disconnected' } },
          { id: 'grok-1', authMethod: 'oauth_grok', oauthStatus: { status: 'expired' } },
          {
            id: 'chatgpt-1::gpt-5.4',
            credentialId: 'chatgpt-1',
            authMethod: 'oauth_chatgpt',
            oauthStatus: { status: 'expired' },
          },
          {
            id: 'chatgpt-1::gpt-5.3',
            credentialId: 'chatgpt-1',
            authMethod: 'oauth_chatgpt',
            oauthStatus: { status: 'expired' },
          },
        ]),
      },
      resolveCredential: async ({ provider }) => {
        resolveCalls.push(provider.id);
        return { authMethod: provider.authMethod, apiKey: 'fresh', accountId: null };
      },
    });

    assert.deepEqual(result, { attempted: 2, refreshed: 2 });
    // grok once + chatgpt once (shared credentialId)，不碰 api_key / connected
    assert.deepEqual(resolveCalls.sort(), ['chatgpt-1::gpt-5.4', 'grok-1'].sort());
  });

  it('swallows per-provider refresh failures so settings list can still load', async () => {
    const result = await refreshExpiredOAuthProviders({
      llmConfigStore: {
        listProviders: () => ([
          { id: 'grok-1', authMethod: 'oauth_grok', oauthStatus: { status: 'expired' } },
          { id: 'chatgpt-1', authMethod: 'oauth_chatgpt', oauthStatus: { status: 'expired' } },
        ]),
      },
      resolveCredential: async ({ provider }) => {
        if (provider.id === 'grok-1') {
          throw Object.assign(new Error('refresh failed'), { code: 'oauth_token_refresh_failed' });
        }
        return { authMethod: provider.authMethod, apiKey: 'fresh', accountId: null };
      },
    });

    assert.deepEqual(result, { attempted: 2, refreshed: 1 });
  });

  it('no-ops when there is no expired OAuth provider', async () => {
    let resolveCalled = false;
    const result = await refreshExpiredOAuthProviders({
      llmConfigStore: {
        listProviders: () => ([
          { id: 'grok-1', authMethod: 'oauth_grok', oauthStatus: { status: 'connected' } },
          { id: 'api-1', authMethod: 'api_key' },
        ]),
      },
      resolveCredential: async () => {
        resolveCalled = true;
        return { authMethod: 'oauth_grok', apiKey: 'x', accountId: null };
      },
    });

    assert.deepEqual(result, { attempted: 0, refreshed: 0 });
    assert.equal(resolveCalled, false);
  });

  it('dedupes multi-model OAuth groups by groupId and does not broadcast when status remains expired', async () => {
    const refreshCalls = [];
    const expiredAt = Date.now() - 60_000;
    let status = 'expired';
    const llmConfigStore = {
      listProviders: () => ([
        { id: 'grok-m1', groupId: 'grok-group', authMethod: 'oauth_grok', oauthStatus: { status } },
        { id: 'grok-m2', groupId: 'grok-group', authMethod: 'oauth_grok', oauthStatus: { status } },
      ]),
      getCredential: () => ({
        tokens: { access: 'already-fresh-in-vault', refresh: 'r1', expires: Date.now() + 3_600_000, scope: 'api:access' },
      }),
      refreshOAuthTokens: async (id, tokens) => {
        refreshCalls.push(id);
        // Simulate metadata hint write failing or lagging so listProviders() still reports 'expired'.
        return { tokens, refreshed: false };
      },
    };

    const stuck = await refreshExpiredOAuthProviders({ llmConfigStore });
    assert.deepEqual(refreshCalls, ['grok-m1']);
    assert.deepEqual(stuck, { attempted: 1, refreshed: 0 });

    // Once metadata hints catch up so listProviders() reports 'connected', notify once.
    refreshCalls.length = 0;
    const syncedStore = {
      ...llmConfigStore,
      refreshOAuthTokens: async (id, tokens) => {
        refreshCalls.push(id);
        status = 'connected';
        return { tokens: { ...tokens, expires: Math.max(expiredAt, Date.now() + 3_600_000) }, refreshed: false };
      },
    };
    const synced = await refreshExpiredOAuthProviders({ llmConfigStore: syncedStore });
    assert.deepEqual(refreshCalls, ['grok-m1']);
    assert.deepEqual(synced, { attempted: 1, refreshed: 1 });
  });

  it('getProviderCredentialErrorMessage prefers readable message over bare code for chat bubbles', () => {
    const readable = createProviderCredentialError('unsupported_auth_method');
    assert.equal(getProviderCredentialErrorCode(readable), 'unsupported_auth_method');
    assert.notEqual(getProviderCredentialErrorMessage(readable), 'unsupported_auth_method');
    assert.match(getProviderCredentialErrorMessage(readable), /retired|available model/i);

    // If only a bare code-like message is present, still expand via the message map.
    const bare = Object.assign(new Error('unsupported_auth_method'), {
      code: 'unsupported_auth_method',
    });
    assert.notEqual(getProviderCredentialErrorMessage(bare), 'unsupported_auth_method');
    assert.match(getProviderCredentialErrorMessage(bare), /retired|available model/i);
  });

  it('backs off per channel on credential_oauth_refresh_pending and resets immediately when provider state changes', async () => {
    let clock = 1_700_000_000_000;
    let status = 'expired';
    let oauthExpires = 1000;
    const calls = [];
    const llmConfigStore = {
      listProviders: () => ([
        { id: 'grok-1', groupId: 'grok', authMethod: 'oauth_grok', oauthExpires, oauthStatus: { status } },
      ]),
    };
    const resolveCredential = async ({ provider }) => {
      calls.push(provider.id);
      throw createProviderCredentialError(
        'oauth_token_refresh_failed',
        Object.assign(new Error('credential_oauth_refresh_pending'), { code: 'credential_oauth_refresh_pending' }),
      );
    };

    const first = await refreshExpiredOAuthProviders({
      llmConfigStore,
      resolveCredential,
      now: () => clock,
      failureCooldownMs: 60_000,
      pendingCooldownMs: 300_000,
    });
    assert.deepEqual(first, { attempted: 1, refreshed: 0 });
    assert.equal(calls.length, 1);

    // Repeated llm:list calls within pending cooldown must skip without re-acquiring credential lock.
    clock += 120_000;
    const skipped = await refreshExpiredOAuthProviders({
      llmConfigStore,
      resolveCredential,
      now: () => clock,
      failureCooldownMs: 60_000,
      pendingCooldownMs: 300_000,
    });
    assert.deepEqual(skipped, { attempted: 0, refreshed: 0 });
    assert.equal(calls.length, 1);

    // Reconnecting (updating oauthExpires) invalidates the cooldown immediately.
    oauthExpires = 2000;
    const retried = await refreshExpiredOAuthProviders({
      llmConfigStore,
      resolveCredential: async ({ provider }) => {
        calls.push(`${provider.id}:reconnected`);
        status = 'connected';
        return { authMethod: 'oauth_grok', apiKey: 'fresh', accountId: null };
      },
      now: () => clock,
      failureCooldownMs: 60_000,
      pendingCooldownMs: 300_000,
    });
    assert.deepEqual(retried, { attempted: 1, refreshed: 1 });
    assert.deepEqual(calls, ['grok-1', 'grok-1:reconnected']);
  });

  it('applies failure cooldown to transient refresh failures and retries after cooldown expires', async () => {
    let clock = 1_700_000_000_000;
    let attempts = 0;
    const llmConfigStore = {
      listProviders: () => ([
        { id: 'grok-1', groupId: 'grok', authMethod: 'oauth_grok', oauthExpires: 1000, oauthStatus: { status: 'expired' } },
      ]),
    };
    const resolveCredential = async () => {
      attempts += 1;
      throw createProviderCredentialError('oauth_token_refresh_failed', new Error('network_error'));
    };

    await refreshExpiredOAuthProviders({ llmConfigStore, resolveCredential, now: () => clock, failureCooldownMs: 60_000 });
    assert.equal(attempts, 1);

    clock += 30_000;
    const duringCooldown = await refreshExpiredOAuthProviders({
      llmConfigStore,
      resolveCredential,
      now: () => clock,
      failureCooldownMs: 60_000,
    });
    assert.deepEqual(duringCooldown, { attempted: 0, refreshed: 0 });
    assert.equal(attempts, 1);

    clock += 30_000;
    const afterCooldown = await refreshExpiredOAuthProviders({
      llmConfigStore,
      resolveCredential,
      now: () => clock,
      failureCooldownMs: 60_000,
    });
    assert.deepEqual(afterCooldown, { attempted: 1, refreshed: 0 });
    assert.equal(attempts, 2);
  });
});
