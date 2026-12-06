import test from 'node:test';
import assert from 'node:assert/strict';
import fs, { mkdtempSync, writeFileSync, rmSync, utimesSync, statSync, renameSync } from 'node:fs';
import { syncBuiltinESMExports } from 'node:module';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { createGoalPlanStore } from './goal-plan-store.mjs';

function createTempStore(options = {}) {
  const dir = mkdtempSync(path.join(tmpdir(), 'goal-plan-cache-'));
  const store = createGoalPlanStore({ storeDir: dir, ...options });
  return { dir, store };
}

test('evidence projection parses an unchanged index once and isolates nested caller mutations', t => {
  const { dir, store } = createTempStore();
  const plan = store.createPlan({ title: "Evidence", goal: "Inspect", conversationId: "conversation" });
  const file = path.join(dir, plan.planId + ".json");
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  store.recordEvidenceRefs({ planId: plan.planId, conversationId: plan.conversationId, evidenceRef: 'capture', capabilityId: 'local.file.read', toolName: 'read_file',
    bodyPreview: { kind: 'file', text: 'actual content' }, artifactRefs: ['file-ref'],
    userArtifacts: [{ ref: 'file-ref', kind: 'file', label: 'file',
      preview: { kind: 'code', additions: 1, deletions: 0, diffLines: ['+actual'] } }] });
  const original = fs.readFileSync;
  let reads = 0;
  t.mock.method(fs, 'readFileSync', (...args) => {
    if (args[0] === file) reads++;
    return original(...args);
  });
  syncBuiltinESMExports();
  t.after(() => { t.mock.restoreAll(); syncBuiltinESMExports(); });
  const first = store.listEvidenceIndex(plan);
  first[0].evidenceRef = 'forged';
  first[0].artifactRefs.push('forged');
  first[0].bodyPreview.text = 'forged';
  first[0].userArtifacts[0].preview.diffLines[0] = '+forged';
  first.splice(0);
  for (let i = 0; i < 5; i++) {
    const current = store.listEvidenceIndex(plan);
    assert.equal(current[0].evidenceRef, 'capture');
    assert.deepEqual(current[0].artifactRefs, ['file-ref']);
    assert.equal(current[0].bodyPreview.text, 'actual content');
    assert.deepEqual(current[0].userArtifacts[0].preview.diffLines, ['+actual']);
  }
  assert.equal(reads, 1, 'completion projections must share parsing, not mutable evidence records');
});

test('evidence projection sees same-size rewrites, replacements, deletion and corruption', t => {
  const { dir, store } = createTempStore();
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const plan = store.createPlan({ title: "Evidence", goal: "Inspect", conversationId: "conversation" });
  const file = path.join(dir, plan.planId + ".json");
  const row = ref => JSON.stringify({ ...plan, hostToolProvenance: [{ evidenceRef: ref, planId: plan.planId, conversationId: plan.conversationId, createdAt: "2026-01-01T00:00:00Z" }] });
  writeFileSync(file, row('old'));
  assert.equal(store.listEvidenceIndex(plan)[0].evidenceRef, 'old');
  const originalStat = statSync(file);
  writeFileSync(file, row('new'));
  utimesSync(file, originalStat.atime, originalStat.mtime);
  assert.equal(store.listEvidenceIndex(plan)[0].evidenceRef, 'new', 'ctime invalidates an mtime-restored rewrite');
  const replacement = path.join(dir, 'replacement.jsonl');
  writeFileSync(replacement, row('alt'));
  utimesSync(replacement, originalStat.atime, originalStat.mtime);
  renameSync(replacement, file);
  assert.equal(store.listEvidenceIndex(plan)[0].evidenceRef, 'alt', 'file identity invalidates a same-size replacement');
  writeFileSync(file, '{invalid\n');
  assert.deepEqual(store.listEvidenceIndex(plan), [], 'corrupt records cannot retain an earlier valid snapshot');
  rmSync(file);
  assert.deepEqual(store.listEvidenceIndex(plan), []);
  writeFileSync(file, row('end'));
  assert.equal(store.listEvidenceIndex(plan)[0].evidenceRef, 'end');
});

