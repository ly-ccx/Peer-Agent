import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { createReadStream } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { Core, createProject } from './live-golden-path/core.mjs';
import { installFixtures } from './live-golden-path/fixtures.mjs';
import { clean, isolatedRun, isolationChanges, nativeBinary, sandbox, snapshot, stopOrphans, writeReport } from './live-golden-path/isolation.mjs';
import { runLive } from './live-golden-path/live-engines.mjs';
import { startProvider } from './live-golden-path/provider.mjs';
import { matterDelivery } from './live-golden-path/scenarios-matters.mjs';
import { leaseRecovery, verificationAndQueue } from './live-golden-path/scenarios-recovery.mjs';
import { attachments, healing, interruption, permissions, switching } from './live-golden-path/scenarios-turns.mjs';

const repo = fileURLToPath(new URL('../', import.meta.url));
const checks = [
  ['Four engines, model and effort persistence', switching, true],
  ['Context isolation, safe resume and replay fencing', healing, true],
  ['Permissions, tool effects and telemetry', permissions, true],
  ['Stream cancellation and immediate next input', interruption, true],
  ['PNG attachments and exact error presentation', attachments, true],
  ['External Matter control and single logical receipt', matterDelivery, false],
  ['Expired worker lease recovery', leaseRecovery, false],
  ['Independent verifier timeout and queue isolation', verificationAndQueue, false],
];

function git(...args) {
  return execFileSync('git', args, { cwd: repo, encoding: 'utf8' }).trim();
}

async function digest(file) {
  const hash = createHash('sha256');
  for await (const bytes of createReadStream(file)) hash.update(bytes);
  return hash.digest('hex');
}

function headline(error) {
  const detail = value => typeof value === 'string' && /^[\w .-]{1,100}$/.test(value) ? value : undefined;
  const actual = detail(error.actual);
  const expected = detail(error.expected);
  return error.message.split('\n')[0] + (actual && expected ? ` Expected "${expected}", received "${actual}".` : '');
}

async function check(row, verify) {
  const start = performance.now();
  try {
    row.evidence = await verify();
    row.status = 'PASS';
  } catch (error) {
    row.status = 'FAIL';
    row.error = headline(error);
    row.location = error.stack?.split('\n').find(line => line.includes('/scripts/live-golden-path/'))
      ?.trim().replaceAll(repo, '');
  } finally {
    row.durationMs = Math.round(performance.now() - start);
    console.log(`${row.id} ${row.status} (${row.durationMs} ms) ${row.name}${row.error ? ' · ' + row.error : ''}`);
    if (row.location) console.log(row.location);
  }
}

async function projectCase({ root, binary, provider, cores, abort }, name, options, verify) {
  abort.throwIfAborted();
  const box = await sandbox(root, name, options.peer ? provider.url : undefined);
  const fixtures = options.controlled ? await installFixtures(box) : undefined;
  let core;
  let project;
  const start = async () => {
    abort.throwIfAborted();
    core = new Core(binary, box.workspace, box.env);
    cores.add(core);
    await core.initialize();
  };
  const restart = async (mutate, { crash = false, peer = false } = {}) => {
    if (crash) await core.crash();
    else await core.shutdown();
    cores.delete(core);
    core = null;
    await mutate?.();
    if (peer) {
      box.env.PEER_MODEL_API_KEY = 'synthetic-gate-provider-key';
      box.env.PEER_MODEL_BASE_URL = provider.url;
      box.env.PEER_MODEL_ID = 'gate-peer-model';
    }
    await start();
    project.core = core;
    await core.call('project.bot.hostConfigure', { enabled: true, heartbeatIntervalMs: 100 });
  };
  try {
    await start();
    project = await createProject(core, box.workspace);
    try {
      return await verify({ box, project, provider, fixtures, restart });
    } finally {
      if (fixtures) {
        const failure = (await fixtures.observations()).find(row => row.fixtureError);
        assert.ok(!failure, failure?.fixtureError);
      }
    }
  } finally {
    try {
      await core?.shutdown();
    } finally {
      cores.delete(core);
    }
  }
}

async function main() {
  const flags = process.argv.slice(2);
  assert.ok(flags.length === 0 || (flags.length === 1 && flags[0] === '--live-engines'),
    'Usage: node scripts/live-golden-path-gate.mjs [--live-engines]');
  const live = flags.length === 1;
  const binary = await nativeBinary(repo);
  const report = {
    schemaVersion: 1, startedAt: new Date().toISOString(), head: git('rev-parse', 'HEAD'),
    tree: git('rev-parse', 'HEAD^{tree}'), dirty: Boolean(git('status', '--porcelain')),
    binarySha256: await digest(binary),
    trackA: checks.map(([name], index) => ({ id: `A${index + 1}`, name, status: 'PENDING' })),
    trackB: { id: 'B', name: 'Authenticated third-party CLIs and Peer Control Evidence', status: live ? 'PENDING' : 'NOT_REQUESTED', engines: [] },
    isolation: { id: 'I', name: 'Personal data and temporary process cleanup', status: 'PENDING' },
  };
  const before = await snapshot();
  const root = await isolatedRun();
  const cores = new Set();
  const abort = new AbortController();
  const interrupt = () => {
    abort.abort(Error('Gate interrupted'));
    for (const core of cores) void core.shutdown().catch(() => {});
  };
  process.once('SIGINT', interrupt);
  process.once('SIGTERM', interrupt);
  let provider;
  try {
    provider = await startProvider();
    const run = projectCase.bind(null, { root, binary, provider, cores, abort: abort.signal });
    // Start the 300-second production verifier deadline before the shorter cases.
    const runStep = index => {
      const row = report.trackA[index];
      const [, verify, peer] = checks[index];
      return check(row, () => run(row.id, { peer, controlled: true }, verify));
    };
    const tasks = [runStep(7), (async () => {
      for (let index = 0; index < 7; index++) await runStep(index);
      if (live) await check(report.trackB, () => runLive(run, report.trackB));
    })()];
    await Promise.all(tasks);
  } finally {
    await check(report.isolation, async () => {
      try {
        await provider?.close();
        await stopOrphans(root);
      } finally {
        await clean(root);
      }
      const { changed, externalHostActivity, strictWatched } = isolationChanges(before, await snapshot());
      Object.assign(report.isolation, { changed, externalHostActivity });
      const evidence = {
        kernelWriteGuard: process.platform === 'darwin', strictWatched, externalHostActivity, temporaryDirectoryRemoved: true,
      };
      report.isolation.evidence = evidence;
      assert.equal(changed.length, 0, 'Protected user paths changed during the gate: ' + changed.join(', '));
      return evidence;
    });
    process.removeListener('SIGINT', interrupt);
    process.removeListener('SIGTERM', interrupt);
  }
  report.finishedAt = new Date().toISOString();
  report.trackAPassed = report.trackA.filter(row => row.status === 'PASS').length;
  report.passed = report.trackAPassed === checks.length
    && (!live || report.trackB.status === 'PASS') && report.isolation.status === 'PASS';
  if (process.env.PEER_LIVE_GATE_OUT) {
    const output = await writeReport(process.env.PEER_LIVE_GATE_OUT, JSON.stringify(report, null, 2) + '\n');
    console.log('Report: ' + output);
  }
  console.log(`Track A ${report.trackAPassed}/${checks.length} · Track B ${report.trackB.status} · Isolation ${report.isolation.status}`);
  if (!report.passed) process.exitCode = 1;
}

main().catch(error => {
  console.error(headline(error));
  process.exitCode = 1;
});
