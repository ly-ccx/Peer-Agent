import assert from 'node:assert/strict';
import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join } from 'node:path';
import test from 'node:test';

const repo = new URL('../../../../../../', import.meta.url);
const roots = ['apps/desktop/renderer', 'packages/i18n/src', 'packages/runtime-manifest'];
const forbidden = new RegExp(`${'Peer'} ${'内置'}|${'Peer'} Built-?in|built-in ${'Peer'}`, 'i');

function files(relative: string): string[] {
  const absolute = join(repo.pathname, relative);
  return readdirSync(absolute).flatMap(name => {
    const path = join(absolute, name);
    if (name === 'node_modules' || name === 'dist') return [];
    return statSync(path).isDirectory() ? files(join(relative, name)) : [path];
  });
}

test('user-facing copy says Peer Core while runtime ids stay peer and builtin', () => {
  const hits = roots.flatMap(files).flatMap(path => {
    if (!/\.(ts|tsx|json|mjs|css|md)$/.test(path)) return [];
    const text = readFileSync(path, 'utf8');
    return forbidden.test(text) ? [path] : [];
  });
  assert.deepEqual(hits, []);
  const manifest = JSON.parse(readFileSync(join(repo.pathname, 'packages/runtime-manifest/manifests/peer.json'), 'utf8'));
  assert.equal(manifest.id, 'peer');
  assert.equal(manifest.category, 'builtin');
  assert.equal(manifest.authModes[0].id, 'builtin_provider');
  assert.equal(manifest.displayName, 'Peer Core');
  const display = readFileSync(join(repo.pathname, 'apps/desktop/renderer/src/settings/runtimeDirectoryState.ts'), 'utf8');
  assert.match(display, /category === 'builtin'/);
  assert.match(display, /'Peer Core'/);
  assert.doesNotMatch(display, forbidden);
});