test('evidence projection sees local and cross-process appends immediately', t => {
  const { dir, store } = createTempStore();
  const plan = store.createPlan({ title: "Evidence", goal: "Inspect", conversationId: "conversation" });
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  assert.deepEqual(store.listEvidenceIndex(plan), []);
  store.recordEvidenceRefs({ planId: plan.planId, conversationId: plan.conversationId, evidenceRef: 'local' });
  assert.deepEqual(store.listEvidenceIndex(plan).map(row => row.evidenceRef), ['local']);
  const nextHost = createGoalPlanStore({ storeDir: dir });
  nextHost.recordEvidenceRefs({ planId: plan.planId, conversationId: plan.conversationId, evidenceRef: 'remote' });
  assert.deepEqual(store.listEvidenceIndex(plan).map(row => row.evidenceRef), ['local', 'remote']);
});

test('listPlans 缓存命中：index 未变化时复用结果（不重复 normalize 全量索引）', async () => {
  const { dir, store } = createTempStore();
  try {
    store.createPlan({ title: 'plan-a', goal: 'cache-test' });
    const first = store.listPlans();
    assert.equal(first.length, 1);

    // 第二次调用应命中 mtime+size 缓存并返回等值结果；
    // 用 spy 思路验证：直接对比两次结果一致性 + 时间大幅缩短（粗验证）。
    const t0 = process.hrtime.bigint();
    const second = store.listPlans();
    const t1 = process.hrtime.bigint();
    assert.equal(second.length, 1);
    assert.equal(second[0].planId, first[0].planId);
    // 真正复用归一化结果对象；数组本身是浅拷贝，避免调用方 sort 污染缓存。
    assert.equal(second[0], first[0]);
    assert.notEqual(second, first);
    // 缓存命中路径只做 stat + 浅拷贝，应在个位数 ms 内。
    assert.ok(Number(t1 - t0) < 50_000_000, `second listPlans took ${Number(t1 - t0) / 1e6}ms`);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('缓存失效：外部写入 index.jsonl 后 listPlans 感知新数据', async () => {
  const { dir, store } = createTempStore();
  try {
    store.createPlan({ title: 'plan-a', goal: 'cache-test' });
    assert.equal(store.listPlans().length, 1);

    // 模拟外部进程写入：直接 append 一条合法 index 记录（mtime/size 均变化）。
    const indexFile = path.join(dir, 'index.jsonl');
    const existing = store.listPlans();
    const externalRecord = {
      ...existing[0],
      planId: 'external-plan-0001',
      title: 'external-plan',
      updatedAt: new Date().toISOString(),
    };
    writeFileSync(indexFile, JSON.stringify(externalRecord) + '\n', { flag: 'a' });

    const after = store.listPlans();
    assert.equal(after.length, 2, '外部写入后应看到新 plan（缓存已失效）');
    assert.ok(after.some((p) => p.planId === 'external-plan-0001'));
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('同进程 persist 后 listPlans 立即反映变更（writeJsonl 使缓存失效）', async () => {
  const { dir, store } = createTempStore();
  try {
    store.createPlan({ title: 'plan-a', goal: 'cache-test' });
    store.createPlan({ title: 'plan-b', goal: 'cache-test' });
    // persist 走 writeJsonl（重写整个 index.jsonl），随后读取必须看到两条。
    assert.equal(store.listPlans().length, 2);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('旧宿主的待刷进度在新宿主写盘后失效，不覆盖接管状态', async () => {
  const { dir, store } = createTempStore();
  try {
    const plan = store.createPlan({ title: 'handoff', goal: 'handoff' });
    const nextHost = createGoalPlanStore({ storeDir: dir });
    store.setRunnerState(plan.planId, { turnCount: 7 });
    assert.equal(store.getPlan(plan.planId).runner.turnCount, 7);
    nextHost.setRunnerState(plan.planId, { status: 'paused', turnCount: 11 });
    assert.equal(store.getPlan(plan.planId).runner.turnCount, 11);
    assert.equal(store.getPlan(plan.planId).runner.status, 'paused');
    // Cover the pending flush without first reading from the old store.
    store.setRunnerState(plan.planId, { turnCount: 12 });
    nextHost.setRunnerState(plan.planId, { status: 'paused', turnCount: 23 });
    await new Promise(resolve => setTimeout(resolve, 1150));
    assert.equal(nextHost.getPlan(plan.planId).runner.turnCount, 23);
    assert.equal(store.getPlan(plan.planId).runner.turnCount, 23);
  } finally { rmSync(dir, { recursive: true, force: true }); }
});

function fileStamp(file) {
  const stat = statSync(file);
  return `${stat.mtimeNs}:${stat.size}`;
}

test('live runner ticks on a large plan use the sidecar instead of rewriting the body', async () => {
  const { dir, store } = createTempStore({ runnerProgressFullRewriteBytes: 32 });
  try {
    const plan = store.createPlan({ title: 'big', goal: 'x'.repeat(400) });
    const file = path.join(dir, `${plan.planId}.json`);
    const changes = path.join(dir, '.changes.jsonl');
    // 先完成一次真正的状态跃迁，之后的 tick 只重复 enabled/status/intent/reanchor。
    store.setRunnerState(plan.planId, {
      enabled: true,
      status: 'running',
      intent: 'execute',
      phase: 'act',
      updatedAt: '2026-11-06T00:00:00.000Z',
    });
    const bodyBefore = fileStamp(file);
    const changesBefore = fileStamp(changes);
    assert.ok(statSync(file).size > 32);

    store.setRunnerState(plan.planId, {
      enabled: true,
      status: 'running',
      intent: 'execute',
      phase: 'act',
      reanchor: false,
      turnCount: 3,
      updatedAt: '2026-11-06T00:00:01.000Z',
    });
    store.appendRunEvent(plan.planId, {
      type: 'step_started',
      summary: 'Goal Runner turn 3 started',
      payload: { summaryCode: 'turn_started', turnNumber: 3, phase: 'act', reanchor: false },
    });
    store.setRunnerState(plan.planId, { roundCount: 2, toolCallCount: 5 });
    store.appendRunEvent(plan.planId, {
      type: 'step_completed',
      summary: 'Goal Runner turn 3 completed',
      payload: { summaryCode: 'turn_completed', turnNumber: 3 },
    });

    assert.equal(fileStamp(file), bodyBefore, 'tick must not rewrite a large plan body');
    assert.equal(fileStamp(changes), changesBefore, 'tick must not append .changes.jsonl');
    assert.equal(store.getPlan(plan.planId).runner.turnCount, 3);
    assert.equal(store.getPlan(plan.planId).runner.toolCallCount, 5);
    assert.deepEqual(
      store.getPlan(plan.planId).runTrace.events.map((event) => event.type),
      ['plan_created', 'step_started', 'step_completed'],
    );

    await new Promise((resolve) => setTimeout(resolve, 1200));
    assert.equal(fileStamp(file), bodyBefore);
    assert.equal(fileStamp(changes), changesBefore);
    const sidecarPath = path.join(dir, 'runner-progress', `${plan.planId}.json`);
    const sidecar = JSON.parse(fs.readFileSync(sidecarPath, 'utf8'));
    assert.ok(statSync(sidecarPath).size < statSync(file).size);
    assert.equal(sidecar.runner.turnCount, 3);
    assert.equal(sidecar.runner.roundCount, 2);
    assert.equal(sidecar.runner.toolCallCount, 5);
    assert.deepEqual(sidecar.runEvents.map((event) => event.type), ['step_started', 'step_completed']);

    const other = createGoalPlanStore({ storeDir: dir, runnerProgressFullRewriteBytes: 32 });
    const reloaded = other.getPlan(plan.planId);
    assert.equal(reloaded.runner.turnCount, 3);
    assert.equal(reloaded.runner.toolCallCount, 5);
    assert.deepEqual(
      reloaded.runTrace.events.map((event) => event.type),
      ['plan_created', 'step_started', 'step_completed'],
    );

    store.setRunnerState(plan.planId, { status: 'paused', turnCount: 9 });
    const disk = JSON.parse(fs.readFileSync(file, 'utf8'));
    assert.equal(disk.runner.status, 'paused');
    assert.equal(disk.runner.turnCount, 9);
    assert.deepEqual(
      disk.runTrace.events.map((event) => event.type),
      ['plan_created', 'step_started', 'step_completed'],
    );
    assert.equal(fs.existsSync(sidecarPath), false);
    assert.notEqual(fileStamp(changes), changesBefore);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('large running plan persist (changeKind persist) does not rewrite the body', async () => {
  const { dir, store } = createTempStore({ runnerProgressFullRewriteBytes: 32 });
  try {
    const plan = store.createPlan({ title: 'big', goal: 'x'.repeat(400) });
    const file = path.join(dir, `${plan.planId}.json`);
    const changes = path.join(dir, '.changes.jsonl');
    store.setRunnerState(plan.planId, {
      enabled: true,
      status: 'running',
      intent: 'execute',
      phase: 'act',
      updatedAt: '2026-11-06T00:00:00.000Z',
    });
    const running = store.getPlan(plan.planId);
    assert.equal(running.runner.status, 'running');
    assert.ok(statSync(file).size > 32);
    const bodyBefore = fileStamp(file);
    const changesBefore = fileStamp(changes);

    // 现场 .changes.jsonl 的签名是 reason/changeKind = persist，不是 runner-state。
    // 这些调用都不经过 setRunnerState 的进度分级。
    store.setPlanStatus(plan.planId, running.status);
    store.appendRunEvent(plan.planId, {
      type: 'checkpoint_created',
      summary: 'Checkpoint: tick',
      payload: { summaryCode: 'checkpoint_created', reason: 'tick' },
    });
    store.revisePlan(plan.planId, {
      status: running.status,
      title: running.title,
    }, { reason: 'scheduler admitted session', changedBy: 'session-supervisor' });

    assert.equal(fileStamp(file), bodyBefore, 'persist while the runner is running must not rewrite a large plan');
    assert.equal(fileStamp(changes), changesBefore, 'persist while the runner is running must not append .changes.jsonl');
    assert.equal(store.getPlan(plan.planId).runner.status, 'running');
    assert.ok(
      store.getPlan(plan.planId).runTrace.events.some((event) => event.type === 'checkpoint_created'),
    );

    await new Promise((resolve) => setTimeout(resolve, 1200));
    assert.equal(fileStamp(file), bodyBefore);
    assert.equal(fileStamp(changes), changesBefore);
    const sidecarPath = path.join(dir, 'runner-progress', `${plan.planId}.json`);
    const sidecar = JSON.parse(fs.readFileSync(sidecarPath, 'utf8'));
    assert.ok(statSync(sidecarPath).size < statSync(file).size);
    assert.equal(sidecar.runner.status, 'running');
    assert.ok(sidecar.runEvents.some((event) => event.type === 'checkpoint_created'));
    const other = createGoalPlanStore({ storeDir: dir, runnerProgressFullRewriteBytes: 32 });
    assert.ok(other.getPlan(plan.planId).runTrace.events.some((event) => event.type === 'checkpoint_created'));

    store.setRunnerState(plan.planId, { status: 'paused' });
    const disk = JSON.parse(fs.readFileSync(file, 'utf8'));
    assert.equal(disk.runner.status, 'paused');
    assert.ok(disk.runTrace.events.some((event) => event.type === 'checkpoint_created'));
    assert.equal(fs.existsSync(sidecarPath), false);
    assert.notEqual(fileStamp(changes), changesBefore);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('context checkpoint on a large plan is durable in the sidecar before persist returns', () => {
  const { dir, store } = createTempStore({ runnerProgressFullRewriteBytes: 32 });
  try {
    const plan = store.createPlan({
      title: 'big',
      goal: 'x'.repeat(400),
      tasks: [
        { taskId: 't1', title: 'First', status: 'completed', evidenceRefs: ['tool-result://seed'] },
        { taskId: 't2', title: 'Second', status: 'pending' },
      ],
    });
    store.setPlanStatus(plan.planId, 'executing');
    store.setRunnerState(plan.planId, {
      enabled: true,
      status: 'running',
      currentTaskId: 't2',
      phase: 'act',
      intent: 'execute',
    });
    const file = path.join(dir, `${plan.planId}.json`);
    const changes = path.join(dir, '.changes.jsonl');
    const bodyBefore = fileStamp(file);
    const changesBefore = fileStamp(changes);
    const latest = store.getPlan(plan.planId);
    const prepared = store.prepareContextCheckpoint(plan.planId, {
      expectedPlanVersion: latest.version,
      reason: 'soft_threshold',
      checkpoint: {
        objectiveNow: latest.goal,
        currentWork: 'Continue t2',
        mostImportantFact: 't2 is next',
        handoffNote: 'resume t2',
        firstAction: {
          kind: 'inspect',
          instruction: 'Continue task t2',
          successCheck: 'progress written with evidenceRefs',
          requiredEvidenceRefs: [],
        },
        progress: {
          total: 2,
          completed: 1,
          failed: 0,
          blocked: 0,
          percent: 50,
          nextRunnableTaskIds: ['t2'],
        },
      },
    });
    assert.equal(prepared.runner.contextCheckpoint.status, 'preparing');
    assert.equal(fileStamp(file), bodyBefore, 'preparing a checkpoint must not rewrite the plan body');
    assert.equal(fileStamp(changes), changesBefore);
    const sidecarPath = path.join(dir, 'runner-progress', `${plan.planId}.json`);
    const preparedSidecar = JSON.parse(fs.readFileSync(sidecarPath, 'utf8'));
    assert.equal(preparedSidecar.runner.contextCheckpoint.status, 'preparing');
    assert.equal(preparedSidecar.runner.contextCheckpoint.checkpointId, prepared.runner.contextCheckpoint.checkpointId);
    const afterPrepare = createGoalPlanStore({ storeDir: dir, runnerProgressFullRewriteBytes: 32 });
    assert.equal(afterPrepare.getPlan(plan.planId).runner.contextCheckpoint.status, 'preparing');

    const committed = store.commitContextCheckpoint(plan.planId, {
      expectedPlanVersion: prepared.version,
      expectedRunId: prepared.runner.runId,
      checkpoint: prepared.runner.contextCheckpoint,
    });
    assert.equal(committed.runner.contextCheckpoint.status, 'committed');
    assert.equal(fileStamp(file), bodyBefore, 'committing a checkpoint must not rewrite the plan body');
    assert.equal(fileStamp(changes), changesBefore);
    const afterCommit = createGoalPlanStore({ storeDir: dir, runnerProgressFullRewriteBytes: 32 });
    const recovered = afterCommit.getPlan(plan.planId);
    assert.equal(recovered.runner.contextCheckpoint.status, 'committed');
    assert.equal(recovered.runner.contextCheckpoint.checkpointId, committed.runner.contextCheckpoint.checkpointId);
    assert.equal(recovered.runner.contextCheckpoint.committedAt, committed.runner.contextCheckpoint.committedAt);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('checkpoint_created coordinates survive a sidecar reopen', async () => {
  const { dir, store } = createTempStore({ runnerProgressFullRewriteBytes: 32 });
  try {
    const plan = store.createPlan({ title: 'big', goal: 'x'.repeat(400) });
    store.setRunnerState(plan.planId, {
      enabled: true,
      status: 'running',
      intent: 'execute',
      phase: 'act',
    });
    const file = path.join(dir, `${plan.planId}.json`);
    const changes = path.join(dir, '.changes.jsonl');
    const bodyBefore = fileStamp(file);
    const changesBefore = fileStamp(changes);
    store.appendRunEvent(plan.planId, {
      type: 'checkpoint_created',
      nodeId: 'node-verify-agent-binding',
      summary: '恢复点：正在验证 agent binding 分支',
    });
    assert.equal(store.getPlan(plan.planId).runTrace.activeNodeId, 'node-verify-agent-binding');
    assert.equal(store.getPlan(plan.planId).runTrace.lastCheckpointNodeId, 'node-verify-agent-binding');
    assert.equal(fileStamp(file), bodyBefore);
    assert.equal(fileStamp(changes), changesBefore);
    await new Promise((resolve) => setTimeout(resolve, 1200));
    assert.equal(fileStamp(file), bodyBefore);
    const reopened = createGoalPlanStore({ storeDir: dir, runnerProgressFullRewriteBytes: 32 });
    const restored = reopened.getPlan(plan.planId);
    assert.equal(restored.runTrace.activeNodeId, 'node-verify-agent-binding');
    assert.equal(restored.runTrace.lastCheckpointNodeId, 'node-verify-agent-binding');
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('settled large plans do not full-rewrite on changeKind persist', async () => {
  const { dir, store } = createTempStore({ runnerProgressFullRewriteBytes: 32 });
  try {
    const cases = [
      {
        name: 'completed-executing',
        setup(planId) {
          store.setPlanStatus(planId, 'completed');
          store.setRunnerState(planId, { enabled: false, status: 'completed', intent: 'synthesize', phase: 'synthesize' });
        },
        tick(planId) {
          store.setPlanStatus(planId, 'executing');
        },
        diskStatus: 'completed',
      },
      {
        name: 'paused',
        setup(planId) {
          store.setPlanStatus(planId, 'paused');
          store.setRunnerState(planId, { enabled: true, status: 'paused', intent: 'block', phase: 'blocked' });
        },
        tick(planId) {
          const current = store.getPlan(planId);
          store.setPlanStatus(planId, 'paused');
          store.appendRunEvent(planId, {
            type: 'checkpoint_created',
            nodeId: 'node-paused',
            summary: 'paused tick',
          });
          store.revisePlan(planId, { status: 'paused', title: current.title }, {
            reason: 'scheduler admitted session',
            changedBy: 'session-supervisor',
          });
        },
        diskStatus: 'paused',
      },
      {
        name: 'waiting-user-interrupted',
        setup(planId) {
          store.setPlanStatus(planId, 'interrupted');
          store.setRunnerState(planId, {
            enabled: true,
            status: 'waiting_user',
            intent: 'block',
            phase: 'waiting_user',
            waitingOnUser: true,
          });
        },
        tick(planId) {
          store.setPlanStatus(planId, 'interrupted');
          store.appendRunEvent(planId, {
            type: 'checkpoint_created',
            nodeId: 'node-interrupted',
            summary: 'interrupted tick',
          });
        },
        diskStatus: 'interrupted',
      },
    ];
    const files = [];
    for (const entry of cases) {
      const plan = store.createPlan({ title: entry.name, goal: 'x'.repeat(400) });
      entry.setup(plan.planId);
      const file = path.join(dir, `${plan.planId}.json`);
      files.push({ ...entry, planId: plan.planId, file, body: fileStamp(file) });
    }
    const changes = path.join(dir, '.changes.jsonl');
    const journal = fileStamp(changes);
    for (const entry of files) entry.tick(entry.planId);
    assert.equal(fileStamp(changes), journal, 'settled persist appended .changes.jsonl');
    for (const entry of files) {
      assert.equal(fileStamp(entry.file), entry.body, `${entry.name} persist rewrote the plan body`);
      assert.equal(JSON.parse(fs.readFileSync(entry.file, 'utf8')).status, entry.diskStatus);
    }
    await new Promise((resolve) => setTimeout(resolve, 1200));
    assert.equal(fileStamp(changes), journal, 'sidecar flush appended .changes.jsonl');
    for (const entry of files) {
      assert.equal(fileStamp(entry.file), entry.body, `${entry.name} sidecar flush rewrote the plan body`);
      const sidecarPath = path.join(dir, 'runner-progress', `${entry.planId}.json`);
      assert.equal(fs.existsSync(sidecarPath), true, `${entry.name} did not use the sidecar`);
      const sidecar = JSON.parse(fs.readFileSync(sidecarPath, 'utf8'));
      if (entry.name === 'completed-executing') assert.equal(sidecar.status, 'executing');
      if (entry.name !== 'completed-executing') {
        assert.ok(sidecar.runEvents.some((event) => event.type === 'checkpoint_created'));
      }
    }
    const other = createGoalPlanStore({ storeDir: dir, runnerProgressFullRewriteBytes: 32 });
    assert.equal(other.getPlan(files[0].planId).status, 'executing');
    assert.equal(other.getPlan(files[1].planId).runTrace.lastCheckpointNodeId, 'node-paused');
    assert.equal(other.getPlan(files[2].planId).runner.status, 'waiting_user');
    assert.equal(other.getPlan(files[2].planId).runTrace.lastCheckpointNodeId, 'node-interrupted');
    assert.equal(JSON.parse(fs.readFileSync(files[0].file, 'utf8')).status, 'completed');
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('runner progress on a large plan does not rewrite the plan document', async () => {
  const { dir, store } = createTempStore({ runnerProgressFullRewriteBytes: 32 });
  const plan = store.createPlan({ title: 'big', goal: 'x'.repeat(400) });
  const file = path.join(dir, `${plan.planId}.json`);
  const before = fs.readFileSync(file);
  assert.ok(before.length > 32);
  store.setRunnerState(plan.planId, { turnCount: 4, roundCount: 2, phase: 'act' });
  await new Promise((resolve) => setTimeout(resolve, 1200));
  assert.deepEqual(fs.readFileSync(file), before, 'progress must not rewrite a large plan body');
  assert.equal(store.getPlan(plan.planId).runner.turnCount, 4);
  assert.equal(store.getPlan(plan.planId).runner.roundCount, 2);
  const other = createGoalPlanStore({ storeDir: dir, runnerProgressFullRewriteBytes: 32 });
  assert.equal(other.getPlan(plan.planId).runner.turnCount, 4);
  assert.equal(other.getPlan(plan.planId).runner.roundCount, 2);
  store.setRunnerState(plan.planId, { status: 'paused', turnCount: 9 });
  const disk = JSON.parse(fs.readFileSync(file, 'utf8'));
  assert.equal(disk.runner.turnCount, 9);
  assert.equal(disk.runner.status, 'paused');
  assert.equal(fs.existsSync(path.join(dir, 'runner-progress', `${plan.planId}.json`)), false);
});

test('证据索引跨进程追加后，命中和缺失缓存均失效且保留已有字段', () => {
  const { dir, store } = createTempStore();
  try {
    const plan = store.createPlan({ title: "Evidence", goal: "Inspect", conversationId: "conversation" });
    const nextHost = createGoalPlanStore({ storeDir: dir });
    assert.deepEqual(store.findEvidenceIndexRecords(['tool-result://shared'], plan), []);
    nextHost.recordEvidenceRefs({ planId: plan.planId, conversationId: plan.conversationId, evidenceRefs: ['tool-result://shared'], toolName: 'read_file',
      artifactRefs: ['local-file-artifact://snapshot'] });
    assert.equal(store.findEvidenceIndexRecords(['tool-result://shared'], plan)[0].toolName, 'read_file');
    nextHost.recordEvidenceRefs({ planId: plan.planId, conversationId: plan.conversationId, evidenceRefs: ['tool-result://shared'], capabilityId: 'local.file.read', toolName: 'read_file', bodyPreview: { kind: 'file', text: 'snapshot body' } });
    assert.equal(store.findEvidenceIndexRecords(['tool-result://shared'], plan)[0].bodyPreview.text, 'snapshot body');
    store.recordEvidenceRefs({ planId: plan.planId, conversationId: plan.conversationId, evidenceRefs: ['tool-result://shared'], capabilityId: 'local.file.read' });
    const merged = nextHost.findEvidenceIndexRecords(['tool-result://shared'], plan)[0];
    assert.equal(merged.bodyPreview.text, 'snapshot body');
    assert.deepEqual(merged.artifactRefs, ['local-file-artifact://snapshot']);
  } finally { rmSync(dir, { recursive: true, force: true }); }
});

test('command evidence survives reload and cannot be supplied or overwritten by a goal wrapper', () => {
  const { dir, store } = createTempStore();
  try {
    const plan = store.createPlan({ title: "Evidence", goal: "Inspect", conversationId: "conversation" });
    const evidenceRef = 'tool-result://shell-check';
    const preview = { kind: 'command', text: '{"exitCode":0,"stdout":"observed","stderr":""}', truncated: false };
    store.recordEvidenceRefs({ planId: plan.planId, conversationId: plan.conversationId, evidenceRef, capabilityId: 'local.shell.exec', toolName: 'Bash', bodyPreview: preview });
    const reloaded = createGoalPlanStore({ storeDir: dir });
    assert.deepEqual(reloaded.findEvidenceIndexRecords([evidenceRef], plan)[0].bodyPreview, preview);
    store.recordEvidenceRefs({ planId: plan.planId, conversationId: plan.conversationId, evidenceRef, capabilityId: 'local.shell.exec', toolName: 'goal_update_task',
      bodyPreview: { ...preview, text: 'forged' } });
    assert.deepEqual(reloaded.findEvidenceIndexRecords([evidenceRef], plan)[0].bodyPreview, preview);
    store.recordEvidenceRefs({ planId: plan.planId, conversationId: plan.conversationId, evidenceRef: 'tool-result://wrapper', capabilityId: 'local.goal.update_task',
      toolName: 'goal_update_task', bodyPreview: preview });
    assert.equal(reloaded.findEvidenceIndexRecords(['tool-result://wrapper'], plan)[0].bodyPreview, undefined);
    store.recordEvidenceRefs({ planId: plan.planId, conversationId: plan.conversationId, evidenceRef: 'tool-result://long-shell', capabilityId: 'local.shell.exec',
      toolName: 'bash', bodyPreview: { ...preview, text: 'x'.repeat(5000) } });
    const long = reloaded.findEvidenceIndexRecords(['tool-result://long-shell'], plan)[0].bodyPreview;
    assert.equal(long.text.length, 4000); assert.equal(long.truncated, true);
  } finally { rmSync(dir, { recursive: true, force: true }); }
});

test('startup handoff recovery skips oversized unrelated bodies and checks stale index rows', async t => {
  const { dir, store } = createTempStore();
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const oversized = path.join(dir, 'unrelated.json');
  writeFileSync(oversized, JSON.stringify({
    planId: 'unrelated', status: 'completed', trace: 'x'.repeat(21 * 1024 * 1024),
    deliveryHandoff: { status: 'delivered' },
  }));
  writeFileSync(path.join(dir, 'recoverable.json'), JSON.stringify({
    planId: 'recoverable', status: 'completed', title: 'Recoverable',
    deliveryHandoff: { status: 'stopped', stoppedReason: 'quality_review_pending' },
  }));
  writeFileSync(path.join(dir, 'index.jsonl'), [
    { planId: 'unrelated', status: 'completed' },
    { planId: 'recoverable', status: 'executing', deliveryHandoff: null },
  ].map(row => JSON.stringify(row)).join('\n') + '\n');
  const reads = [];
  const read = fs.readFileSync;
  t.mock.method(fs, 'readFileSync', (file, ...args) => {
    reads.push(String(file));
    return read(file, ...args);
  });
  syncBuiltinESMExports();
  t.after(() => { t.mock.restoreAll(); syncBuiltinESMExports(); });
  assert.deepEqual((await store.listStoppedHandoffPlans()).map(plan => plan.planId), ['recoverable']);
  assert.ok(!reads.includes(oversized));
});

test('raw plan metadata does not hydrate UI completion and observes same-size external rewrites', t => {
  const {dir,store}=createTempStore();t.after(()=>rmSync(dir,{recursive:true,force:true}));
  const file=path.join(dir,'index.jsonl');
  const meta={planId:'metadata-only',conversationId:'first',status:'completed',updatedAt:'2026-10-19T00:00:00Z'};
  writeFileSync(file,JSON.stringify(meta)+'\n');
  writeFileSync(path.join(dir,'metadata-only.json'),'{broken');
  const first=store.listPlanMetadata();assert.equal(first[0].status,'completed');
  first[0].conversationId='forged';assert.equal(store.listPlanMetadata()[0].conversationId,'first');
  const before=statSync(file);meta.conversationId='other';writeFileSync(file,JSON.stringify(meta)+'\n');utimesSync(file,before.atime,before.mtime);
  assert.equal(store.listPlanMetadata()[0].conversationId,'other');
  rmSync(file);assert.deepEqual(store.listPlanMetadata(),[]);
});

test('listEvidenceIndexForPlan returns isolated scoped records in order without reparsing', t => {
  const { dir, store } = createTempStore();
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const first = store.createPlan({title:"first", goal:"first", conversationId:"c1"});
  const second = store.createPlan({title:"second", goal:"second", conversationId:"c2"});
  const file = path.join(dir, first.planId + ".json");
  const legacy = path.join(dir, "evidence-index.jsonl");
  writeFileSync(legacy, "not valid JSON and never read");
  store.recordEvidenceRefs({ planId: first.planId, conversationId: 'c1', evidenceRef: 'ref-a', artifactRefs: ['a1'] });
  store.recordEvidenceRefs({ planId: second.planId, conversationId: 'c2', evidenceRef: 'ref-b', artifactRefs: ['b1'] });
  store.recordEvidenceRefs({ planId: first.planId, conversationId: 'c1', evidenceRef: 'ref-c', artifactRefs: ['c1'] });
  store.recordEvidenceRefs({ conversationId: 'c1', evidenceRef: 'ref-d', artifactRefs: ['d1'] });

  const original = fs.readFileSync;
  let reads = 0;
  t.mock.method(fs, 'readFileSync', (...args) => {
    if (args[0] === file) reads += 1;
    return original(...args);
  });
  syncBuiltinESMExports();
  t.after(() => { t.mock.restoreAll(); syncBuiltinESMExports(); });

  const scoped = store.listEvidenceIndexForPlan({ planId: first.planId, conversationId: 'c1' });
  assert.deepEqual(scoped.map(r => r.evidenceRef), ['ref-a', 'ref-c', 'ref-d']);
  scoped[0].evidenceRef = 'mutated';
  scoped[0].artifactRefs.push('mutated');

  const again = store.listEvidenceIndexForPlan({ planId: first.planId, conversationId: 'c1' });
  assert.deepEqual(again.map(r => r.evidenceRef), ['ref-a', 'ref-c', 'ref-d']);
  assert.deepEqual(again[0].artifactRefs, ['a1']);
  assert.equal(reads, 1, 'repeated scoped reads must share parsed and indexed cache');
});

test('listPlansByConversation only checks UI delivery for plans in the target conversation', t => {
  const seen = [];
  const { dir, store } = createTempStore({
    readUiDelivery: (plan) => { seen.push(plan.planId); return { required: false }; },
  });
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const p1 = store.createPlan({ title: 'one', goal: 'one', conversationId: 'conv-1', tasks: [{ taskId: 't1', title: 't1', status: 'completed' }] });
  const p2 = store.createPlan({ title: 'two', goal: 'two', conversationId: 'conv-2', tasks: [{ taskId: 't2', title: 't2', status: 'completed' }] });
  store.revisePlan(p1.planId, { status: 'completed' });
  store.revisePlan(p2.planId, { status: 'completed' });
  seen.length = 0;

  const listed = store.listPlansByConversation('conv-1');
  assert.deepEqual(listed.map(m => m.planId), [p1.planId]);
  assert.deepEqual(seen, [p1.planId], 'unrelated completed plans must not be hydrated for another conversation');
});
