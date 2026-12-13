// S1.2. Real isolated daemon. The only peers are this process and its own UI.
import assert from 'node:assert/strict';
import { once } from 'node:events';
import { createConnection } from 'node:net';
import { createInterface } from 'node:readline';
import { setTimeout as wait } from 'node:timers/promises';
import {
  readFileSync,
  writeFileSync,
  mkdirSync,
  unlinkSync,
  chmodSync,
  copyFileSync,
} from 'node:fs';
import { isolated } from './isolate.mjs';
import { app, saved, metrics } from './companion.mjs';
const { F, O } = process.env;
assert.equal(
  metrics.coreSHA256,
  '0fa0baf18c87cd46d454c52a3fdf98638f6dfe636ea5048daa1f283a46f1b8f5',
);
const read = (file) => JSON.parse(readFileSync(file));
const op = () => crypto.randomUUID();

async function peer(box, events, fn) {
  const d = read(box.data + '/core-daemon.json');
  assert.equal(d.pid, events.find((e) => e.daemon).corePid);
  const socket = createConnection(d.endpoint);
  socket.setTimeout(10000, () => socket.destroy());
  const lines = createInterface({ input: socket })[Symbol.asyncIterator]();
  let id = 0;
  async function call(method, params = {}, negative = false) {
    socket.write(
      JSON.stringify({ jsonrpc: '2.0', id: ++id, method, params }) + '\n',
    );
    for (;;) {
      const v = JSON.parse((await lines.next()).value);
      if (v.id !== id) continue;
      assert(!v.error, v.error?.message);
      if (!negative) assert.notEqual(v.result.ok, false, v.result.code);
      return v.result;
    }
  }
  try {
    await call('core.initialize', {
      protocolVersion: 1,
      authToken: d.authToken,
      client: { name: 's2-peer', version: '1' },
    });
    const { items } = await call('project.bot.list');
    const { workspaceId } = items.find(
      (i) => i.profile.kind !== 'global',
    ).profile;
    const { active, needsYou } = await call('project.matter.list', {
      workspaceId,
    });
    const { matterId } = [...active, ...needsYou].find(
      (m) => m.latestDiffArtifact,
    );
    const scope = { workspaceId, matterId, version: 1 };
    const get = async () => (await call('project.matter.get', scope)).matter;
    await fn({ call, scope, get });
  } finally {
    socket.destroy();
  }
}
const baseTime = Date.now() - 60000;
const at = (i) => new Date(baseTime - i * 86400000).toISOString();
function ledger(box) {
  mkdirSync(box.data + '/usage', { recursive: true });
  const lines = Array.from({ length: 21 }, (_, i) => ({
    schemaVersion: 2,
    runtimeKind: 'peer',
    source: 'peer_provider',
    runId: 'r' + i,
    attemptId: 'a' + i,
    usageScope: 'runtime_turn',
    id: 'request-' + i,
    conversationId: 'isolated',
    providerRequestCount: 1,
    at: at(i),
    inputTokens: 50000 + ((i * 92703) % 460000),
    outputTokens: 3254,
    cacheReadTokens: 166000,
    ...(i === 4
      ? {}
      : i % 2
        ? { estimatedCost: 1.25, estimatedCostUsd: 1.25, currency: 'USD' }
        : { estimatedCost: 8.75, currency: 'CNY' }),
    costBasis: 'api_actual',
  }));
  writeFileSync(
    box.data + '/usage/requests.jsonl',
    lines.map((v) => JSON.stringify(v)).join('\n') + '\n',
  );
  const dir =
    box.root + '/.codex/sessions/' + at(8).slice(0, 10).replaceAll('-', '/');
  mkdirSync(dir, { recursive: true });
  const usage = (n) => ({
    timestamp: at(8),
    type: 'event_msg',
    payload: {
      type: 'token_count',
      info: { total_token_usage: { input_tokens: n, output_tokens: 0 } },
    },
  });
  writeFileSync(
    dir + '/rollout-session.jsonl',
    [
      { type: 'turn_context', payload: { model: 'openai/gpt_5_3_codex' } },
      usage(100),
      usage(1000100),
    ]
      .map((v) => JSON.stringify(v))
      .join('\n') + '\n',
  );
}
function quota(box) {
  const bin = box.root + '/.local/bin';
  mkdirSync(bin, { recursive: true });
  const payload = {
    groups: [
      {
        buckets: [
          {
            id: 'gemini-5h',
            remaining_fraction: 0.62,
            reset: new Date(Date.now() + 7200000).toISOString(),
          },
          { id: 'gemini-weekly', remaining_fraction: 0.33, reset: at(-4) },
        ],
      },
    ],
  };
  writeFileSync(
    bin + '/agy',
    `#!/bin/sh
[ "$1" = usage ] && [ "$2" = --json ] || exit 1
echo '${JSON.stringify(payload)}'
`,
    { mode: 0o700 },
  );
}
const questions = [
  {
    questionId: 'scope',
    prompt: '本轮交付后，先在哪个环境验证索引？',
    options: [
      { id: 'stage', label: '测试环境', recommended: true },
      { id: 'local', label: '仅本机' },
    ],
  },
  {
    questionId: 'checks',
    prompt:
      '验收需要覆盖哪些内容？请结合索引生成的结果，确认密度调整、两种主题下的语法对比度，以及删除旧实现后是否还需要保留兼容性验证。',
    options: [
      { id: 'paper', label: '浅色主题', recommended: true },
      { id: 'dark', label: '深色主题' },
      { id: 'legacy', label: '兼容性' },
    ],
  },
];
async function ask({ call, scope, get }) {
  const { revision } = await get();
  const input = {
    ...scope,
    operationId: op(),
    revision,
    questions,
    contextMd:
      '**工作区索引** 已生成 540 个条目，请先核对右侧改动。\n\n' +
      '### 验收条件\n\n核查索引完整性与密度调整。保留各主题的验证结果，确认旧入口无引用后再移除。\n\n'.repeat(
        22,
      ),
  };
  const { gate } = await call('project.matter.ask_gate', input);
  assert.deepEqual((await get()).openGate, gate);
  return gate;
}
function answer(scope, gate) {
  return {
    ...scope,
    gateId: gate.gateId,
    expectedVersion: gate.version,
    expectedMatterVersion: gate.expectedMatterVersion,
    operationId: op(),
    answers: [
      { questionId: 'scope', optionId: 'local' },
      { questionId: 'checks', optionId: 'legacy' },
    ],
  };
}
async function pair(ui, name) {
  await ui.shot('s2-paper-' + name);
  ui.send('theme');
  await ui.shot('s2-obsidian-' + name);
  ui.send('theme');
  await wait(150);
}
async function load(ui) {
  await ui.until((e) => e.artifact?.endsWith('/diff.json'), 'refresh-work');
  await wait(250);
  const result = await ui.until((e) => e.work !== undefined, 'work-state');
  assert.equal(result.diff, 5);
  assert(result.spec > 0 && result.report > 18000 && result.events > 0);
  return result;
}
function fill(ui) {
  for (const cmd of [
    'pick scope stage',
    'multi checks',
    'pick checks paper',
    'pick checks dark',
    'reply checks 请保留两套主题的对比度结果。',
    'notes 先验证索引，再合回。',
  ])
    ui.send(cmd);
}
await isolated(async (box) => {
  const fixture = box.launch(F, ['s2']);
  fixture.stdout.resume();
  assert.deepEqual(await once(fixture, 'exit'), [0, null]);
  ledger(box);
  let gate, draft;
  const drafts = () => read(saved(box)).gateDrafts;
  await app(box, async (ui) => {
    const { until, send, events } = ui;
    metrics.manifests = (await until((e) => e.manifests)).manifests;
    assert.equal(metrics.manifests, 48);
    const acp = box.root + '/offline-acp';
    copyFileSync(
      '../../crates/peer-runtime/tests/fixtures/harness-acp.py',
      acp,
    );
    chmodSync(acp, 0o700);
    await peer(box, events, async (ctx) => {
      const { call, scope } = ctx;
      await call('runtime.instances.upsert', {
        instance: {
          instanceId: 'acp-test',
          manifestId: 'opencode',
          displayName: 'OpenCode',
          enabled: true,
          authMode: 'byos',
          binaryPath: acp,
        },
      });
      gate = await ask(ctx);
      const bad = answer(scope, gate);
      bad.answers[1] = { questionId: 'checks', optionIds: ['paper', 'dark'] };
      metrics.optionIds = (
        await call('project.matter.answer_gate', bad, true)
      ).code;
      metrics.notes = (
        await call(
          'project.matter.answer_gate',
          { ...answer(scope, gate), notes: '说明' },
          true,
        )
      ).code;
      assert.equal(metrics.optionIds, 'INVALID_INPUT');
      assert.equal(metrics.notes, 'INVALID_INPUT');
      metrics.contextBytes = Buffer.byteLength(gate.contextMd);
    });
    metrics.initial = await until((e) => e.probes === 2, 'probe');
    assert.equal(metrics.initial.defaultInstanceId, 'peer-builtin');
    metrics.writes = [];
    for (const [action, enabled] of [
      ['toggle', false],
      ['toggle', true],
      ['idle', true],
      ['default', true],
    ]) {
      const start = events.length;
      const result = await until(
        (e) => e.verified !== undefined,
        'engine ' + action + ' acp-test',
      );
      assert(result.verified);
      metrics.writes.push({ action, enabled, ...result });
      metrics.written = await until((e) => e.probes === 2, null, start);
      assert.equal(metrics.written.enabled[1], enabled);
    }
    assert.equal(metrics.written.defaultInstanceId, 'acp-test');
    assert.equal(metrics.written.idle[1], 120);
    send('settings');
    await pair(ui, 'runtime-settings');
    const empty = await until((e) => e.days === 21, 'usage');
    metrics.offline = empty;
    assert.equal(empty.quotaWindows, 0);
    await until((e) => e.rpc === 'classic.usage.cacheHitRate' && e.ok);
    quota(box);
    await until((e) => e.l2Enabled, 'usage-logs');
    metrics.retry = await until((e) => e.days === 21, 'usage-retry');
    await wait(150);
    const stat = await until((e) => e.ledger, 'ledger-state');
    metrics.usage = stat.ledger;
    metrics.cache = stat.cache;
    metrics.windows = stat.windows;
    assert.deepEqual(stat.ledger.apiActualByCurrency, { CNY: 87.5, USD: 12.5 });
    assert.equal(stat.ledger.missingPrices, 1);
    assert(stat.ledger.subscriptionEquivalentByCurrency.USD > 0);
    assert(stat.cache > 0 && stat.cache < 1);
    assert.deepEqual(
      stat.windows.map((v) => v.usedPercent),
      [38, 67],
    );
    await pair(ui, 'usage-real');
    send('day ' + stat.days[2].date);
    const selected = await until((e) => e.ledger, 'ledger-state');
    assert.equal(selected.selectedDay, stat.days[2].date);
    assert.equal(selected.selectedRequests, '1');
    metrics.selectedDay = {
      ...stat.days[2],
      requests: selected.selectedRequests,
    };
    unlinkSync(box.root + '/.local/bin/agy');
    send('tab');
    send('backtab');
    send('esc');
    send('home');
    send('panel');
    const work = await load(ui);
    assert.equal(work.gate, gate.gateId);
    fill(ui);
    await wait(300);
    draft = Object.values(drafts())[0];
    assert.deepEqual(draft.questions.checks.optionIds, ['paper', 'dark']);
    send('panel');
    send('panel');
    assert.equal((await load(ui)).draftCount, 2);
  });
  await app(box, async (ui) => {
    const { until, send, events } = ui;
    metrics.restarted = await until((e) => e.probes === 2);
    assert.deepEqual(metrics.restarted, metrics.written);
    await until((e) => e.restoredGate === gate.gateId && e.draftCount === 2);
    send('panel');
    metrics.work = await load(ui);
    assert.equal(metrics.work.draftCount, 2);
    assert(metrics.work.matchingDraft);
    assert.deepEqual(Object.values(drafts())[0], draft);
    for (const tab of ['events', 'spec', 'report', 'changes']) {
      send(tab);
      await wait(120);
    }
    await wait(450);
    const jump = await until((e) => e.file === 'index.rs', 'index.rs');
    assert.equal(jump.files, 5);
    metrics.jump = jump;
    metrics.scroll = await until((e) => e.diffY > 1000, 'middle');
    await pair(ui, 'matter-diff-gate');
    const start = events.length;
    await until((e) => e.marked === true, 'mark');
    await until((e) => e.ime === 'enter', 'enter');
    await until((e) => e.ime === 'commit', 'commit');
    metrics.shift = await until((e) => e.ime === 'shift', 'shift');
    assert(metrics.shift.text.includes('\n'));
    assert(!events.slice(start).some((e) => e.gateOutcome));
    await wait(200);
    metrics.imeSubmissions = events
      .slice(start)
      .filter((e) => e.rpc === 'project.matter.answer_gate').length;
    assert.equal(metrics.imeSubmissions, 0);
    draft = Object.values(drafts())[0];
    assert(draft.questions.scope.text.includes('你好'));
    await peer(box, events, async ({ scope, call }) => {
      await call('project.matter.answer_gate', answer(scope, gate));
    });
    metrics.conflict = await until(
      (e) => e.gateOutcome === 'VERSION_CONFLICT',
      'enter',
    );
    assert.deepEqual(Object.values(drafts())[0], draft);
    const conflict = await until((e) => e.work !== undefined, 'work-state');
    assert(conflict.matchingDraft);
    metrics.conflict.matchesSavedDraft = true;
    assert(conflict.reply.includes('草稿已保留'));
    await peer(box, events, async (ctx) => {
      gate = await ask(ctx);
    });
    assert.equal((await load(ui)).draftCount, 0);
    fill(ui);
    metrics.submitted = await until((e) => e.gateOutcome === true, 'answer');
    await peer(box, events, async ({ get }) => {
      const { lastGate, openGate } = await get();
      assert(!openGate);
      assert.equal(lastGate.status, 'answered');
      assert.equal(lastGate.answers[0].optionId, 'stage');
      assert.equal(
        lastGate.answers[1].text,
        '已选：浅色主题、深色主题\n请保留两套主题的对比度结果。\n补充说明：先验证索引，再合回。',
      );
      metrics.stored = lastGate.answers;
    });
    assert.deepEqual(Object.values(drafts()), [draft]);
    const after = await load(ui);
    assert.equal(after.gate, null);
    metrics.afterSubmitEvents = after.events;
  });
  metrics.loopbackPosts = box.posts();
});
writeFileSync(
  O + '/s2-e2e-metrics.json',
  JSON.stringify(metrics, null, 2) + '\n',
);
console.log(JSON.stringify(metrics));
