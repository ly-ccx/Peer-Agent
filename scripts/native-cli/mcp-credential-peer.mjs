// Test-only interoperability peer. This is never launched by peer-native.
// Self-contained v2 MCP credential & Vault-fixture wire peer (zero JS store imports).
import { spawnSync } from 'node:child_process';
import { createHash, randomUUID } from 'node:crypto';
import { existsSync, mkdirSync, readFileSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';

const [home, executable, kind = 'stdio_env', action = 'put', issuer] = process.argv.slice(2);
if (!home || !existsSync(join(home, '.native-cli-fixture'))) throw new Error('owned fixture required');

const homePath = resolve(home);
const helperPath = resolve(executable);
const credFile = join(homePath, 'mcp-credentials.json');
const credRef = 'mcp-cred:fixture';

function callHelper(request) {
  const res = spawnSync(helperPath, [], {
    input: `${JSON.stringify({ version: 1, ...request })}\n`,
    encoding: 'utf8',
    env: { ...process.env, PEER_AGENT_HOME: homePath },
    timeout: 15_000,
  });
  if (res.error) throw res.error;
  const line = String(res.stdout || '').trim().split(/\r?\n/).filter(Boolean).pop();
  if (!line) throw new Error(`helper returned empty output (exit ${res.status}): ${res.stderr}`);
  const parsed = JSON.parse(line);
  if (!parsed.ok) throw new Error(parsed.error || parsed.code || 'helper_error');
  return parsed;
}

function withLock(fn) {
  const lockDir = `${credFile}.lock`;
  const deadline = Date.now() + 5_000;
  while (true) {
    try {
      mkdirSync(lockDir, { mode: 0o700 });
      break;
    } catch (err) {
      if (err?.code !== 'EEXIST' || Date.now() > deadline) throw err;
      Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 10);
    }
  }
  try {
    return fn();
  } finally {
    try { rmSync(lockDir, { recursive: true, force: true }); } catch { /* ignore */ }
  }
}

function readDoc() {
  if (!existsSync(credFile)) return { version: 2, credentials: [] };
  const parsed = JSON.parse(readFileSync(credFile, 'utf8'));
  return { version: 2, credentials: Array.isArray(parsed.credentials) ? parsed.credentials : [] };
}

function writeDocAtomic(doc) {
  const tmp = `${credFile}.${process.pid}.${randomUUID()}.tmp`;
  writeFileSync(tmp, `${JSON.stringify(doc, null, 2)}\n`, { mode: 0o600 });
  renameSync(tmp, credFile);
}

function redactEntry(entry) {
  const { vaultKey: _vk, secret: _s, ...safe } = entry;
  if (safe.oauth && typeof safe.oauth === 'object') {
    const allowed = [
      'authorizationServerUrl',
      'clientId',
      'clientSecretConfigured',
      'scopes',
      'redirectUrl',
      'tokenStatus',
      'expiresAt',
    ];
    safe.oauth = Object.fromEntries(
      Object.entries(safe.oauth).filter(([k]) => allowed.includes(k)),
    );
  }
  return safe;
}

function readEntry() {
  const doc = readDoc();
  const entry = doc.credentials.find((c) => c.id === 'fixture' || c.credentialRef === credRef);
  if (!entry) throw new Error('mcp_credential_missing');
  return entry;
}

function readOAuthPayload(entry) {
  if (entry.oauth?.tokenStatus === 'recovery_required') throw new Error('mcp_oauth_recovery_required');
  const got = callHelper({ action: 'get', key: entry.vaultKey });
  const rawSecret = got.data?.secret ?? got.secret;
  if (typeof rawSecret !== 'string' || !rawSecret) throw new Error('mcp_credential_missing');
  const payload = JSON.parse(rawSecret);
  if ('refreshState' in payload) throw new Error('mcp_oauth_recovery_required');
  return { entry, oauth: payload.oauth || payload };
}

