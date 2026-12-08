import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import schema from '../schema/runtime-manifest.schema.json' with { type: 'json' };
import {
  IDLE_RELEASE_MINUTES, loadManifestCatalog, validateManifest,
  type RuntimeAuthMode, type RuntimeCategory, type RuntimeSettingKey,
  type RuntimeSettingSection, type RuntimeSettingType, type RuntimeTransport,
} from './index.ts';

test('the declarative catalog is closed, coherent, and embedded in Rust', () => {
  const started = performance.now();
  const manifests = loadManifestCatalog();
  const elapsed = performance.now() - started;
  assert.ok(elapsed < 20, `Cold catalog: ${elapsed.toFixed(2)} ms`);
  const handwritten = [
    'claude_code', 'codex', 'cursor_agent', 'custom_acp', 'gemini_cli', 'kimi_cli',
    'kiro', 'opencode', 'peer', 'pi', 'qwen_code',
  ];
  assert.deepEqual(manifests.slice(0, 23).map(({ id }) => id), [
    'codex', 'claude_code', 'opencode', 'cursor_agent', 'gemini_cli', 'github_copilot_cli',
    'cline', 'amp_acp', 'factory_droid', 'goose', 'kilo', 'kimi_code', 'qwen_code',
    'glm_acp_agent', 'minimax_code', 'codebuddy_code', 'mistral_vibe', 'junie', 'devin',
    'grok_build', 'antigravity_acp', 'kiro', 'pi',
  ]);
  assert.equal(manifests.at(-2)?.id, 'peer');
  assert.equal(manifests.at(-1)?.id, 'custom_acp');
  assert.equal(manifests.length, handwritten.length + 37);
  assert.equal(new Set(manifests.map(({ id }) => id)).size, manifests.length);
  for (const id of ['codex_acp', 'claude_acp', 'opencode_v2', 'gemini', 'kimi', 'pi_acp', 'qwen_code_cli']) {
    assert.equal(manifests.some(manifest => manifest.id === id), false, id);
  }
  const copilot = manifests.find(manifest => manifest.id === 'github_copilot_cli');
  assert.deepEqual(copilot?.discovery.binaryNames, ['copilot']);
  assert.match(copilot?.discovery.installHint ?? '', /^npx -y @github\/copilot@/);
  assert.deepEqual(copilot?.discovery.defaultAcpArgs, ['--acp']);
  const fast = manifests.find(manifest => manifest.id === 'fast_agent');
  assert.deepEqual(fast?.discovery.binaryNames, []);
  assert.match(fast?.discovery.installHint ?? '', /^uvx fast-agent-acp/);
  for (const manifest of manifests) {
    assert.ok(manifest.discovery.binaryNames.every(name => name !== 'npx' && name !== 'uvx'), manifest.id);
  }
  const rust = readFileSync(new URL('../../../crates/peer-runtime/src/manifest/mod.rs', import.meta.url), 'utf8');
  const registrations = rust.match(/const MANIFESTS:[^=]*= manifests!\(([\s\S]*?)\);/)?.[1] ?? '';
  assert.deepEqual(Array.from(registrations.matchAll(/"([a-z0-9_]+)"/g), match => match[1]).sort(), handwritten);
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

test('the complete ordered catalog matches the Rust projection', () => {
  // Shared wire digest enforces full parity without requiring Node or pnpm in Rust test environments.
  const catalog = JSON.stringify(loadManifestCatalog(), (_key, value) =>
    value && typeof value === 'object' && !Array.isArray(value)
      ? Object.fromEntries(Object.keys(value).sort().map(key => [key, value[key]]))
      : value);
  const expected = readFileSync(new URL('../registry/catalog.sha256', import.meta.url), 'utf8').trim();
  assert.equal(createHash('sha256').update(catalog).digest('hex'), expected);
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
    ['codex', 'openai'], ['claude_code', 'anthropic'], ['opencode', 'openai'],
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
