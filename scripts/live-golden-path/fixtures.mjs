import { mkdir, readFile, symlink, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { registerRuntime } from './core.mjs';

const script = fileURLToPath(new URL('fixture-engine.mjs', import.meta.url));
const quote = value => "'" + value.replaceAll("'", "'\\''") + "'";
export const fixtureRuntimes = [
  { engine: 'acp', kind: 'acp', manifestId: 'opencode' },
  { engine: 'codex', kind: 'codex', manifestId: 'codex' },
  { engine: 'claude', kind: 'claude_code', manifestId: 'claude_code' },
  { engine: 'acp-text', kind: 'acp', manifestId: 'opencode' },
];

export async function installFixtures(box) {
  const directory = join(box.home, '.local', 'bin');
  const trace = join(box.path, 'engine-observations.jsonl');
  await mkdir(join(box.home, '.claude'), { recursive: true, mode: 0o700 });
  await mkdir(directory, { recursive: true });
  const node = join(directory, 'gate-node');
  await symlink(process.execPath, node);
  await writeFile(trace, '');
  return {
    runtimes: await Promise.all(fixtureRuntimes.map(async ({ engine, kind, manifestId }) => {
      const instanceId = 'gate-' + engine;
      const binaryPath = join(directory, instanceId);
      await writeFile(binaryPath, '#!/bin/sh\nexec ' + [node, script, engine, trace].map(quote).join(' ') + ' "$@"\n', { mode: 0o700 });
      const base = engine === 'acp-text' ? 'acp' : engine;
      return { kind, instanceId, manifestId, binaryPath, model: `gate-${base}-model`, effort: 'high', engine };
    })),
    observations: async () => (await readFile(trace, 'utf8')).trim().split('\n').filter(Boolean).map(line => JSON.parse(line)),
  };
}

export function probeFixture(core, { instanceId, manifestId, binaryPath }) {
  return registerRuntime(core, { instanceId, manifestId, binaryPath });
}

export function binding({ kind, instanceId, manifestId, model, effort }) {
  return { kind, instanceId, model, effort, ...(kind === 'acp' ? { acpProductId: manifestId } : {}) };
}
