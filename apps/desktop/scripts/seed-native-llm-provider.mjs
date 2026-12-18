// Test-only fixture helper: seeds LLM provider configs through the real Rust
// `peer-native core --stdio` RPC seam + isolated `vault-fixture`, with zero
// dependency on retired TS stores or `@peer-agent/credential-helper`.
import { spawn } from 'node:child_process';
import { existsSync } from 'node:fs';
import path from 'node:path';
import { createInterface } from 'node:readline';

export async function seedNativeLlmProviders({ coreBinary, vaultBinary, dataHome, providers }) {
  const corePath = path.resolve(coreBinary);
  const vaultPath = path.resolve(vaultBinary);
  const homePath = path.resolve(dataHome);
  if (!existsSync(corePath)) throw new Error(`Missing peer-native binary: ${corePath}`);
  if (!existsSync(vaultPath)) throw new Error(`Missing vault fixture binary: ${vaultPath}`);

  const env = {
    ...process.env,
    PEER_AGENT_HOME: homePath,
    PEER_CREDENTIAL_HELPER_PATH: vaultPath,
    NO_PROXY: '127.0.0.1,localhost',
    no_proxy: '127.0.0.1,localhost',
  };
  const child = spawn(corePath, ['core', '--stdio'], {
    env,
    stdio: ['pipe', 'pipe', 'pipe'],
  });
  let stderr = '';
  child.stderr.on('data', (chunk) => { stderr += chunk; });

  const pending = new Map();
  let nextId = 1;
  const rl = createInterface({ input: child.stdout });
  rl.on('line', (line) => {
    const trimmed = line.trim();
    if (!trimmed) return;
    let msg;
    try { msg = JSON.parse(trimmed); } catch { return; }
    if (msg && msg.id !== undefined && pending.has(msg.id)) {
      const { resolve, reject } = pending.get(msg.id);
      pending.delete(msg.id);
      if (msg.error) {
        reject(new Error(`JSON-RPC error (${msg.error.code}): ${msg.error.message}`));
      } else {
        resolve(msg.result);
      }
    }
  });

  function call(method, params = {}) {
    const id = nextId++;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        pending.delete(id);
        reject(new Error(`seedNativeLlmProviders timed out on ${method}: ${stderr}`));
      }, 30_000);
      pending.set(id, {
        resolve: (v) => { clearTimeout(timer); resolve(v); },
        reject: (e) => { clearTimeout(timer); reject(e); },
      });
      child.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', id, method, params })}\n`);
    });
  }

  try {
    await call('core.initialize', {
      protocolVersion: 1,
      client: { name: 'seed-native-llm-provider', version: '0.1.0-rc.55' },
    });
    for (const provider of providers) {
      await call('classic.llm.providers.add', provider);
    }
    const listed = await call('classic.llm.providers.list', {});
    await call('core.shutdown', {});
    child.stdin.end();
    const exitCode = await new Promise((resolve) => child.on('close', resolve));
    if (exitCode !== 0) {
      throw new Error(`seedNativeLlmProviders peer-native exited ${exitCode}: ${stderr}`);
    }
    return Array.isArray(listed) ? listed : [];
  } finally {
    rl.close();
    try { child.kill('SIGKILL'); } catch { /* already exited */ }
  }
}
