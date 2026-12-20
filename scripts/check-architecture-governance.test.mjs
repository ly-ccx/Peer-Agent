import test from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { readFileSync } from 'node:fs';

const governanceScript = new URL('./check-architecture-governance.mjs', import.meta.url);

test('architecture governance gate passes for pure-Rust NSH desktop scope', () => {
  const result = spawnSync(process.execPath, [governanceScript.pathname, 'desktop-main'], {
    cwd: new URL('..', import.meta.url),
    encoding: 'utf8',
  });

  assert.equal(result.status, 0, result.stderr || result.stdout);
  assert.match(result.stdout, /Architecture governance check passed\./);
});

test('architecture governance gate passes full repository audit and locks 4 anti-backflow rules', () => {
  const result = spawnSync(process.execPath, [governanceScript.pathname, 'all'], {
    cwd: new URL('..', import.meta.url),
    encoding: 'utf8',
  });

  assert.equal(result.status, 0, result.stderr || result.stdout);
  assert.match(result.stdout, /Architecture governance check passed\./);

  const source = readFileSync(governanceScript, 'utf8');
  for (const ruleToken of [
    'apps/desktop',
    'playwright-core',
    'rquickjs',
    'allow-unsigned-executable-memory',
  ]) {
    assert.ok(source.includes(ruleToken), `governance script missing permanent anti-backflow rule: ${ruleToken}`);
  }
});
