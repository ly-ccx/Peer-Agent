import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { IDLE_RELEASE_MINUTES, loadManifestCatalog, validateManifest } from './index.ts';

test('the declarative catalog is closed, coherent, and embedded in Rust', () => {
  const manifests = loadManifestCatalog();
  assert.deepEqual(manifests.map(({ id }) => id), [
    'claude_code', 'codex', 'cursor_agent', 'custom_acp', 'gemini_cli', 'kimi_cli',
    'kiro', 'opencode', 'peer', 'pi', 'qwen_code',
  ]);
  assert.equal(new Set(manifests.map(({ id }) => id)).size, manifests.length);
  const rust = readFileSync(new URL('../../../crates/peer-runtime/src/manifest/mod.rs', import.meta.url), 'utf8');
  const registrations = rust.match(/const MANIFESTS:[^=]*= manifests!\(([\s\S]*?)\);/)?.[1] ?? '';
  assert.deepEqual(Array.from(registrations.matchAll(/"([a-z_]+)"/g), match => match[1]).sort(),
    manifests.map(({ id }) => id));
  const protocol = readFileSync(new URL('../../../crates/peer-protocol/src/runtime_manifest.rs', import.meta.url), 'utf8');
  assert.match(protocol, new RegExp(`pub const IDLE_RELEASE_MINUTES: u32 = ${IDLE_RELEASE_MINUTES};`));
  for (const manifest of manifests) {
    assert.ok(!/--(?:dangerously|yolo|no-sandbox|skip-permissions)/i.test(JSON.stringify(manifest)), manifest.id);
    assert.equal(manifest.settingsSchema.find(field => field.key === 'idleReleaseMinutes')?.default, IDLE_RELEASE_MINUTES);
    assert.ok(manifest.settingsSchema.every(field => field.hotReload && !field.sensitive));
    assert.deepEqual(manifest.permissionMapping.legacy, {
      approve_edits: 'ask', workspace_write: 'auto_workspace',
    });
  }
  const opencode = manifests.find(({ id }) => id === 'opencode');
  assert.ok(opencode?.discovery.staticDirsUnix.includes('~/.opencode/bin'));
  assert.equal(new RegExp(opencode?.discovery.versionRegex ?? '').exec('opencode v2.4.5\n')?.[1], '2.4.5');
});

test('schema rejects unknown, unsafe, or mistyped inputs', () => {
  const [manifest] = loadManifestCatalog();
  assert.ok(!validateManifest({ ...manifest, token: 'sensitive' }));
  assert.ok(!validateManifest({ ...manifest, manifestVersion: 2 }));
  assert.ok(!validateManifest({ ...manifest, transport: 'acp_stdio' }));
  assert.ok(!validateManifest({ ...manifest, discovery: { ...manifest.discovery, versionArgs: ['--yolo'] } }));
  assert.ok(!validateManifest({ ...manifest, discovery: { ...manifest.discovery, defaultAcpArgs: ['--dangerously-bypass'] } }));
  assert.ok(!validateManifest({ ...manifest, settingsSchema: [{ ...manifest.settingsSchema[0], sensitive: true }] }));
  const idle = manifest.settingsSchema.find(field => field.key === "idleReleaseMinutes");
  assert.ok(!validateManifest({ ...manifest, settingsSchema: [{ ...idle, default: 0 }] }));
  assert.ok(!validateManifest({ ...manifest, authModes: [...manifest.authModes, ...manifest.authModes] }));
});
