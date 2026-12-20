// Isolated interoperability peer, never part of the native product process tree.
// Exercises cross-process lock fencing & stale-slot detection against peer-native
// without importing retired Desktop JS MCP or legacy JS credential helper packages.
import { spawnSync } from 'node:child_process';
import { createHash, randomUUID } from 'node:crypto';
import { existsSync, mkdirSync, readFileSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import { once } from 'node:events';
import { join, resolve } from 'node:path';
import { createInterface } from 'node:readline';

const [home, executable, url] = process.argv.slice(2);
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

function readDoc() {
  const parsed = JSON.parse(readFileSync(credFile, 'utf8'));
  return { version: 2, credentials: Array.isArray(parsed.credentials) ? parsed.credentials : [] };
}

function readFixtureEntry() {
  const doc = readDoc();
  const entry = doc.credentials.find((c) => c.id === 'fixture' || c.credentialRef === credRef);
  if (!entry) throw new Error('mcp_credential_missing');
  return entry;
}

function writeDocAtomic(doc) {
  const tmp = `${credFile}.${process.pid}.${randomUUID()}.tmp`;
  writeFileSync(tmp, `${JSON.stringify(doc, null, 2)}\n`, { mode: 0o600 });
  renameSync(tmp, credFile);
}

// Snapshot the cached credential revision BEFORE signalling ready, matching the
// stale-cache race condition under test.
const cachedEntry = readFixtureEntry();
const cachedVaultKey = cachedEntry.vaultKey;
const cachedRaw = callHelper({ action: 'get', key: cachedVaultKey });
const cachedPayload = JSON.parse(cachedRaw.data?.secret ?? cachedRaw.secret);
const cachedOAuth = cachedPayload.oauth || cachedPayload;

const input = createInterface({ input: process.stdin });
const command = once(input, 'line');
process.stdout.write('ready\n');
await command;
input.close();

async function discoverTokenEndpoint(serverUrl, issuerHint) {
  const origin = new URL(serverUrl).origin;
  const candidates = [];
  if (issuerHint) {
    const clean = issuerHint.replace(/\/+$/, '');
    candidates.push(`${clean}/.well-known/oauth-authorization-server`);
    try {
      const parsed = new URL(clean);
      if (parsed.pathname && parsed.pathname !== '/') {
        candidates.push(`${parsed.origin}/.well-known/oauth-authorization-server${parsed.pathname}`);
      }
    } catch { /* ignore */ }
  }
  candidates.push(`${origin}/.well-known/oauth-authorization-server`);
  for (const endpoint of candidates) {
    try {
      const resp = await fetch(endpoint);
      if (resp.ok) {
        const meta = await resp.json();
        if (typeof meta?.token_endpoint === 'string' && meta.token_endpoint) {
          return meta.token_endpoint;
        }
      }
    } catch { /* try next */ }
  }
  throw new Error('mcp_oauth_discovery_failed');
}

const lockDir = `${credFile}.lock`;
try {
  // Acquire the shared mcp-credentials.json.lock directory before remote refresh.
  const deadline = Date.now() + 2_000;
  while (true) {
    try {
      mkdirSync(lockDir, { mode: 0o700 });
      writeFileSync(
        join(lockDir, 'owner.json'),
        JSON.stringify({ pid: process.pid, nonce: randomUUID(), createdAt: Date.now() }),
        { mode: 0o600 },
      );
      break;
    } catch (err) {
      if (err?.code !== 'EEXIST' || Date.now() > deadline) throw new Error('mcp_store_lock_busy');
      await new Promise((r) => setTimeout(r, 15));
    }
  }
  try {
    // Re-read under lock: if another process rotated vaultKey, fence immediately!
    const current = readFixtureEntry();
    if (current.vaultKey !== cachedVaultKey || current.oauth?.tokenStatus === 'recovery_required') {
      throw new Error('mcp_credential_changed');
    }
    const tokenEndpoint = await discoverTokenEndpoint(url, cachedOAuth.nativeIssuer);
    const body = new URLSearchParams({
      grant_type: 'refresh_token',
      refresh_token: cachedOAuth.tokens.refresh_token,
      ...(cachedOAuth.clientId ? { client_id: cachedOAuth.clientId } : {}),
    });
    const resp = await fetch(tokenEndpoint, {
      method: 'POST',
      headers: { 'content-type': 'application/x-www-form-urlencoded' },
      body: body.toString(),
    });
    if (!resp.ok) throw new Error('mcp_oauth_refresh_rejected');
    const tokenJson = await resp.json();
    const nextTokens = {
      ...cachedOAuth.tokens,
      access_token: tokenJson.access_token,
      refresh_token: tokenJson.refresh_token || cachedOAuth.tokens.refresh_token,
      expires_at: Date.now() + (Number(tokenJson.expires_in) || 3600) * 1000,
    };
    const nextVaultKey = `mcp/${createHash('sha256').update(credRef).digest('hex')}/${randomUUID()}`;
    const nextPayload = {
      version: 1,
      credentialRef: credRef,
      kind: 'oauth2',
      oauth: {
        ...cachedOAuth,
        tokens: nextTokens,
      },
    };
    callHelper({ action: 'set', key: nextVaultKey, secret: JSON.stringify(nextPayload) });
    const doc = readDoc();
    const idx = doc.credentials.findIndex((c) => c.id === 'fixture' || c.credentialRef === credRef);
    const now = new Date().toISOString();
    doc.credentials[idx] = {
      ...doc.credentials[idx],
      vaultKey: nextVaultKey,
      updatedAt: now,
      oauth: {
        ...(doc.credentials[idx].oauth || {}),
        tokenStatus: 'available',
        expiresAt: new Date(nextTokens.expires_at).toISOString(),
      },
    };
    writeDocAtomic(doc);
    try { callHelper({ action: 'delete', key: cachedVaultKey }); } catch { /* best-effort */ }
    process.stdout.write(`${JSON.stringify({ ok: true, status: 'authorized' })}\n`);
  } finally {
    try { rmSync(lockDir, { recursive: true, force: true }); } catch { /* ignore */ }
  }
} catch (error) {
  const message = error instanceof Error ? error.message : String(error);
  process.stderr.write(`${/^mcp_[a-z_]+$/.test(message) ? message : 'unexpected_cohost_failure'}\n`);
  process.exitCode = 1;
}
