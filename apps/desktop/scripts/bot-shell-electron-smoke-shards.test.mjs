import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { metric, observeNativeCatalog } from './bot-shell-metrics.mjs';
import test from 'node:test';
import { L2_FOCUSED_SCENARIOS, L2_SHARD_COUNT, L2_SHARDS, parseSmokeMode } from './bot-shell-electron-smoke-shards.mjs';

const source = readFileSync(new URL('./bot-shell-electron-smoke.mjs', import.meta.url), 'utf8');
const registry = source.split('const fullSuites = [\n')[1].split('\n];')[0];

test('shards cover the whole default smoke registry once and preserve dependencies in execution order', () => {
  const registered = [...registry.matchAll(/^  \{ id: '([^']+)'/gm)].map(([, id]) => id);
  const assigned = L2_SHARDS.flat();
  assert.equal(new Set(assigned).size, assigned.length);
  assert.deepEqual([...assigned].sort(), [...registered].sort());
  for (const shard of L2_SHARDS) assert.deepEqual(shard, registered.filter(id => shard.includes(id)));
  assert.equal(L2_SHARDS[0][0], 'catalog-scale');
});

test('CI runs all four L2 shards once per platform with two macOS runners', () => {
  const workflow = readFileSync(new URL('../../../.github/workflows/ci-platform.yml', import.meta.url), 'utf8');
  const [, macosMatrix, ubuntuMatrix] = workflow.match(/fromJSON\(inputs\.os == 'macos-15' && '(\[.*?\])' \|\| '(\[.*?\])'\)/);
  const macos = JSON.parse(macosMatrix);
  const ubuntu = JSON.parse(ubuntuMatrix);
  assert.deepEqual(macos, ['1,2', '3,4']);
  assert.deepEqual(ubuntu, ['1', '2', '3', '4']);
  const indices = Array.from({ length: L2_SHARD_COUNT }, (_, i) => String(i + 1));
  for (const groups of [macos, ubuntu]) {
    assert.deepEqual(groups.flatMap(group => group.split(',')), indices);
  }
});

// Keep the RC.47 suite calls and the remaining inline checks after Classic Shell retirement.
test('full registry retains the CI check calls and active inline assertions', () => {
  const baseline = [
    'BotShellUpdater', 'BotProgressiveLoading', 'BotMessageLayout', 'BotMessageColors',
    'RetiredQuickChat', 'BotShellReply', 'NativeBotStreaming', 'NativeBotRetry',
    'NativeBotStop', 'NativeBotWork', 'BotWorkSurfaces', 'BotWindowMaterial', 'BotTaskCancellation',
    'BotTaskWorkspace', 'BotTaskDetails', 'BotLifecycleGates', 'BotCoordination', 'BotComposerLayout',
    'BotAccessPolicy', 'BotCompletionReview', 'Typography', 'BotHistoryMotion', 'BotMemoryPolicy',
    'FallbackVisionLayout', 'ConnectionCustomHeaders', 'NativeClassicImage', 'BotShellAccessibility', 'BotUserReceipt',
    'BotAttention', 'BotShellDiagnostics',
  ];
  assert.deepEqual([...registry.matchAll(/await check(\w+)\(/g)].map(([, name]) => name), baseline);
  assert.equal([...registry.matchAll(/\bassert\./g)].length, 19);
  assert.ok(registry.includes("assert.equal(await page.locator('.settings-nav').getByRole('button', { name: '已归档与历史', exact: true }).count(), 0);"));
});

test('L2 also executes each original focus-only suite once', () => {
  const baseline = {
    '--startup-only': 'StartupSurface',
    '--recovery-only': 'HistoryRecovery',
    '--surface-motion-only': 'SurfaceMotion',
    '--shared-ui-only': 'SharedUiConventions',
    '--interrupted-queue-only': 'NativeBotInterruptedQueue',
    '--long-history-render-only': 'LongHistoryRender',
    '--chat-details-only': 'BotChatDetails',
    '--verification-only': 'BotVerification',
    '--agent-activity-only': 'BotAgentActivity',
    '--selection-quote-only': 'BotSelectionQuote',
    '--model-switch-only': 'ModelSwitchOnly',
  };
  const flags = L2_FOCUSED_SCENARIOS.flat().map(([flag]) => flag);
  assert.equal(L2_FOCUSED_SCENARIOS.length, L2_SHARD_COUNT);
  assert.deepEqual(flags.sort(), Object.keys(baseline).sort());
  const focused = source.slice(source.indexOf('if (startupOnly) {\n    await checkStartupSurface'), source.indexOf('    await runFullSuites();'));
  const calls = [...focused.matchAll(/await check(\w+)\(/g)].map(([, name]) => name);
  assert.deepEqual([...new Set(calls.filter(name => !registry.includes('check' + name + '(')))].sort(),
    Object.values(baseline).sort());
});

test('new modes validate boundaries without changing legacy arguments', () => {
  const flags = ['--accessibility', '--diagnostics', '--streaming', '--effort-stability', '--work-surfaces', '--recovery-only'];
  assert.deepEqual(parseSmokeMode(flags), { kind: 'legacy', args: flags, catalogPerfEnforced: true });
  assert.deepEqual(parseSmokeMode([]), { kind: 'legacy', args: [], catalogPerfEnforced: true });
  assert.deepEqual(parseSmokeMode(['--output', 'l1.json', '--l1-smoke']),
    { kind: 'l1', args: ['--output', 'l1.json'], catalogPerfEnforced: true });
  for (const index of [1, L2_SHARD_COUNT]) {
    const mode = parseSmokeMode(['--l2-shard', `${index}/${L2_SHARD_COUNT}`, '--output', 'l2.json']);
    assert.equal(mode.index, index);
    assert.deepEqual(mode.suites, L2_SHARDS[index - 1]);
    assert.deepEqual(mode.args, ['--output', 'l2.json', ...flags.slice(0, 5)]);
  }
  for (const args of [
    ['--l2-shard'], ['--l2-shard', '0/4'], ['--l2-shard', '05/4'], ['--l2-shard', '5/4'],
    ['--l2-shard', '1/3'], ['--l2-shard', '1.5/4'], ['--l2-shard', '1/4', '--l1-smoke'],
    ['--l1-smoke', '--recovery-only'], ['--l1-smoke', '--l1-smoke'], ['--l1-smoke', '--output'],
  ]) assert.throws(() => parseSmokeMode(args));
});

test('explicit catalog performance flags override the environment in every mode', () => {
  for (const args of [[], ['--l1-smoke'], ['--l2-shard', '1/4']]) {
    assert.equal(parseSmokeMode(args, '0').catalogPerfEnforced, false);
    assert.equal(parseSmokeMode(args, '1').catalogPerfEnforced, true);
    assert.equal(parseSmokeMode([...args, '--enforce-catalog-perf'], '0').catalogPerfEnforced, true);
    assert.equal(parseSmokeMode([...args, '--no-enforce-catalog-perf'], '1').catalogPerfEnforced, false);
    assert.throws(() => parseSmokeMode([...args, '--enforce-catalog-perf', '--no-enforce-catalog-perf']));
    assert.throws(() => parseSmokeMode(args, 'false'), /PEER_ENFORCE_CATALOG_PERF expects 0 or 1/);
  }
  assert.deepEqual(parseSmokeMode(['--no-enforce-catalog-perf', '--output', 'report.json']).args, ['--output', 'report.json']);
});

test('pnpm separator is accepted before strict smoke arguments', () => {
  const args = ['--l2-shard', '4/4', '--no-enforce-catalog-perf'];
  assert.deepEqual(parseSmokeMode(['--', ...args]), parseSmokeMode(args));
  assert.throws(() => parseSmokeMode(['--', ...args, '--recovery-only']));
});

test('catalog smoke keeps all three strict budgets and the original five observations', () => {
  for (const [name, budget] of Object.entries({ list: 100, search: 150, received: 300 })) {
    const samples = [budget + 1, 1, budget, 2, budget + 10];
    assert.deepEqual(metric(name, [...samples]), { samples, median: budget, budget, pass: false });
    assert.equal(metric(name, samples.map(x => x - 1)).pass, true);
    assert.throws(() => metric(name, samples.slice(1)), /five samples/);
    for (const bad of [NaN, Infinity, -1]) {
      assert.throws(() => metric(name, [bad, ...samples.slice(1)]), /finite nonnegative/);
    }
  }
});

test('smoke observes one list and search at the production Core bridge', () => {
  const service = readFileSync(new URL('../electron/main/project-agent/project-agent-application-service.mjs', import.meta.url), 'utf8');
  const observed = observeNativeCatalog(service);
  for (const name of ['list', 'search']) {
    assert.equal(observed.split(`globalThis.rcBotShellRecord('${name}'`).length, 2);
  }
  assert.throws(() => observeNativeCatalog(service + service), /exact native observation/);
  assert.throws(() => observeNativeCatalog(service.replace('projectBotSearch', 'renamed')), /exact native observation/);
});
