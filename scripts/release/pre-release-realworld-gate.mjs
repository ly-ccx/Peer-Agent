/** macOS shipping-bundle acceptance. Run pnpm release:precheck:realworld --output <new directory>. */
import assert from 'node:assert/strict';
import { execFile, execFileSync, spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { access, mkdir, mkdtemp, readFile, realpath, rm, stat, symlink, writeFile } from 'node:fs/promises';
import { constants } from 'node:fs';
import { availableParallelism, homedir, loadavg, release, userInfo } from 'node:os';
import { basename, dirname, join, resolve, sep } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { setTimeout as wait } from 'node:timers/promises';
import { promisify } from 'node:util';
import { releaseScale, seedDirtyData } from './pre-release-realworld-data.mjs';
import { botActivityFeed, exerciseLiveCodex, prepareCodexHome } from './pre-release-realworld-live.mjs';

const run = promisify(execFile);
const repo = fileURLToPath(new URL('../..', import.meta.url));
const receiptName = 'pre-release-realworld-receipt';
const finderPath = '/usr/bin:/bin:/usr/sbin:/sbin';
const cases = [
  '真包冷启动、生产 IPC 与 Main event-loop',
  '侧栏开合、38px 顶轨与置顶区',
  '设置全页签与双主题用量明细',
  '额度与用量弹窗 7d/30d 与 Esc 焦点恢复',
  'Finder PATH、Node 包装器与真实 Codex 回合',
  '引擎模型联动与跨引擎模型拒绝',
  '200 次键入与中文 IME',
  '真实审批拒绝与实时 Stop 零残留',
  '60 秒热空闲 CPU、RSS、重放与日志',
  '优雅退出零孤儿与双主题证据 SHA-256',
];
const screenshotNames = ['light', 'dark'].flatMap(theme =>
  ['usage-dialog-expanded', 'settings-runtime-finder-path', 'chat-composer-runtime'].map(view => `${view}-${theme}.png`));

export function rejectOverrides(env) {
  const forbidden = Object.keys(env).filter(key => /^PEER_MOCK/i.test(key)
    || /^PEER_.*(?:FIXTURE|STUB)/i.test(key)
    || /^(?:PEER_CORE_BINARY_PATH|PEER_AGENT_PACKAGED_BIN|PEER_CREDENTIAL_HELPER_PATH|ELECTRON_RUN_AS_NODE|VITE_DEV_SERVER_URL)$/.test(key));
  if (forbidden.length) throw Error('Shipping gate refuses overrides: ' + forbidden.join(', '));
}

export function finderEnvironment(home, tmp, username) {
  return { HOME: home, USER: username, LOGNAME: username, TMPDIR: tmp, PATH: finderPath };
}

export function parseOptions(args) {
  const options = { scale: { ...releaseScale }, idleSeconds: 60, reuse: false, output: null, codexHome: null };
  const numbers = { '--plans': ['plans', 2, 10000], '--conversations': ['conversations', 1, 5000], '--outlier-mib': ['outlierMiB', 1, 100],
    '--history-mib': ['historyMiB', 1, 100], '--coordination-mib': ['coordinationMiB', 1, 100] };
  const seen = new Set();
  while (args.length) {
    const flag = args.shift();
    assert.ok(!seen.has(flag), `Duplicate option ${flag}`);
    seen.add(flag);
    if (flag === '--reuse') options.reuse = true;
    else if (flag === '--output' || flag === '--codex-home') {
      const path = args.shift();
      assert.ok(path && !path.startsWith('--'), `${flag} requires a path`);
      if (flag === '--output') options.output = resolve(path);
      else options.codexHome = resolve(path);
    } else if (numbers[flag] || flag === '--idle-seconds') {
      const [key, min, max] = numbers[flag] ?? ['idleSeconds', 2, 300];
      const value = Number(args.shift());
      assert.ok(Number.isInteger(value) && value >= min && value <= max, `Invalid ${flag}`);
      if (flag === '--idle-seconds') options.idleSeconds = value;
      else options.scale[key] = value;
    } else throw Error('Unknown option ' + flag);
  }
  return options;
}

export function releaseSized(options) {
  const floor = { ...releaseScale, outlierMiB: 20, historyMiB: 20 };
  return options.idleSeconds >= 60 && Object.keys(floor).every(key => options.scale[key] >= floor[key]);
}

export function newReceipt(options) {
  const { codexHome, ...publicOptions } = options;
  return { schemaVersion: 1, startedAt: new Date().toISOString(), options: publicOptions,
    platform: { os: process.platform, arch: process.arch, release: release(), logicalCpus: availableParallelism() },
    tests: cases.map((name, index) => ({ id: index + 1, name, status: 'FAIL', checks: [] })),
    screenshots: {}, themes: {}, cleanup: {} };
}

export function recordCheck(receipt, id, check) {
  const test = receipt.tests[id - 1];
  test.checks.push(check);
  test.status = test.checks.every(row => row.passed) ? 'PASS' : 'FAIL';
}

export function finishReceipt(receipt) {
  const themes = new Set(['light', 'dark']);
  for (const id of [3, 4, 6]) {
    const test = receipt.tests[id - 1];
    if ([...themes].some(theme => !test.checks.some(check => check.label === theme))) test.status = 'FAIL';
  }
  const required = { 1: 'Main event-loop and diagnostics', 5: 'authenticated production Codex turn',
    6: 'Core rejects a cross-engine model and live Codex uses its catalog', 8: 'running Codex Stop and managed process tree exit',
    10: 'graceful process exit and all six captures' };
  for (const [id, label] of Object.entries(required)) {
    const test = receipt.tests[Number(id) - 1];
    if (!test.checks.some(check => check.label === label)) test.status = 'FAIL';
  }
  receipt.passed = receipt.tests.filter(row => row.status === 'PASS').length;
  receipt.finishedAt = new Date().toISOString();
  return receipt.passed === 10 && !receipt.fatal;
}

function command(bin, args) {
  return execFileSync(bin, args, { cwd: repo, encoding: 'utf8', timeout: 20_000 }).trim();
}

const sha256 = bytes => createHash('sha256').update(bytes).digest('hex');
const digest = async file => sha256(await readFile(file));
const inTree = (root, path) => path === root || path.startsWith(root + sep);
const errorText = error => String(error?.message ?? error).replace(/\x1b\[[0-9;]*m/g, '');

async function readIfPresent(file) {
  try { return await readFile(file, 'utf8'); } catch (error) {
    if (error.code !== 'ENOENT') throw error;
    return '';
  }
}

async function prepareArtifact(options, output, check) {
  const branch = command('git', ['rev-parse', 'HEAD']);
  const headTree = command('git', ['rev-parse', 'HEAD^{tree}']);
  const dirty = Boolean(command('git', ['status', '--porcelain']));
  const packagingRoot = join(repo, 'dist-electron');
  const buildIdentityFile = join(packagingRoot, 'pre-release-realworld-build.json');
  const prior = options.reuse ? JSON.parse(await readFile(buildIdentityFile, 'utf8')) : null;
  const buildBaseCommit = prior?.buildBaseCommit ?? branch;
  assert.match(buildBaseCommit, /^[a-f0-9]{40}$/);
  // Use the commit that was current at build time so the same source can be
  // measured after it is committed, without reusing a different code tree.
  const paths = [':!scripts/release/pre-release-realworld-*.mjs', ':!AGENTS.md', ':!skills/release-process/SKILL.md'];
  const source = sha256(Buffer.concat([
    Buffer.from(command('git', ['rev-parse', buildBaseCommit + '^{tree}'])),
    Buffer.from(command('git', ['diff', '--binary', buildBaseCommit, '--', '.', ...paths])),
  ]));
  const app = await realpath(join(packagingRoot, `mac-${process.arch}`, 'Peer Agent.app')).catch(error => {
    if (error.code !== 'ENOENT') throw error;
    return join(packagingRoot, `mac-${process.arch}`, 'Peer Agent.app');
  });
  assert.ok(inTree(packagingRoot, app), 'Bundle must be a locally built .app');
  const asar = join(app, 'Contents/Resources/app.asar');
  const binary = join(app, 'Contents/Resources/bin/peer-native');
  const executable = join(app, 'Contents/MacOS/Peer Agent');
  if (!options.reuse) {
    // Do not accidentally discover the user's signing identities or load release credentials.
    const build = spawn('pnpm', ['run', 'pack'], { cwd: repo,
      env: { HOME: homedir(), PATH: process.env.PATH, TMPDIR: '/tmp',
        CSC_IDENTITY_AUTO_DISCOVERY: 'false', CI: 'false' }, stdio: ['ignore', 'pipe', 'pipe'] });
    const log = (await import('node:fs')).createWriteStream(join(output, 'pack.log'), { flags: 'wx' });
    log.on('error', () => build.kill('SIGTERM'));
    build.stdout.pipe(log, { end: false });
    build.stderr.pipe(log, { end: false });
    try {
      const [code, signal] = await once(build, 'exit');
      assert.equal(code, 0, `Packaging failed (${code ?? signal}); see pack.log`);
    } finally {
      log.end();
      await once(log, 'close');
    }
  }
  const version = command('/usr/libexec/PlistBuddy', ['-c', 'Print :CFBundleShortVersionString', join(app, 'Contents/Info.plist')]);
  await access(binary, constants.X_OK);
  await access(executable, constants.X_OK);
  const identity = { source, buildBaseCommit, appAsarSha256: await digest(asar), peerNativeSha256: await digest(binary),
    electronSha256: await digest(executable), version };
  if (options.reuse) assert.deepEqual(prior, identity,
    'Locally built artifact no longer matches its recorded source and digests; rerun without --reuse');
  else await writeFile(buildIdentityFile, JSON.stringify(identity, null, 2));
  const artifact = { ...identity, app, asar, binary, executable, commit: branch, headTree, dirty };
  await check(1, 'artifact', async () => {
    assert.match(command('/usr/bin/file', ['-b', binary]), /Mach-O.*executable/);
    assert.match(command('/usr/bin/file', ['-b', executable]), /Mach-O.*executable/);
    assert.equal(await digest(join(repo, 'target/release/peer-native')), identity.peerNativeSha256,
      'Embedded binary does not match the local release build');
  });
  return artifact;
}

async function until(callback, label, timeout = 10_000) {
  const deadline = performance.now() + timeout;
  do {
    const result = await callback();
    if (result) return result;
    await wait(30);
  } while (performance.now() < deadline);
  throw Error('Timed out: ' + label);
}

async function runDaemon({ artifact, env, home, temp, cwd, logs, action }) {
  const { createPeerCoreClient, readPeerCoreDaemonDescriptor } = await import('../../apps/desktop/electron/main/peer-core-client.mjs');
  const { createWriteStream } = await import('node:fs');
  const log = createWriteStream(logs, { flags: 'wx' });
  const child = spawn(artifact.binary, ['core', '--daemon', '--socket', join(temp, 'rpc.sock')], {
    cwd, env, stdio: ['ignore', 'pipe', 'pipe'],
  });
  const exit = once(child, 'exit');
  void exit.catch(() => {});
  child.stdout.pipe(log, { end: false });
  child.stderr.pipe(log, { end: false });
  let client;
  try {
    await until(() => {
      assert.ok(child.exitCode === null, `Core daemon exited (${child.exitCode})`);
      const desc = readPeerCoreDaemonDescriptor(home);
      return desc?.pid === child.pid && desc;
    }, 'authenticated daemon descriptor');
    client = createPeerCoreClient({ binaryPath: artifact.binary, dataHome: home, transport: 'daemon',
      env, maxRestarts: 0, clientInfo: { name: 'peer-desktop', version: artifact.version } });
    await client.start();
    return await action(client, child.pid);
  } finally {
    if (client) await client.dispose({ shutdownDaemon: true, timeoutMs: 4000 });
    if (child.exitCode === null && child.signalCode === null) child.kill('SIGTERM');
    try { await until(() => child.exitCode !== null || child.signalCode !== null, 'Core daemon shutdown', 4000); }
    catch { child.kill('SIGKILL'); await exit; throw Error('Daemon required forced teardown'); }
    log.end();
    await once(log, 'close');
  }
}

async function installProbeLinks(home) {
  const bin = join(home, '.local/bin');
  await mkdir(bin, { recursive: true });
  const links = {};
  for (const [cli, directory] of [['codex', '.local/bin'], ['claude', '.local/bin'], ['opencode', '.opencode/bin']]) {
    const host = join(homedir(), directory, cli);
    try {
      const target = await realpath(host);
      await access(target, constants.X_OK);
      const isolatedDir = join(home, directory);
      await mkdir(isolatedDir, { recursive: true });
      const isolatedPath = join(isolatedDir, cli);
      await symlink(target, isolatedPath);
      links[cli] = { host, target, isolatedPath };
    } catch (error) {
      if (error.code !== 'ENOENT') throw error;
    }
  }
  return links;
}

export function processRows(text) {
  return text.trim().split('\n').flatMap(line => {
    const m = line.match(/^\s*(\d+)\s+(\d+)\s+(\d+)\s+(\d+)\s+(\S+)\s+(.+)$/);
    if (!m) return [];
    const [, pid, ppid, pgid, rss, time, command] = m;
    const cpuSeconds = time.replace('-', ':').split(':').reverse()
      .reduce((total, unit, index) => total + Number(unit) * [1, 60, 3600, 86400][index], 0);
    return [{ pid: Number(pid), ppid: Number(ppid), pgid: Number(pgid), rssKiB: Number(rss), cpuSeconds, command }];
  });
}
function descendants(rows, parent) {
  const owned = new Set([parent]);
  let count;
  do {
    count = owned.size;
    for (const row of rows) if (owned.has(row.ppid)) owned.add(row.pid);
  } while (owned.size !== count);
  return rows.filter(row => row.pid !== parent && owned.has(row.pid));
}
const processes = async () => processRows((await run('/bin/ps', ['-axww', '-o', 'pid=,ppid=,pgid=,rss=,time=,command='])).stdout);

async function observeProbe(call, daemonPid) {
  let done = false;
  const children = new Map();
  const scan = async () => {
    while (!done) {
      const rows = await processes();
      for (const row of descendants(rows, daemonPid)) children.set(row.pid, row);
      await wait(12);
    }
  };
  const observer = scan();
  const started = performance.now();
  try {
    const result = await call();
    const elapsedMs = performance.now() - started;
    return { result, elapsedMs, children: [...children.values()] };
  } finally {
    done = true;
    await observer;
  }
}

export function longMainStalls(log) {
  return log.split('\n').flatMap(line => {
    const m = line.match(/^\[(?:slow-timer|console|main-block)\].*?\bms=(\d+(?:\.\d+)?)/)
      ?? line.match(/^\[event-loop\].*?\bmax=(\d+(?:\.\d+)?)/);
    return m && Number(m[1]) >= 100 ? [{ ms: Number(m[1]), line }] : [];
  });
}

async function idleSamples({ seconds, desktop, daemonPid, dataHome, coordinationLog, slowTimerLog, signal }) {
  const sample = async () => {
    const rows = await processes();
    const core = rows.find(row => row.pid === daemonPid);
    const main = rows.find(row => row.pid === desktop.info.pid);
    const renderer = rows.filter(row => row.ppid === desktop.info.pid && /--type=renderer\b/.test(row.command));
    assert.ok(core && main && renderer.length > 0, 'Missing live native, main or renderer process');
    return { atMs: performance.now(), core, main, renderer };
  };
  const obligation = join(dataHome, 'logs/obligation.log');
  const before = await Promise.all([readIfPresent(obligation), readIfPresent(slowTimerLog), readFile(coordinationLog, 'utf8')]);
  const samples = [await sample()];
  const end = samples[0].atMs + seconds * 1000;
  while (performance.now() < end) {
    await wait(Math.min(1000, Math.max(1, end - performance.now())), undefined, { signal });
    samples.push(await sample());
  }
  const first = samples[0], last = samples.at(-1);
  const intervalSeconds = (last.atMs - first.atMs) / 1000;
  const metric = (start, finish, series) => ({
    avgSingleCoreCpuPercent: (finish.cpuSeconds - start.cpuSeconds) / intervalSeconds * 100,
    peakRssMiB: Math.max(...series.map(row => row.rssKiB)) / 1024,
  });
  const grouped = rows => ({ cpuSeconds: rows.reduce((sum, row) => sum + row.cpuSeconds, 0),
    rssKiB: rows.reduce((sum, row) => sum + row.rssKiB, 0) });
  assert.deepEqual(last.renderer.map(r => r.pid), first.renderer.map(r => r.pid), 'Renderer restarted during sampling');
  const after = await Promise.all([readIfPresent(obligation), readIfPresent(slowTimerLog), readFile(coordinationLog, 'utf8')]);
  const appended = (oldLog, newLog) => {
    assert.ok(newLog.startsWith(oldLog), 'A diagnostics log rotated during the measurement window');
    return newLog.slice(oldLog.length).split('\n').filter(Boolean);
  };
  return { intervalSeconds, samples: samples.length,
    core: metric(first.core, last.core, samples.map(row => row.core)),
    main: metric(first.main, last.main, samples.map(row => row.main)),
    renderer: metric(grouped(first.renderer), grouped(last.renderer), samples.map(row => grouped(row.renderer))),
    obligationLinesAdded: appended(before[0], after[0]).length,
    slowTimerLinesAdded: appended(before[1], after[1]).length,
    coordinationColdReplayBytes: before[2].split('\n').reduce((total, row) => total + Number(row), 0),
    coordinationReplayBytes: appended(before[2], after[2]).reduce((total, row) => total + Number(row), 0),
  };
}

async function writeReceipts(output, receipt) {
  const n = value => Number.isFinite(value) ? value.toFixed(2) : '未取得';
  const detail = [
    `- 包版本 ${receipt.artifact?.version ?? '未取得'}，内置 Core SHA-256 \`${receipt.artifact?.peerNativeSha256 ?? '未取得'}\`。`,
    `- Finder Codex ${receipt.probes?.codex?.result.version ?? '未取得'}，握手 ${n(receipt.probes?.codex?.elapsedMs)} ms。`,
    `- 冷启 ${n(receipt.desktop?.coldReadyMs)} ms，Main event-loop P95 ${n(receipt.mainEventLoop?.maxWindowP95Ms)} ms，最大 ${n(receipt.mainEventLoop?.maxMs)} ms。`,
    `- 200 键与中文输入法合计 P95 ${n(receipt.typing?.p95Ms)} ms，最大 ${n(receipt.typing?.maxMs)} ms。`,
    `- 空闲 ${n(receipt.idle?.intervalSeconds)} s，Core 单核 CPU ${n(receipt.idle?.core.avgSingleCoreCpuPercent)}%，峰值 RSS ${n(receipt.idle?.core.peakRssMiB)} MiB，协调重放 ${n(receipt.idle?.coordinationReplayBytes)} B。`,
    ...Object.entries(receipt.themes).map(([theme, view]) =>
      `- ${theme} 用量行高 ${n(view.usage?.collapsed?.height)} / ${n(view.usage?.expanded?.height)} / ${n(view.usage?.restored?.height)} px。`),
  ];
  const lines = ['# macOS 发版真包门禁', '', `机审 ${receipt.passed}/10 · ${receipt.artifact?.commit ?? '未取得候选提交'}`, '',
    '| # | 黄金路径 | 机审 | 证据 |', '|---|---|---|---|',
    ...receipt.tests.map(({ id, name, status, checks }) => `| ${id} | ${name} | ${status} | ${
      checks.map(check => check.passed ? check.label : check.label + ' — ' + check.error)
        .join(' / ').replace(/[\r\n]+/g, ' ').replaceAll('|', '\\|') || '未完成'} |`), '',
    ...detail, '',
    ...Object.entries(receipt.screenshots).map(([file, detail]) => `- [${file}](./${file}) · \`${detail.sha256}\``),
    '', '双主题像素终审由发版主理人完成。此回执只记录机审结果。', ''];
  await writeFile(join(output, receiptName + '.json'), JSON.stringify(receipt, null, 2) + '\n', { flag: 'wx' });
  await writeFile(join(output, receiptName + '.md'), lines.join('\n'), { flag: 'wx' });
}

async function main() {
  const args = process.argv.slice(2);
  if (args.includes('--help')) {
    console.log('pnpm release:precheck:realworld --output <new-directory> [--reuse] [--codex-home <signed-in-directory>]\n'
      + 'Diagnostic scale overrides: --plans N --conversations N --outlier-mib N --history-mib N --coordination-mib N --idle-seconds N');
    return;
  }
  const options = parseOptions(args);
  const output = options.output ?? await mkdtemp('/tmp/peer-release-evidence-');
  if (options.output) {
    const parent = await realpath(dirname(output));
    const target = join(parent, basename(output));
    assert.ok(!inTree(await realpath(repo), target), 'Release evidence must stay outside the repository');
    assert.ok(!inTree(join(homedir(), '.peer-agent'), target), 'Evidence must stay outside the personal data home');
    await mkdir(output, { mode: 0o700 });
  }
  const receipt = newReceipt(options);
  const interrupt = new AbortController();
  const onInterrupt = () => interrupt.abort(Error('Release run interrupted'));
  process.once('SIGINT', onInterrupt);
  process.once('SIGTERM', onInterrupt);
  const check = async (id, label, action) => {
    interrupt.signal.throwIfAborted();
    try {
      await action();
      interrupt.signal.throwIfAborted();
      recordCheck(receipt, id, { label, passed: true });
      console.log(`#${id} PASS ${label}`);
    } catch (error) {
      interrupt.signal.throwIfAborted();
      recordCheck(receipt, id, { label, passed: false, error: errorText(error) });
      console.error(`#${id} FAIL ${label}: ${errorText(error)}`);
    }
  };
  let work;
  let codexCopy;
  try {
    rejectOverrides(process.env);
    assert.equal(process.platform, 'darwin', 'This gate requires macOS');
    receipt.artifact = await prepareArtifact(options, output, check);
    work = await realpath(await mkdtemp('/tmp/peer-rg-'));
    const home = join(work, 'home'), tmp = join(work, 'tmp');
    const dataHome = join(home, '.peer-agent'), project = join(work, 'project');
    await Promise.all([mkdir(tmp), mkdir(project), mkdir(dataHome, { recursive: true })]);
    const env = finderEnvironment(home, tmp, userInfo().username);
    codexCopy = join(work, 'codex-home');
    const codexHome = await prepareCodexHome(options.codexHome ?? process.env.PEER_GATE_CODEX_HOME, codexCopy);
    await run('/usr/bin/git', ['init', '--quiet', project], { env: { ...env, GIT_CONFIG_NOSYSTEM: '1' } });
    const mainLog = join(work, 'main-event-loop.jsonl');
    const coordinationLog = join(work, 'coordination-replay.log');
    await writeFile(coordinationLog, '');
    const appEnv = { ...env, PEER_AGENT_HOME: dataHome,
      PEER_RELEASE_REALWORLD_MAIN_LOG: mainLog, PEER_RELEASE_REALWORLD_COORDINATION_LOG: coordinationLog,
      ...(codexHome ? { CODEX_HOME: codexHome } : {}) };
    const artifact = receipt.artifact;
    receipt.environment = { path: env.PATH, variables: Object.keys(env), externalCliLinks: await installProbeLinks(home) };
    receipt.artifact.peerNativeVersion = (await run(artifact.binary, ['--version'], { cwd: project, env })).stdout.trim();
    await check(1, 'package versions', async () => {
      assert.equal(artifact.version, (await readFile(join(repo, 'VERSION'), 'utf8')).trim());
      assert.ok(receipt.artifact.peerNativeVersion.endsWith(' ' + artifact.version), JSON.stringify(receipt.artifact));
    });
    const botName = '发版项目助手';
    let bot;
    await runDaemon({ artifact, env, home: dataHome, temp: tmp, cwd: project, logs: join(output, 'finder-core.log'),
      action: async (client, pid) => {
        bot = await client.request('project.bot.create', { workspacePath: project, displayName: botName, startFamiliarize: false });
        assert.equal(bot.ok, true, JSON.stringify(bot));
        const list = await client.request('runtime.list', {});
        receipt.probes = {};
        for (const kind of list.kinds) {
          const observed = await observeProbe(() => client.request('runtime.probe', { kind }), pid);
          const owned = observed.children.filter(row => /codex|claude|peer-runtime-guardian/.test(row.command));
          receipt.probes[kind] = { result: observed.result, elapsedMs: observed.elapsedMs, children: owned };
        }
        const codex = receipt.probes.codex;
        const expected = receipt.environment.externalCliLinks.codex;
        await check(5, 'runtime.probe', async () => {
          assert.equal(receipt.probes.peer.result.admitted, true);
          assert.deepEqual(Object.keys(env), ['HOME', 'USER', 'LOGNAME', 'TMPDIR', 'PATH']);
          if (expected) {
            assert.equal(codex.result.admitted, true, JSON.stringify(codex.result));
            assert.ok(codex.result.capabilities?.models?.length > 0);
            assert.match(codex.result.version, /^\d+\.\d+\.\d+(?:[-+][\w.-]+)?$/);
            assert.ok(codex.elapsedMs < 2000, `Codex probe ${codex.elapsedMs}ms`);
          }
        });
        await check(5, 'Finder Codex probe and containment', async () => {
          assert.ok(expected, 'A real ~/.local/bin/codex installation is required for release acceptance');
          assert.equal(codex.result.admitted, true, JSON.stringify(codex.result));
          assert.ok(codex.elapsedMs < 2000);
          assert.ok(codex.children.some(row => row.command.includes(expected.isolatedPath)
            || row.command.includes(expected.target) || row.command === '(codex)'), 'The packaged daemon did not visibly start the installed Codex executable');
          const observed = new Set(codex.children.map(row => row.pid));
          const groups = new Set(codex.children.map(row => row.pgid));
          const remaining = await until(async () => {
            const rows = await processes();
            const live = rows.filter(row => observed.has(row.pid) || groups.has(row.pgid));
            return live.length ? null : { live };
          }, 'Codex process tree exit', 3000);
          receipt.cleanup.probeProcessesRemaining = remaining.live;
        });
      } });
    await check(5, 'real Node shebang wrapper', async () => {
      const executable = receipt.environment.externalCliLinks.codex;
      assert.ok(executable, 'Installed Codex is needed for the npm-style launch path');
      const wrapperHome = join(work, 'wrap');
      const wrapperData = join(wrapperHome, '.peer-agent');
      const wrapperBin = join(wrapperHome, '.local/bin');
      await Promise.all([mkdir(wrapperData, { recursive: true }), mkdir(wrapperBin, { recursive: true })]);
      const wrapper = join(wrapperBin, 'codex');
      await symlink(await realpath(process.execPath), join(wrapperBin, 'node'));
      await writeFile(wrapper, '#!/usr/bin/env node\n'
        + 'const result = require("node:child_process").spawnSync(' + JSON.stringify(executable.target)
        + ', process.argv.slice(2), { stdio: "inherit" });\n'
        + 'process.exit(result.status ?? 1);\n', { mode: 0o700, flag: 'wx' });
      await runDaemon({ artifact, env: finderEnvironment(wrapperHome, tmp, userInfo().username), home: wrapperData,
        temp: tmp, cwd: project, logs: join(output, 'finder-wrapper-core.log'), action: async client => {
          const started = performance.now();
          const result = await client.request('runtime.probe', { kind: 'codex' });
          receipt.wrapper = { result, elapsedMs: performance.now() - started, wrapper };
          assert.equal(result.admitted, true, JSON.stringify(result));
          assert.equal(result.version, receipt.probes.codex.result.version);
          assert.ok(result.capabilities?.models?.length > 0);
          assert.ok(receipt.wrapper.elapsedMs < 2000);
        } });
    });
    receipt.data = seedDirtyData({ dataHome, home, bot, scale: options.scale });
    const { openDesktop, closeDesktop, measureTyping, captureDesktopTheme, inspectSidebar, submitCodexFromComposer } = await import('./pre-release-realworld-desktop.mjs');
    const { createPeerCoreClient, readPeerCoreDaemonDescriptor } = await import('../../apps/desktop/electron/main/peer-core-client.mjs');
    const appProfile = join(work, 'profile');
    await mkdir(appProfile);
    const launchedAt = performance.now();
    const desktop = await openDesktop(artifact, appEnv, appProfile).catch(async error => {
      const traces = [
        ['failed-cold-main-event-loop.jsonl', mainLog],
        ['failed-cold-slow-timer.log', join(dataHome, 'diagnostics/slow-timer.log')],
        ['failed-cold-coordination-replay.log', coordinationLog],
      ];
      await Promise.all(traces.map(async ([name, file]) =>
        writeFile(join(output, name), await readIfPresent(file), { flag: 'wx' })));
      throw error;
    });
    let client;
    let exiting = [];
    const activity = botActivityFeed();
    const diagnostics = join(dataHome, 'diagnostics/slow-timer.log');
    try {
      receipt.desktop = desktop.info;
      receipt.desktop.coldReadyMs = performance.now() - launchedAt;
      receipt.desktop.coldLoadAvg = loadavg();
      await check(1, 'packaged preload and daemon', async () => {
        const desc = await until(() => readPeerCoreDaemonDescriptor(dataHome), 'Desktop daemon descriptor');
        const native = (await processes()).find(row => row.pid === desc.pid);
        assert.ok(native?.command.includes(artifact.binary), JSON.stringify(native));
        receipt.desktop.nativePid = desc.pid;
        client = createPeerCoreClient({ dataHome, binaryPath: artifact.binary, env: appEnv, transport: 'daemon',
          maxRestarts: 0, clientInfo: { name: 'peer-desktop', version: artifact.version }, onNotification: activity.observe });
        await client.start();
        const result = await client.request('usage.snapshot', { window: '7d', timezone: 'UTC', localLogs: ['codex'], includeDaily: true });
        receipt.usageFacts = {
          apiActual: result.l1.page.totals.apiActualByCurrency,
          subscriptionEquivalent: result.l2.find(row => row.source === 'codex')?.observation?.page?.totals?.subscriptionEquivalentByCurrency,
        };
      });
      await check(2, 'expanded/collapsed/restored', async () => {
        receipt.sidebar = await inspectSidebar(desktop.page, botName);
      });
      let input = '';
      await check(7, '200 input-to-frame samples and IME', async () => {
        receipt.typing = await measureTyping(desktop, botName);
        input = receipt.typing.input;
        assert.ok(receipt.typing.p95Ms < 16 && receipt.typing.maxMs < 100, JSON.stringify(receipt.typing));
      });
      const screenshot = async (name, bytes, viewport) => {
        assert.ok(screenshotNames.includes(name) && !receipt.screenshots[name]);
        assert.equal(bytes.subarray(0, 8).toString('hex'), '89504e470d0a1a0a');
        assert.equal(viewport.scale, 2, 'Retina screenshot scale required');
        assert.equal(bytes.readUInt32BE(16), viewport.width * 2);
        assert.equal(bytes.readUInt32BE(20), viewport.height * 2);
        const file = join(output, name);
        await writeFile(file, bytes, { flag: 'wx' });
        receipt.screenshots[name] = { sha256: await digest(file), width: viewport.width * 2, height: viewport.height * 2 };
      };
      const capture = theme => captureDesktopTheme({ desktop, theme, name: botName, workspaceId: bot.workspaceId, input,
        codexVersion: receipt.probes.codex?.result.version, screenshot, record: receipt.themes[theme] = {}, check });
      await capture('light');
      await desktop.page.evaluate(() => window.peerAgent.updateSettings({ appearance: { mode: 'dark' } }));
      await desktop.page.reload();
      await capture('dark');
      const codexModels = receipt.probes.codex?.result.capabilities?.models ?? [];
      if (codexHome && client && codexModels.length) {
        await exerciseLiveCodex({ client, bot, conversationId: receipt.themes.dark.composer.conversationId,
          models: codexModels, work: project, dataHome,
          approvalFile: join(project, 'deny-sentinel.txt'), activity, until, check, receipt,
          submitFromComposer: (model, text) => submitCodexFromComposer(desktop.page, model, text),
          inspectOwned: async () => descendants(await processes(), receipt.desktop.nativePid),
          inspectProcesses: processes });
      } else {
        await check(5, 'authenticated production Codex turn', async () => {
          if (codexHome) throw Error('The packaged Core did not have a usable Codex model catalog or connection.');
          throw Error('Codex is not signed in. Use --codex-home or PEER_GATE_CODEX_HOME to supply a signed-in directory.');
        });
        await check(6, 'Core rejects a cross-engine model and live Codex uses its catalog', async () => {
          throw Error('Live Codex traffic was unavailable');
        });
        await check(8, 'running Codex Stop and managed process tree exit', async () => {
          throw Error('Live Codex approval and Stop were unavailable');
        });
      }
      await wait(2_000);
      await check(9, 'hot idle sample and budget', async () => {
        receipt.idle = await idleSamples({ seconds: options.idleSeconds, desktop, daemonPid: receipt.desktop.nativePid,
          dataHome, coordinationLog, slowTimerLog: diagnostics, signal: interrupt.signal });
        assert.ok(releaseSized(options), 'Reduced data or idle duration is diagnostic only');
        assert.ok(receipt.idle.intervalSeconds >= 60);
        assert.ok(receipt.idle.core.avgSingleCoreCpuPercent >= 0 && receipt.idle.core.avgSingleCoreCpuPercent < 1, JSON.stringify(receipt.idle));
        assert.ok(receipt.idle.core.peakRssMiB < 200, JSON.stringify(receipt.idle));
        assert.equal(receipt.idle.obligationLinesAdded, 0);
        assert.equal(receipt.idle.slowTimerLinesAdded, 0);
        assert.ok(receipt.idle.coordinationColdReplayBytes >= receipt.data.coordinationBytes, JSON.stringify(receipt.idle));
        assert.equal(receipt.idle.coordinationReplayBytes, 0);
      });
      await check(1, 'Main event-loop and diagnostics', async () => {
        const [log, eventLoop, replay] = await Promise.all([readIfPresent(diagnostics), readIfPresent(mainLog), readIfPresent(coordinationLog)]);
        await Promise.all([writeFile(join(output, 'slow-timer.log'), log, { flag: 'wx' }),
          writeFile(join(output, 'main-event-loop.jsonl'), eventLoop, { flag: 'wx' }),
          writeFile(join(output, 'coordination-replay.log'), replay, { flag: 'wx' })]);
        receipt.mainStalls = longMainStalls(log);
        const samples = eventLoop.split('\n').filter(Boolean).map(line => JSON.parse(line));
        receipt.mainEventLoop = { intervalMs: 5, windows: samples.length,
          maxWindowP95Ms: Math.max(...samples.map(row => row.p95Ms)),
          maxMs: Math.max(...samples.map(row => row.maxMs)),
          windowsOver100Ms: samples.filter(row => row.maxMs >= 100).length };
        assert.ok(releaseSized(options), 'Reduced data or idle duration is diagnostic only');
        assert.ok(samples.length > 0 && receipt.mainEventLoop.maxWindowP95Ms < 16, JSON.stringify(receipt.mainEventLoop));
        assert.equal(receipt.mainEventLoop.windowsOver100Ms, 0);
        assert.deepEqual(receipt.mainStalls, []);
        receipt.desktop.consoleAndPageErrors = [...desktop.errors];
        assert.deepEqual(receipt.desktop.consoleAndPageErrors, []);
      });
      const rows = await processes();
      exiting = [...descendants(rows, desktop.info.pid), ...rows.filter(row =>
        [desktop.info.pid, receipt.desktop.nativePid].includes(row.pid))];
    } finally {
      try {
        if (client) await client.dispose({ shutdownDaemon: false, timeoutMs: 4000 });
      } finally {
        await closeDesktop(desktop.app);
      }
    }
    await check(10, 'graceful process exit and all six captures', async () => {
      const roles = {
        main: exiting.some(row => row.pid === receipt.desktop.pid),
        core: exiting.some(row => row.pid === receipt.desktop.nativePid),
        renderer: exiting.some(row => /--type=renderer\b/.test(row.command)),
        gpu: exiting.some(row => /--type=gpu-process\b/.test(row.command)),
      };
      assert.ok(Object.values(roles).every(Boolean), JSON.stringify(roles));
      const ownedPids = new Set(exiting.map(row => row.pid));
      const stopped = await until(async () => !(await processes()).some(row => ownedPids.has(row.pid)), 'graceful Desktop shutdown');
      receipt.cleanup.desktopProcessCount = exiting.length;
      receipt.cleanup.desktopExited = stopped;
      assert.deepEqual(Object.keys(receipt.screenshots).sort(), [...screenshotNames].sort());
      for (const [file, screenshot] of Object.entries(receipt.screenshots)) {
        assert.equal(await digest(join(output, file)), screenshot.sha256);
      }
    });
    await check(10, 'clean candidate identity', async () => {
      assert.equal(artifact.dirty, false, 'The candidate must start from a clean commit');
      assert.equal(command('git', ['rev-parse', 'HEAD']), artifact.commit);
      assert.equal(command('git', ['status', '--porcelain']), '', 'The candidate must remain clean throughout the gate');
    });
  } catch (error) {
    receipt.fatal = errorText(error);
    console.error(error.stack);
  } finally {
    if (codexCopy) await rm(codexCopy, { recursive: true, force: true });
    if (work) {
      const active = (await processes()).filter(row => row.pid !== process.pid && row.command.includes(work));
      receipt.cleanup.remaining = active;
      if (active.length) receipt.fatal = 'Isolated processes still active; preserved temporary data at ' + work;
      else await rm(work, { recursive: true });
    }
    const passed = finishReceipt(receipt);
    await writeReceipts(output, receipt);
    console.log(`${receipt.passed}/10 PASS · ${output}`);
    process.off('SIGINT', onInterrupt);
    process.off('SIGTERM', onInterrupt);
    process.exitCode = passed ? 0 : 1;
  }
}

if (import.meta.url === pathToFileURL(process.argv[1] || '').href) {
  await main().catch(error => { console.error(error.message); process.exitCode = 1; });
}
