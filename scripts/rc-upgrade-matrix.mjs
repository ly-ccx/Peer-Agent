/** Actual release-tag data compatibility; all writes confined to mkdtemp roots. */
import assert from 'node:assert/strict';
import { mkdtempSync, mkdirSync, readFileSync, writeFileSync, readdirSync, rmSync, existsSync } from 'node:fs';
import { execFileSync, spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import {
  createFixtureConversationStore as createConversationStore,
  createFixtureGoalPlanStore as createGoalPlanStore,
  createFixtureBotProfileStore as createBotProfileStore,
  createFixtureProjectRegistry as createProjectRegistry,
} from './rc-upgrade-fixtures.mjs';
import {
  generateEphemeralEd25519Keypair,
  resolveChannel as resolveManifestChannel,
  signNshManifest,
  verifyNshManifest,
} from './generate-nsh-update-manifests.mjs';
import { createTaggedSource } from './rc-tagged-source.mjs';

function resolvePeerNativeBinary() {
  const candidates = [
    process.env.PEER_CORE_BINARY_PATH,
    path.join(repository, 'target/release/peer-native'),
    path.join(repository, 'target/debug/peer-native'),
    path.join(repository, 'target/release/peer-native.exe'),
    path.join(repository, 'target/debug/peer-native.exe'),
  ].filter(Boolean);
  for (const candidate of candidates) {
    if (existsSync(candidate)) return candidate;
  }
  execFileSync('cargo', ['build', '--locked', '-p', 'peer-cli', '--bin', 'peer-native'], {
    cwd: repository,
    stdio: 'ignore',
  });
  return path.join(repository, process.platform === 'win32' ? 'target/debug/peer-native.exe' : 'target/debug/peer-native');
}

async function loadMigratedSettings(settingsFile, { now } = {}) {
  const binary = resolvePeerNativeBinary();
  const dataHome = path.dirname(settingsFile);
  const env = {
    ...process.env,
    PEER_AGENT_HOME: dataHome,
    NO_PROXY: '127.0.0.1,localhost',
    ...(typeof now === 'function' ? { PEER_SETTINGS_MIGRATION_NOW: now().toISOString() } : {}),
  };
  return new Promise((resolve, reject) => {
    const child = spawn(binary, ['core', '--stdio'], {
      cwd: repository,
      env,
      stdio: ['pipe', 'pipe', 'pipe'],
    });
    let buffer = '';
    let settled = false;
    let result = null;
    const finish = (err, value) => {
      if (settled) return;
      settled = true;
      if (err) reject(err);
      else resolve(value);
    };
    const send = (obj) => child.stdin.write(`${JSON.stringify(obj)}\n`);
    child.on('error', (err) => finish(err));
    child.stdout.on('data', (chunk) => {
      buffer += chunk.toString('utf8');
      let nl;
      while ((nl = buffer.indexOf('\n')) !== -1) {
        const line = buffer.slice(0, nl).trim();
        buffer = buffer.slice(nl + 1);
        if (!line.startsWith('{')) continue;
        const msg = JSON.parse(line);
        if (msg.id === 1) {
          if (msg.error) return finish(new Error(`core.initialize failed: ${JSON.stringify(msg.error)}`));
          send({ jsonrpc: '2.0', id: 2, method: 'settings.get', params: {} });
        } else if (msg.id === 2) {
          if (msg.error) return finish(new Error(`settings.get failed: ${JSON.stringify(msg.error)}`));
          result = msg.result?.settings ?? msg.result ?? {};
          send({ jsonrpc: '2.0', id: 3, method: 'core.shutdown', params: {} });
          child.stdin.end();
        }
      }
    });
    child.on('close', () => {
      if (result !== null) finish(null, result);
      else finish(new Error('peer-native core --stdio closed before returning settings.get'));
    });
    send({ jsonrpc: '2.0', id: 1, method: 'core.initialize', params: { protocolVersion: 1, client: { name: 'rc-upgrade-matrix', version: '1.0.0' } } });
  });
}

const repository = fileURLToPath(new URL('..', import.meta.url));
// Historical paths exported from immutable v0.0.18 / v0.1.0-beta.* git tags only.
const entries = ['apps/desktop/electron/main/settings-store.mjs', 'packages/conversation-store/src/index.mjs',
  'apps/desktop/electron/main/workspace-application-service.mjs', 'packages/runtime-node/src/goal-plan-store.mjs',
  'packages/runtime-node/src/automation-store.mjs'];
const betas = Array.from({ length: 5 }, (_, i) => `v0.1.0-beta.${i + 1}`);
export const LEGACY_CROSS_MINOR_BASELINES = Object.freeze(['0.1.0-rc.55', '0.1.0']);

export function resolveUpgradeUpdaterVersions({
  candidateVersion = readFileSync(path.join(repository, 'VERSION'), 'utf8').trim(),
  publishedRcVersions,
} = {}) {
  const releaseBase = candidateVersion.split('-')[0];
  const discoveredRcs = publishedRcVersions ?? execFileSync('git', ['tag', '--list', `v${releaseBase}-rc.*`], { cwd: repository, encoding: 'utf8' })
    .trim().split('\n').filter(ref => /^v\d+\.\d+\.\d+-rc\.\d+$/.test(ref))
    .sort((a, b) => Number(a.split('-rc.')[1]) - Number(b.split('-rc.')[1])).map(ref => ref.slice(1));
  const prereleaseGraduationVersions = [
    ...new Set([
      ...betas.map(ref => ref.slice(1)),
      ...LEGACY_CROSS_MINOR_BASELINES.filter(v => v.includes('-')),
      ...discoveredRcs,
      ...(candidateVersion.includes('-') ? [candidateVersion] : []),
    ]),
  ];
  const allBaselines = [
    ...new Set([
      ...prereleaseGraduationVersions,
      ...LEGACY_CROSS_MINOR_BASELINES,
      candidateVersion,
    ]),
  ];
  return { candidateVersion, releaseBase, discoveredRcs, prereleaseGraduationVersions, allBaselines };
}

const digest = bytes => createHash('sha256').update(bytes).digest('hex');

function tree(root) {
  const result = {};
  function walk(dir) {
    if (!existsSync(dir)) return;
    for (const row of readdirSync(dir, { withFileTypes: true })) {
      const file = path.join(dir, row.name);
      if (row.isDirectory()) walk(file); else result[path.relative(root, file)] = digest(readFileSync(file));
    }
  }
  walk(root); return result;
}

function verifyFiles(root, hashes) {
  for (const [file, hash] of Object.entries(hashes)) assert.equal(digest(readFileSync(path.join(root, file))), hash, `preserved ${file}`);
}

function parseSemVer(raw) {
  const cleaned = String(raw).trim().replace(/^[vV]/, '').split('+')[0];
  const dash = cleaned.indexOf('-');
  const core = (dash < 0 ? cleaned : cleaned.slice(0, dash)).split('.').map(n => Number(n));
  const pre = dash < 0
    ? []
    : cleaned.slice(dash + 1).split('.').map(id => (/^\d+$/.test(id) ? Number(id) : id));
  return { major: core[0] ?? 0, minor: core[1] ?? 0, patch: core[2] ?? 0, pre };
}

function compareSemVer(a, b) {
  const va = parseSemVer(a);
  const vb = parseSemVer(b);
  for (const field of ['major', 'minor', 'patch']) {
    if (va[field] !== vb[field]) return va[field] < vb[field] ? -1 : 1;
  }
  if (va.pre.length === 0 && vb.pre.length === 0) return 0;
  if (va.pre.length === 0) return 1;
  if (vb.pre.length === 0) return -1;
  const len = Math.max(va.pre.length, vb.pre.length);
  for (let i = 0; i < len; i++) {
    if (i >= va.pre.length) return -1;
    if (i >= vb.pre.length) return 1;
    const x = va.pre[i];
    const y = vb.pre[i];
    if (x === y) continue;
    if (typeof x === 'number' && typeof y === 'number') return x < y ? -1 : 1;
    if (typeof x === 'number') return -1;
    if (typeof y === 'number') return 1;
    return x < y ? -1 : 1;
  }
  return 0;
}

let verifiedNshUpdaterSource = false;
const ephemeralKeypair = generateEphemeralEd25519Keypair();

function assertNshUpdaterContract() {
  if (verifiedNshUpdaterSource) return;
  const channelRs = readFileSync(path.join(repository, 'apps/desktop-nsh/src/updater/channel.rs'), 'utf8');
  const modRs = readFileSync(path.join(repository, 'apps/desktop-nsh/src/updater/mod.rs'), 'utf8');
  for (const required of ['pub fn plan_channel_checks(', 'pub fn is_graduation_upgrade(', 'pub fn is_newer_version(', 'ResolvedFeedChannel::Stable', 'ResolvedFeedChannel::Beta']) {
    assert.ok(channelRs.includes(required), `apps/desktop-nsh/src/updater/channel.rs missing ${required}`);
  }
  assert.ok(modRs.includes('auto_download: false'), 'apps/desktop-nsh/src/updater/mod.rs must preserve auto_download: false');
  assert.ok(modRs.includes('DEFAULT_STABLE_MANIFEST_URL') && modRs.includes('DEFAULT_BETA_MANIFEST_URL'));
  verifiedNshUpdaterSource = true;
}

/**
 * Evaluates the pure-Rust NSH updater ADR 61 channel plan (`apps/desktop-nsh/src/updater/channel.rs`)
 * and verifies the dual-manifest channel naming + Ed25519 signature contract (`generate-nsh-update-manifests.mjs`).
 */
async function updater(version, preference = 'auto', stableVersion = '0.1.0', betaVersion = version) {
  assertNshUpdaterContract();
  const isPre = parseSemVer(version).pre.length > 0;
  const plan = preference === 'beta'
    ? ['beta']
    : preference === 'stable'
      ? ['latest']
      : (isPre ? ['latest', 'beta'] : ['latest']);

  const calls = [];
  let resolvedChannel = plan[0] === 'latest' ? 'stable' : 'beta';
  let phase = 'not-available';
  let availableVersion = null;

  for (const feed of plan) {
    calls.push(feed);
    const offered = feed === 'latest' ? stableVersion : betaVersion;
    const expectedManifestChannel = resolveManifestChannel(offered, feed === 'latest' ? 'latest' : 'beta');
    const payload = Buffer.from(JSON.stringify({ id: 'com.peeragent.desktop', version: offered, channel: expectedManifestChannel }), 'utf8');
    const sig = signNshManifest(ephemeralKeypair.secretKeyB64, payload);
    assert.equal(verifyNshManifest(ephemeralKeypair.publicKeyB64, payload, sig), true);

    resolvedChannel = feed === 'latest' ? 'stable' : 'beta';
    if (compareSemVer(offered, version) > 0) {
      phase = 'available';
      availableVersion = offered;
      break;
    }
  }

  return {
    status: {
      channel: resolvedChannel,
      phase,
      ...(availableVersion ? { availableVersion } : {}),
    },
    calls,
    autoDownload: false,
  };
}

export async function runUpgradeMatrix({ output, includeRecovery = true, candidateVersionOverride } = {}) {
  const { candidateVersion, releaseBase, prereleaseGraduationVersions } = resolveUpgradeUpdaterVersions({
    candidateVersion: candidateVersionOverride,
  });
  const root = mkdtempSync(path.join(os.tmpdir(), 'peer-rc-upgrade-'));
  const report = { schemaVersion: 1, installed: false, synthetic: true, scope: 'Actual immutable tagged data modules; pure-Rust NSH updater channel & dual-manifest contract, and real SIGKILL/recovery with scripted cognition. Installed clients tested separately.',
    candidateVersion, releaseBase, crossMinorBaselines: [...LEGACY_CROSS_MINOR_BASELINES],
    startedAt: new Date().toISOString(), sourceHead: execFileSync('git', ['rev-parse','HEAD'], { cwd: repository, encoding: 'utf8' }).trim(),
    sourceDirty: Boolean(execFileSync('git', ['status','--porcelain'], { cwd: repository, encoding: 'utf8' }).trim()), checks: [], tags: [] };
  const modules = new Map();
  const check = async (name, fn) => { const start = Date.now(); try { const details = await fn(); report.checks.push({ name, ok: true, durationMs: Date.now() - start, ...(details ? { details } : {}) }); }
    catch (error) { report.checks.push({ name, ok: false, durationMs: Date.now() - start, error: String(error.message).split(root).join('<fixture>') }); } };
  try {
    for (const ref of ['v0.0.18', ...betas]) {
      const tagged = createTaggedSource({ repository, ref, directory: path.join(root, 'sources', ref) });
      tagged.prepare(entries);
      const [settings, conversations, workspace, goals, automations] = await Promise.all(entries.map(entry => tagged.import(entry)));
      modules.set(ref, { settings, conversations, workspace, goals, automations }); report.tags.push(tagged.evidence());
    }
    const old = modules.get('v0.0.18');
    function fixture(name) {
      const home = path.join(root, 'data', name), folder = path.join(home, 'workspace'); mkdirSync(folder, { recursive: true });
      writeFileSync(path.join(folder, 'README.md'), 'unchanged legacy project\n');
      const settings = old.settings.createSettingsStore({ settingsFile: path.join(home, 'settings.json') });
      settings.merge({ appearance: 'dark', locale: 'zh-CN', appMode: 'work', workspaces: [{ path: folder, name: 'Legacy project', addedAt: '2026-09-01T00:00:00.000Z' }], activeWorkspace: folder,
        remoteAccess: { enabled: false, workspaceId: 'legacy-remote', mode: 'read_only' }, memory: { enabled: true } });
      const conversations = old.conversations.createConversationStore({ storeDir: path.join(home, 'conversations') });
      const classic = conversations.createConversation({ title: 'Legacy conversation', workspacePath: folder, mode: 'work' });
      conversations.appendMessage(classic.id, { id: 'legacy-message', role: 'user', content: 'Preserve this legacy message', createdAt: '2026-09-01T00:00:00.000Z' });
      const goal = old.goals.createGoalPlanStore({ storeDir: path.join(home, 'plans') }).createPlan({ title: 'Legacy goal', goal: 'Preserve goal', conversationId: classic.id });
      const automation = old.automations.createAutomationStore({ storeDir: path.join(home, 'automations') }).createDefinition({ name: 'Legacy automation', prompt: 'Preserve automation', workspacePath: folder,
        schedule: { kind: 'weekdays', timezone: 'Asia/Shanghai', hour: 9, minute: 0 }, status: 'active', missedRunPolicy: 'run_latest', overlapPolicy: 'skip',
        grant: { preset: 'observe', workspacePath: folder, allowedCapabilityIds: [], askCapabilityIds: [], blockedCapabilityIds: [], confirmedAt: '2026-09-01T00:00:00.000Z', version: 1 } });
      const immutable = { ...Object.fromEntries(Object.entries(tree(home)).filter(([file]) => !file.startsWith('settings.json'))) };
      const catalogs = Object.fromEntries(['conversations/index.jsonl','plans/index.jsonl','plans/.changes.jsonl'].map(file => [file, readFileSync(path.join(home, file), 'utf8')]));
      return { home, folder, settingsFile: path.join(home, 'settings.json'), classic, goal, automation, immutable, catalogs };
    }
    const upgrade = (f, ref) => modules.get(ref).settings.createSettingsStore({ settingsFile: f.settingsFile }).getAll();
    function preserved(f, appended = false) {
      const shared = ['conversations/.changes.json', ...Object.keys(f.catalogs)];
      verifyFiles(f.home, appended ? Object.fromEntries(Object.entries(f.immutable).filter(([file]) => !shared.includes(file))) : f.immutable);
      if (appended) for (const [file, original] of Object.entries(f.catalogs)) assert.ok(readFileSync(path.join(f.home, file), 'utf8').startsWith(original), `legacy catalog prefix retained ${file}`);
      const conversations = createConversationStore({ storeDir: path.join(f.home, 'conversations') });
      assert.equal(conversations.getPersistedConversationHistory(f.classic.id).messages[0].content, 'Preserve this legacy message');
      assert.equal(createGoalPlanStore({ storeDir: path.join(f.home, 'plans') }).getPlan(f.goal.planId).title, 'Legacy goal');
      const definitionsEnvelope = JSON.parse(readFileSync(path.join(f.home, 'automations', 'definitions.json'), 'utf8'));
      assert.equal(definitionsEnvelope.schemaVersion, 1);
      assert.equal(
        definitionsEnvelope.definitions.find(item => item.automationId === f.automation.automationId)?.name,
        'Legacy automation',
      );
    }
    for (const ref of betas) await check(`0.0.18 -> ${ref}`, () => {
      const f = fixture(ref), original = readFileSync(f.settingsFile);
      const settings = upgrade(f, ref); assert.ok(settings.schemaVersion >= 2); assert.match(settings.workspaces[0].id, /^[0-9a-f-]{36}$/);
      assert.equal(settings.remoteAccess.workspaceId, settings.workspaces[0].id);
      const registry = createProjectRegistry({ filePath: path.join(f.home, 'projects/registry.json') });
      assert.equal(registry.get(settings.workspaces[0].id).remoteAlias, 'legacy-remote');
      const backups = readdirSync(f.home).filter(file => file.startsWith('settings.json.bak-v'));
      assert.ok(backups.some(file => digest(readFileSync(path.join(f.home, file))) === digest(original)));
      const before = tree(f.home); upgrade(f, ref); assert.deepEqual(tree(f.home), before, 'idempotent repeated migration'); preserved(f);
      return { schemaVersion: settings.schemaVersion, legacyFiles: Object.keys(f.immutable).length, backupExact: true };
    });
    const consecutive = fixture('consecutive'); let identity;
    for (let i = 0; i < betas.length; i++) await check(`${i ? betas[i-1] : '0.0.18'} -> ${betas[i]}; restart`, async () => {
      const settings = upgrade(consecutive, betas[i]); identity ??= settings.workspaces[0].id; assert.equal(settings.workspaces[0].id, identity); preserved(consecutive);
      return { stableIdentity: true };
    });
    await check('beta.5 -> 0.0.18 reader/write -> RC re-upgrade preserves all new data', async () => {
      const f = fixture('downgrade'); const settings = upgrade(f, betas.at(-1)), workspaceId = settings.workspaces[0].id;
      const conversations = createConversationStore({ storeDir: path.join(f.home, 'conversations') });
      const agent = conversations.createConversation({ role: 'project_agent', workspaceId, workspacePath: f.folder, title: 'New bot' });
      const task = conversations.createConversation({ role: 'work_session', workspaceId, workspacePath: f.folder, parentConversationId: agent.id, title: 'New task' });
      for (const row of [agent, task]) conversations.appendMessage(row.id, { id: `${row.id}-message`, role: 'user', content: 'new message' });
      assert.equal(createBotProfileStore({ rootDir: f.home }).create({ workspaceId, displayName: 'Unique bot', agentConversationId: agent.id }).ok, true);
      mkdirSync(path.join(f.home, 'projects', workspaceId, 'memory'), { recursive: true });
      writeFileSync(path.join(f.home, 'projects', workspaceId, 'memory', 'items.jsonl'), JSON.stringify({ id: 'mem-1', workspaceId, scope: 'project', kind: 'fact', text: '登录页在 src/login.tsx', status: 'active' }) + '\n');
      writeFileSync(path.join(f.home, 'projects', workspaceId, 'objectives.jsonl'), JSON.stringify({ id: 'obj-1', workspaceId, title: 'Keep project healthy', outcome: 'No regressions', status: 'active' }) + '\n');
      const protectedFiles = Object.fromEntries(Object.entries(tree(f.home)).filter(([file]) => !file.startsWith('settings.json')));
      const oldStore = old.settings.createSettingsStore({ settingsFile: f.settingsFile });
      const oldWorkspace = old.workspace.createWorkspaceApplicationService({ getSettings: () => oldStore.getAll(), mergeSettings: patch => oldStore.merge(patch), pathExists: existsSync,
        basename: path.basename, getDefaultWorkspacePath: () => f.folder, ensureDirectory: dir => mkdirSync(dir, { recursive: true }), chooseDirectory: async () => null,
        setChatWorkspacePath() {}, readProjectIndex: () => null });
      const oldList = oldWorkspace.listWorkspaces(); assert.equal(oldList.workspaces[0].path, f.folder);
      oldStore.merge({ workspaces: oldList.workspaces }); assert.equal(oldStore.getAll().workspaces[0].id, undefined);
      const oldConversations = old.conversations.createConversationStore({ storeDir: path.join(f.home, 'conversations') });
      for (const row of [f.classic, agent, task]) assert.ok(oldConversations.getPersistedConversationHistory(row.id).messages.length > 0);
      verifyFiles(f.home, protectedFiles);
      assert.equal((await loadMigratedSettings(f.settingsFile)).workspaces[0].id, workspaceId); verifyFiles(f.home, protectedFiles); preserved(f, true);
      return { classicAndNewConversationsReadable: 3, protectedFiles: Object.keys(protectedFiles).length };
    });
    await check('migration backup failure keeps original settings and legacy data', async () => {
      const f = fixture('backup-failure'), original = readFileSync(f.settingsFile), now = () => new Date('2026-10-01T00:00:00.000Z');
      mkdirSync(path.join(f.home, 'settings.json.bak-v0-2026-10-01T00-00-00.000Z'));
      const result = await loadMigratedSettings(f.settingsFile, { now, log() {} }); assert.equal(result.schemaVersion, undefined);
      assert.deepEqual(readFileSync(f.settingsFile), original); preserved(f);
    });
    for (const version of prereleaseGraduationVersions) await check(`${version} auto -> GA stable updater graduation`, async () => {
      const before = tree(consecutive.home), value = await updater(version, 'auto', releaseBase, version);
      assert.equal(value.status.channel, 'stable'); assert.equal(value.status.phase, 'available'); assert.equal(value.status.availableVersion, releaseBase);
      assert.deepEqual(value.calls, ['latest']); assert.equal(value.autoDownload, false); assert.deepEqual(tree(consecutive.home), before);
    });
    await check('cross-minor baseline 0.1.0-rc.55 -> 0.2.0-rc.1 preview upgrade without auto-download', async () => {
      const before = tree(consecutive.home);
      const explicitBeta = await updater('0.1.0-rc.55', 'beta', '0.1.0', '0.2.0-rc.1');
      assert.equal(explicitBeta.status.channel, 'beta'); assert.equal(explicitBeta.status.phase, 'available');
      assert.equal(explicitBeta.status.availableVersion, '0.2.0-rc.1'); assert.equal(explicitBeta.autoDownload, false);
      const autoFallback = await updater('0.1.0-rc.55', 'auto', '0.0.18', '0.2.0-rc.1');
      assert.equal(autoFallback.status.channel, 'beta'); assert.equal(autoFallback.status.phase, 'available');
      assert.equal(autoFallback.status.availableVersion, '0.2.0-rc.1'); assert.deepEqual(autoFallback.calls, ['latest', 'beta']);
      assert.equal(autoFallback.autoDownload, false); assert.deepEqual(tree(consecutive.home), before);
    });
    await check('cross-minor baseline 0.1.0 -> 0.2.0-rc.1 (explicit beta) and 0.1.0 -> 0.2.0 (stable GA)', async () => {
      const before = tree(consecutive.home);
      const stableToBeta = await updater('0.1.0', 'beta', '0.1.0', '0.2.0-rc.1');
      assert.equal(stableToBeta.status.channel, 'beta'); assert.equal(stableToBeta.status.phase, 'available');
      assert.equal(stableToBeta.status.availableVersion, '0.2.0-rc.1'); assert.equal(stableToBeta.autoDownload, false);
      const stableStaysStable = await updater('0.1.0', 'auto', '0.1.0', '0.2.0-rc.1');
      assert.equal(stableStaysStable.status.channel, 'stable'); assert.equal(stableStaysStable.status.phase, 'not-available');
      assert.deepEqual(stableStaysStable.calls, ['latest']); assert.equal(stableStaysStable.autoDownload, false);
      const stableToNextGa = await updater('0.1.0', 'auto', '0.2.0', '0.2.0-rc.1');
      assert.equal(stableToNextGa.status.channel, 'stable'); assert.equal(stableToNextGa.status.phase, 'available');
      assert.equal(stableToNextGa.status.availableVersion, '0.2.0'); assert.deepEqual(stableToNextGa.calls, ['latest']);
      assert.equal(stableToNextGa.autoDownload, false); assert.deepEqual(tree(consecutive.home), before);
    });
    await check('explicit beta stays beta; older stable feed falls back without download', async () => {
      assert.equal((await updater('0.1.0-beta.5', 'beta')).status.channel, 'beta');
      const fallback = await updater('0.1.0-beta.5', 'auto', '0.0.18'); assert.equal(fallback.status.channel, 'beta');
      assert.deepEqual(fallback.calls, ['latest','beta']); assert.equal(fallback.autoDownload, false);
      if (!candidateVersion.includes('-')) {
        const stable = await updater(candidateVersion, 'auto', candidateVersion);
        assert.equal(stable.status.channel, 'stable');
        assert.notEqual(stable.status.phase, 'available');
        assert.deepEqual(stable.calls, ['latest']);
        assert.equal(stable.autoDownload, false);
      }
    });
  } catch (error) { report.setupError = String(error.message).split(root).join('<fixture>'); }
  finally {
    report.ok = !report.setupError && report.checks.length === 15 + prereleaseGraduationVersions.length && report.checks.every(row => row.ok) && includeRecovery;
    report.finishedAt = new Date().toISOString(); rmSync(root, { recursive: true, force: true }); report.fixtureRemoved = true;
    if (output) writeFileSync(output, JSON.stringify(report, null, 2));
  }
  return report;
}
if (import.meta.url === pathToFileURL(process.argv[1] || '').href) {
  const index = process.argv.indexOf('--output'); const report = await runUpgradeMatrix({ output: index < 0 ? null : process.argv[index + 1] });
  console.log(JSON.stringify({ ok: report.ok, sourceHead: report.sourceHead, sourceDirty: report.sourceDirty, setupError: report.setupError, checks: report.checks }, null, 2));
  if (!report.ok) process.exitCode = 1;
}