const legacy = action.startsWith('legacy');
const oauth = {
  ...(issuer && !legacy ? { nativeIssuer: issuer, scopes: ['mcp.read'] } : {}),
  redirectUrl: 'http://127.0.0.1:0/mcp/oauth/callback',
  clientId: action === 'dcr' ? '' : 'fixture',
  tokens: {
    access_token: 'fixture-sensitive-secret',
    refresh_token: 'fixture-refresh-secret',
    expires_at: action === 'expired' || legacy ? 1 : 4102444800000,
    ...(action === 'unscoped' ? {} : { scope: 'mcp.read' }),
  },
};
if (legacy) {
  oauth.scopes = ['requested.write'];
  oauth.tokens.scope = 'mcp.read';
  oauth.discoveryState = {
    authorizationServerUrl: issuer,
    authorizationServerMetadata: {
      issuer,
      token_endpoint: 'http://127.0.0.1:1/never-trust-this-cache',
    },
    future: { keep: true },
  };
  if (action === 'legacy-conflict') oauth.nativeIssuer = `${issuer}/different`;
  if (action === 'legacy-invalid') oauth.discoveryState.authorizationServerMetadata.issuer = null;
}

let item;
if (action.startsWith('read')) {
  const entry = readEntry();
  item = redactEntry(entry);
  if (action === 'read-legacy') {
    const { oauth: loaded } = readOAuthPayload(entry);
    if (
      loaded.tokens?.scope !== 'mcp.read'
      || (loaded.scopes || []).join(' ') !== 'requested.write'
      || !loaded.discoveryState?.future?.keep
      || !(loaded.tokens?.expires_at > Date.now())
    ) {
      throw new Error('legacy grant/cache or expiry did not survive native refresh');
    }
  } else if (action === 'read' && kind === 'oauth2') {
    const { oauth: loaded } = readOAuthPayload(entry);
    if (
      loaded.tokens?.access_token !== 'oauth-refreshed-secret'
      || loaded.tokens?.refresh_token !== 'oauth-new-refresh-secret'
      || !(loaded.tokens?.expires_at > Date.now())
      || !loaded.clientInformation?.client_id
    ) {
      throw new Error('native OAuth payload did not survive production Desktop reader');
    }
  }
} else {
  const now = new Date().toISOString();
  const digest = createHash('sha256').update(credRef).digest('hex');
  const vaultKey = `mcp/${digest}/${randomUUID()}`;
  const secretPayload = kind === 'oauth2'
    ? JSON.stringify({
        version: 1,
        credentialRef: credRef,
        kind: 'oauth2',
        oauth: {
          ...oauth,
          scopes: Array.isArray(oauth.scopes) ? oauth.scopes : [],
          ...(oauth.clientId ? { clientInformation: { client_id: oauth.clientId } } : {}),
        },
      })
    : JSON.stringify({
        version: 1,
        credentialRef: credRef,
        kind,
        secret: 'fixture-sensitive-secret',
      });
  callHelper({ action: 'set', key: vaultKey, secret: secretPayload });
  const entry = {
    id: 'fixture',
    credentialRef: credRef,
    label: 'Fixture',
    kind,
    target: kind === 'stdio_env' ? 'env' : 'header',
    ...(kind === 'stdio_env' ? { envName: 'MCP_SECRET' } : {}),
    ...(kind === 'http_header' || kind === 'http_bearer' ? { headerName: 'X-Fixture-Token' } : {}),
    vaultKey,
    storage: 'vault',
    lastFour: 'cret',
    createdAt: now,
    updatedAt: now,
    ...(kind === 'oauth2'
      ? {
          oauth: {
            ...(oauth.authorizationServerUrl ? { authorizationServerUrl: oauth.authorizationServerUrl } : {}),
            ...(oauth.clientId ? { clientId: oauth.clientId } : {}),
            scopes: Array.isArray(oauth.scopes) ? oauth.scopes : [],
            redirectUrl: oauth.redirectUrl,
            tokenStatus: 'available',
            expiresAt: new Date(oauth.tokens.expires_at).toISOString(),
          },
        }
      : {}),
  };
  withLock(() => {
    const doc = readDoc();
    doc.credentials = doc.credentials.filter((c) => c.id !== 'fixture' && c.credentialRef !== credRef);
    doc.credentials.push(entry);
    writeDocAtomic(doc);
  });
  item = redactEntry(entry);
}

process.stdout.write(JSON.stringify(item));
