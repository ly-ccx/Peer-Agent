import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { cpSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

test('postinstall skips downloads only for a native workspace checkout unless forced', (t) => {
  const root = mkdtempSync(join(tmpdir(), 'native-cli-checkout-'));
  t.after(() => rmSync(root, { force: true, recursive: true }));
  const pkg = join(root, 'packages', 'npm-cli');
  mkdirSync(pkg, { recursive: true });
  for (const name of ['scripts', 'lib', 'package.json']) {
    cpSync(new URL('../' + name, import.meta.url), join(pkg, name), { recursive: true });
  }
  const env = {
    ...process.env,
    PEER_AGENT_HOME: root,
    HOME: root,
    PEER_AGENT_RELEASE_URL: 'file:///invalid-local-fixture',
    PEER_AGENT_FORCE_DOWNLOAD: '0',
  };
  const install = () =>
    spawnSync(process.execPath, [join(pkg, 'scripts', 'postinstall.mjs')], {
      cwd: pkg,
      env,
      encoding: 'utf8',
    });
  const manifest = join(root, 'crates', 'peer-cli', 'Cargo.toml');
  mkdirSync(join(root, 'crates', 'peer-cli'), { recursive: true });
  writeFileSync(manifest, '[package]');
  assert.equal(install().status, 1);
  writeFileSync(join(root, 'pnpm-workspace.yaml'), 'packages: []');
  const checkout = install();
  assert.equal(checkout.status, 0, checkout.stderr);
  assert.match(checkout.stdout, /monorepo install detected/);
  env.PEER_AGENT_FORCE_DOWNLOAD = '1';
  assert.equal(install().status, 1);
  env.PEER_AGENT_FORCE_DOWNLOAD = '0';
  rmSync(manifest);
  assert.equal(install().status, 1);
});
