import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import schema from '../schema/runtime-manifest.schema.json' with { type: 'json' };
import {
  IDLE_RELEASE_MINUTES, loadManifestCatalog, validateManifest,
  type RuntimeAuthMode, type RuntimeCategory, type RuntimeSettingKey,
  type RuntimeSettingSection, type RuntimeSettingType, type RuntimeTransport,
} from './index.ts';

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

test('only protocol-adapted engines opt in to the Peer gateway, with BYOS as default', () => {
  const actual = loadManifestCatalog().flatMap(manifest => manifest.authModes
    .filter(mode => mode.id === 'peer_gateway')
    .map(mode => {
      assert.equal(manifest.authModes[0].id, 'byos');
      assert.equal(mode.configDirEnv, undefined);
      return [manifest.id, mode.gatewayProtocol];
    }));
  assert.deepEqual(actual, [
    ['claude_code', 'anthropic'], ['codex', 'openai'], ['opencode', 'openai'],
  ]);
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


test('TypeScript unions and JSON Schema enumerate the same values', () => {
  const fields = schema.properties;
  const settings = fields.settingsSchema.items.properties;
  const category = { builtin: true, native_cli: true, acp: true, custom_acp: true } satisfies Record<RuntimeCategory, true>;
  const transport = { peer_native: true, codex_app_server: true, claude_stream_json: true, acp_stdio: true } satisfies Record<RuntimeTransport, true>;
  const auth = { builtin_provider: true, byos: true, peer_gateway: true } satisfies Record<RuntimeAuthMode, true>;
  const keys = { binaryPath: true, configDir: true, launchArgs: true, idleReleaseMinutes: true } satisfies Record<RuntimeSettingKey, true>;
  const sections = { overview: true, permissions: true, diagnostics: true } satisfies Record<RuntimeSettingSection, true>;
  const types = { path: true, string: true, stringArray: true, number: true, boolean: true, select: true } satisfies Record<RuntimeSettingType, true>;
  for (const [values, expected] of [
    [category, fields.category.enum], [transport, fields.transport.enum],
    [auth, fields.authModes.items.properties.id.enum], [keys, settings.key.enum],
    [sections, settings.section.enum], [types, settings.type.enum],
  ] as const) {
    assert.deepEqual(Object.keys(values).sort(), [...expected].sort());
  }
});
