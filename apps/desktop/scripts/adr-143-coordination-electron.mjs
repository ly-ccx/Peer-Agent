import { setBotTheme } from './bot-theme-settings.mjs';
import assert from 'node:assert/strict';
import { mkdtempSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { launchElectronTest } from './electron-test-launch.mjs';
import { createConversationStore } from '@peer-agent/conversation-store';
import { createBotLifecycle, createMemoryStore, createProjectRegistry } from '@peer-agent/runtime-node';
import { CredentialHelperClient, createSubprocessCredentialTransport } from '@peer-agent/credential-helper';
import { createLlmConfigStore } from '../electron/main/llm-config-store.mjs';
import { writeBotShellHistory } from './seed-bot-shell-home.mjs';
import { openWorkPanel, workPanelSessionEntry } from './bot-work-panel-checks.mjs';
import { selectBotByName } from './bot-reply-details-checks.mjs';
import { scenarios, startCoordinationModelFixture } from './adr-143-coordination-model-fixture.mjs';

const desktop = fileURLToPath(new URL('..', import.meta.url));
const source = path.resolve(desktop, '../..');
const artifacts = path.resolve(process.argv[2] ?? '/tmp/adr143-phase2');
mkdirSync(artifacts, { recursive: true });
const root = mkdtempSync(path.join(artifacts, 'electron-'));
const screenshots = path.join(artifacts, 'screenshots');
const home = path.join(root, 'data');
const userData = path.join(root, 'chromium');
const tmp = path.join(root, 'tmp');
const project = path.join(root, 'release-checklist');
for (const directory of [screenshots, home, userData, tmp, project]) mkdirSync(directory, { recursive: true });

const binary = path.join(source, 'target/release', process.platform === 'win32' ? 'peer-native.exe' : 'peer-native');
const vault = path.join(source, 'target/debug/examples', process.platform === 'win32' ? 'vault-fixture.exe' : 'vault-fixture');
const model = await startCoordinationModelFixture();
let electron;
let page;
let closing = false;
const diagnostics = [];
const report = { isolatedDataHome: home, checks: [], screenshots: [] };

function seed() {
  writeFileSync(path.join(project, 'README.md'), '# Release checklist\n\nVerified release marker RC_FIXTURE_OK.\n');
  execFileSync('git', ['init', '-q', '-b', 'main', project]);
  execFileSync('git', ['add', '--', 'README.md'], { cwd: project });
  execFileSync('git', ['-c', 'user.name=Coordination fixture', '-c', 'user.email=fixture@example.invalid',
    '-c', 'commit.gpgsign=false', '-c', 'core.hooksPath=/dev/null', 'commit', '-qm', 'Seed the release checklist'], { cwd: project });
  const registry = createProjectRegistry({ filePath: path.join(home, 'projects/registry.json') });
  const conversations = createConversationStore({ storeDir: path.join(home, 'conversations') });
  const lifecycle = createBotLifecycle({ rootDir: home, registry, conversationStore: conversations, memoryStore: createMemoryStore({ rootDir: home }) });
  const bot = registry.ensureForPath(project);
  const result = lifecycle.ensureBot(bot.workspaceId);
  assert.equal(result.ok, true);
  const conversationId = result.profile.agentConversationId;
  const createdAt = new Date().toISOString();
  writeBotShellHistory(home, conversationId, Array.from({ length: 100 }, (_, index) => ({
    id: 'smoke-history-' + index, role: index % 2 ? 'assistant' : 'user', kind: index % 2 ? 'agent_reply' : 'user_input',
    content: index % 2 ? `Release checkpoint ${index}. The rollout checklist has been updated.` : `Check the release milestone ${index}.`, createdAt,
  })));
  writeFileSync(path.join(home, 'settings.json'), JSON.stringify({
    schemaVersion: 3, locale: 'en-US', projectAgent: { shell: 'bots', shellIntroDismissed: true },
    workspaces: [{ id: bot.workspaceId, path: project, name: path.basename(project) }], activeWorkspace: project,
  }));
  writeFileSync(path.join(home, '.native-cli-fixture'), 'isolated');
  writeFileSync(path.join(home, '.synthetic-vault-key'), Buffer.alloc(32, 17), { mode: 0o600 });
  const models = createLlmConfigStore({
    configFile: path.join(home, 'llm-providers.json'),
    credentialClient: new CredentialHelperClient(createSubprocessCredentialTransport({ explicitPath: vault, dataHome: home })),
    providerFetch: () => { throw Error('Only the loopback fixture is authorized'); },
  });
  models.addProvider({ provider: 'openai', groupId: 'adr143-fixture', model: 'adr143-fixture',
    modelLabel: 'Coordination fixture', name: 'Loopback coordination fixture', apiKey: 'fixture-only',
    baseUrl: model.url, wireOverride: 'openai-chat', metadataSource: 'custom' });
  return { ...bot, conversationId };
}
let bot;

async function until(label, read, accept = Boolean, timeoutMs = 35000) {
  const deadline = Date.now() + timeoutMs;
  let observed;
  while (Date.now() < deadline) {
    assert.deepEqual(model.errors, []);
    observed = await read();
    if (accept(observed)) return observed;
    await new Promise(resolve => setTimeout(resolve, 80));
  }
  throw new Error(`${label} timed out. Last observation: ${JSON.stringify(observed)}`);
}

async function launch() {
  const entry = path.join(root, 'entry.mjs');
  const version = JSON.parse(readFileSync(path.join(desktop, 'package.json'), 'utf8')).version;
  writeFileSync(entry, `
    import { app, BrowserWindow, ipcMain } from 'electron';
    const reads = [];
    const held = new Map();
    let pauseNext;
    globalThis.adr143LogReads = {
      reads, held, pause: sessionId => { pauseNext = sessionId; },
      publishChange: workspaceId => BrowserWindow.getAllWindows().forEach(window => {
        window.webContents.send('project-agent:changed', { workspaceIds: [workspaceId] });
      }),
      release: sessionId => held.get(sessionId)?.(),
    };
    const handle = ipcMain.handle.bind(ipcMain);
    ipcMain.handle = (channel, listener) => handle(channel, channel === 'project-agent:read-coordination-log'
      ? async (event, payload) => {
        reads.push(payload);
        const pause = payload.sessionId === pauseNext && pauseNext !== undefined;
        if (pause) pauseNext = undefined;
        const result = await listener(event, payload);
        if (pause) await new Promise(resolve => held.set(payload.sessionId, () => {
          held.delete(payload.sessionId);
          resolve();
        }));
        return result;
      } : listener);

    app.setPath('userData', ${JSON.stringify(userData)});
    app.setPath('home', ${JSON.stringify(root)});
    app.getVersion = () => ${JSON.stringify(version)};
    await import(${JSON.stringify(pathToFileURL(path.join(desktop, 'electron/main/main.mjs')).href)});
  `);
  const env = {
    ...process.env, TMPDIR: tmp, PEER_AGENT_HOME: home, PEER_AGENT_DISABLE_LEGACY_MIGRATION: '1',
    PEER_CORE_ENGINE: 'rust', PEER_CORE_CLASSIC: '1', PEER_CORE_DAEMON: '0',
    PEER_CORE_BINARY_PATH: binary, PEER_CREDENTIAL_HELPER_PATH: vault, PEER_WORKSPACE_ROOT: project,
    NO_PROXY: '127.0.0.1,localhost', no_proxy: '127.0.0.1,localhost',
  };
  for (const name of ['ELECTRON_RUN_AS_NODE', 'VITE_DEV_SERVER_URL', 'PEER_MODEL_API_KEY', 'PEER_MODEL_ID', 'PEER_MODEL_BASE_URL']) delete env[name];
  electron = await launchElectronTest({ args: [entry], env, cwd: desktop, timeout: 30000 });
  electron.process().stderr?.on('data', chunk => diagnostics.push(chunk.toString()));
  const main = window => window.url().includes('/dist/index.html') && !new URL(window.url()).searchParams.has('window');
  page = electron.windows().find(main) ?? await electron.waitForEvent('window', { predicate: main, timeout: 30000 });
  page.on('pageerror', error => {
    // Main removes IPC registrations during app.quit while the old renderer is
    // still unwinding. Keep that shutdown diagnostic outside the live checks.
    diagnostics.push(`[${closing ? 'closing-pageerror' : 'pageerror'}] ${error.message}\n`);
  });
  const window = await electron.browserWindow(page);
  await window.evaluate(win => { win.setContentSize(1440, 980); });
  await page.setViewportSize({ width: 1440, height: 980 });
  await page.emulateMedia({ reducedMotion: 'reduce' });
  page.setDefaultTimeout(10000);
  await page.locator('.bot-row').filter({ hasText: 'release-checklist' }).waitFor();
  if (!await page.locator('.bot-composer textarea').isVisible()) await selectBotByName(page, 'release-checklist');
  await page.locator('.bot-composer textarea').waitFor();
}

async function restart() {
  closing = true;
  await electron.close();
  electron = undefined;
  closing = false;
  await launch();
}

function readSessions() {
  return page.evaluate(workspaceId => window.peerAgent.projectAgentListSessions({ workspaceId }), bot.workspaceId)
    .then(result => result.ok ? result.sessions : []);
}

function logPage(sessionId) {
  return page.evaluate(({ workspaceId, sessionId }) => window.peerAgent.projectAgentReadCoordinationLog({ workspaceId, sessionId }),
    { workspaceId: bot.workspaceId, sessionId });
}

function sessionRow(session, lane) {
  const selector = `.bot-work-panel ${lane ? `[data-group="${lane}"] ` : ''}.bot-work-panel-row[data-session-id=${JSON.stringify(session.sessionId)}]`;
  return page.locator(selector);
}

async function sendInput(text) {
  const input = page.locator('.bot-convo:not([hidden]) .bot-composer textarea');
  await input.fill(text);
  await input.press('Enter');
}

async function taskFor(scenario, predicate = () => true) {
  return until(scenario.title, async () => (await readSessions()).find(row => row.title === scenario.title), row => row && predicate(row));
}

async function openTask(session, lane) {
  await workPanelSessionEntry(page, session);
  await sessionRow(session, lane).click();
  await page.locator('.bot-task-workspace').waitFor();
  assert.equal(await page.locator('.bot-main-head').getByRole('heading', { name: session.title, exact: true }).count(), 1);
}

function coordinationLog() { return page.locator('.bot-task-workspace .bot-coordination-log'); }
function decision() { return page.locator('.bot-task-workspace .bot-coordination-decision'); }

async function shot(name, theme) {
  const file = path.join(screenshots, name + '.png');
  if (await page.locator('html').getAttribute('data-theme') !== theme) await setBotTheme(page, theme);
  await page.locator(`html[data-theme="${theme}"]`).waitFor({ state: 'attached' });
  if (name.includes('coordination-log-expanded')) {
    const timeline = coordinationLog().locator('.bot-coordination-entries[aria-busy="false"]');
    await timeline.waitFor();
    await coordinationLog().getByRole('button', { name: 'Load earlier' }).waitFor();
    await timeline.evaluate(element => {
      const question = element.querySelector('[data-kind="question"]');
      const top = question.getBoundingClientRect().top - element.getBoundingClientRect().top;
      element.scrollTop += top - 85;
    });
  }
  await page.screenshot({ path: file, animations: 'disabled' });
  report.screenshots.push(file);
}

async function publicConversation() {
  const messages = readFileSync(path.join(home, 'conversations', bot.conversationId + '.jsonl'), 'utf8')
    .trim().split('\n').map(row => JSON.parse(row))
    .filter(row => ['user_input', 'agent_reply', 'system_card'].includes(row.kind)).map(row => row.id);
  const unread = await page.evaluate(async workspaceId => {
    const overview = await window.peerAgent.projectAgentGet({ workspaceId });
    return overview.item?.state.unread;
  }, bot.workspaceId);
  return { messages, unread };
}

async function watchQuietSurface() {
  await page.evaluate(() => {
    const thread = document.querySelector('.bot-convo .bot-thread');
    const input = document.querySelector('.bot-convo .bot-composer textarea');
    input.focus({ preventScroll: true });
    thread.scrollTop = Math.max(1, thread.scrollHeight - thread.clientHeight - 220);
  });
  await page.evaluate(async () => {
    await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    const thread = document.querySelector('.bot-convo .bot-thread');
    const input = document.querySelector('.bot-convo .bot-composer textarea');
    const metrics = { bubbles: 0, badges: 0, focus: 0, draft: 0, scroll: 0 };
    const read = () => ({
      bubbles: [...thread.querySelectorAll('.bot-reply')].map(row => row.id + ':' + (row.dataset.turnId ?? '')).join('|'),
      badges: document.querySelectorAll('.bot-unread,.bot-work-panel-notice').length,
      focus: document.activeElement === input,
      draft: input.value,
      scroll: thread.scrollTop,
    });
    const before = read();
    let token;
    function sample() {
      const frame = read();
      for (const key of Object.keys(metrics)) if (before[key] !== frame[key]) metrics[key]++;
      token = requestAnimationFrame(sample);
    }
    sample();
    window.adr143QuietStop = () => { cancelAnimationFrame(token); return { before, metrics }; };
  });
}

async function verifySilentQuestion() {
  console.log('G01: starting controlled Worker and quiet parent answer');
  await sendInput(scenarios.quiet.input);
  await until('Worker gate', () => model.gates.has('startQuiet'));
  await openWorkPanel(page);
  const composer = page.locator('.bot-convo .bot-composer textarea');
  await composer.fill('Keep this unrelated draft and reading position.');
  const canonical = await publicConversation();
  assert.ok(canonical.messages.some(id => id.startsWith('input-')), 'capture includes the real input');
  await watchQuietSurface();
  model.release('startQuiet');

  await until('worker proceeds after nonblocking notice', () => model.gates.has('continueAfterSteer'));
  const inProgress = await taskFor(scenarios.quiet);
  await until('parent queues steer while the worker is still active', () => logPage(inProgress.sessionId),
    res => res.items?.some(item => item.kind === 'parent_steer'));
  model.release('continueAfterSteer');
  await until('worker observes steer in the same episode', () => model.observedSteer);

  await until('parent question gate', () => model.gates.has('answerQuiet'));
  const waiting = await taskFor(scenarios.quiet, row => row.blockedReason === 'waiting_parent_agent');
  const doing = sessionRow(waiting, 'doing');
  await doing.waitFor();
  assert.match(await doing.getAttribute('aria-label'), /Main Bot is handling the sub-agent's question/);
  assert.equal(await sessionRow(waiting, 'needsYou').count(), 0);
  model.release('answerQuiet');
  await until('committed parent answer', () => logPage(waiting.sessionId), res => res.items?.some(item => item.kind === 'parent_answer'));
  await until('all answered questions', () => logPage(waiting.sessionId),
    res => res.items?.filter(item => item.kind === 'parent_answer').length >= model.quietQuestionCount);
  const quiet = await page.evaluate(() => window.adr143QuietStop());
  assert.ok(quiet.before.focus && quiet.before.scroll > 0);
  assert.deepEqual(quiet.metrics, { bubbles: 0, badges: 0, focus: 0, draft: 0, scroll: 0 });
  assert.deepEqual(await publicConversation(), canonical);
  report.checks.push({ gate: 'G01', sessionId: waiting.sessionId, metrics: quiet.metrics, canonicalMessages: canonical.messages.length, unread: canonical.unread });

  const finished = await taskFor(scenarios.quiet, row => row.status === 'result_ready' || row.status === 'accepted');
  assert.equal(finished.conversationId, waiting.conversationId);
  assert.equal(finished.followUpEpoch, waiting.followUpEpoch);
  await until('settled coordination projection', () => logPage(finished.sessionId),
    res => res.nextCursor && res.items.filter(item => item.kind === 'parent_answer').length === model.quietQuestionCount);
  await openTask(finished);
  const log = coordinationLog();
  assert.equal(await log.getAttribute('open'), null);
  await log.locator('summary').click();
  await log.locator('[data-kind="question"]').first().waitFor();
  await log.locator('[data-kind="parent_answer"]').first().waitFor();
  const timeline = log.locator('.bot-coordination-entries');
  await shot('02-light-coordination-log-expanded', 'light');
  await shot('04-dark-coordination-log-expanded', 'dark');
  const earlier = log.getByRole('button', { name: 'Load earlier' });
  await earlier.waitFor();
  const first = timeline.locator(':scope > li').first();
  const sequence = await first.getAttribute('data-seq');
  const original = timeline.locator(`:scope > li[data-seq="${sequence}"]`);
  await timeline.evaluate(el => { el.scrollTop = 24; });
  const before = await original.evaluate(el => el.getBoundingClientRect().top - el.parentElement.getBoundingClientRect().top);
  await earlier.click();
  await until('older page inserted', () => first.getAttribute('data-seq'), value => value !== sequence);
  const after = await original.evaluate(el => el.getBoundingClientRect().top - el.parentElement.getBoundingClientRect().top);
  assert.ok(Math.abs(before - after) < 2, `Paging moved the reading anchor: ${before} → ${after}`);
  const sequences = await timeline.locator(':scope > li').evaluateAll(rows => rows.map(row => row.dataset.seq));
  assert.ok(sequences.every((item, index) => index === 0 || BigInt(item) > BigInt(sequences[index - 1])));
  const reference = log.getByRole('button', { name: 'README.md', exact: true }).first();
  await reference.click();
  await log.locator('pre').filter({ hasText: 'RC_FIXTURE_OK' }).waitFor();
  await timeline.focus();
  await page.keyboard.press('Escape');
  assert.equal(await log.getAttribute('open'), null);
  assert.equal(await log.locator('summary').evaluate(element => element === document.activeElement), true);
  await page.locator('.bot-crumb-parent').click();
  report.checks.push({ gate: 'G02', nonblockingNotice: true, steerObserved: model.observedSteer, paginated: sequences.length });
  return finished;
}

async function verifyScopedLog(previous, current) {
  const readCount = await electron.evaluate(() => globalThis.adr143LogReads.reads.length);
  await openTask(previous);
  await electron.evaluate((_, id) => globalThis.adr143LogReads.publishChange(id), bot.workspaceId);
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
  assert.equal(await coordinationLog().getAttribute('open'), null);
  assert.equal(await electron.evaluate(() => globalThis.adr143LogReads.reads.length), readCount);
  await electron.evaluate((_, id) => globalThis.adr143LogReads.pause(id), previous.sessionId);
  await coordinationLog().locator('summary').click();
  await until('held coordination read', () =>
    electron.evaluate((_, id) => globalThis.adr143LogReads.held.has(id), previous.sessionId));
  await openTask(current, 'needsYou');
  assert.equal(await coordinationLog().getAttribute('open'), null);
  await electron.evaluate((_, id) => globalThis.adr143LogReads.release(id), previous.sessionId);
  await coordinationLog().locator('summary').click();
  await coordinationLog().locator('[data-kind="escalated"]').waitFor();
  assert.equal(await coordinationLog().getByText(scenarios.quiet.question, { exact: true }).count(), 0);
  assert.equal(await electron.evaluate(() => globalThis.adr143LogReads.reads.length), readCount + 2);
  await coordinationLog().locator('summary').click();
  report.checks.push({ lazyRead: true, scopeSwitchDroppedLateResponse: true });
}

async function verifyDecisions(quietTask) {
  console.log('G03/G07: opening, restarting and submitting escalation decisions');
  await sendInput(scenarios.choice.input);
  const waiting = await taskFor(scenarios.choice, row => !!row.coordinationDecision);
  await openTask(waiting, 'needsYou');
  const requestId = waiting.coordinationDecision.requestId;
  await decision().waitFor();
  assert.equal(await decision().count(), 1);
  assert.equal(await decision().getAttribute('data-request-id'), requestId);
  assert.equal(await coordinationLog().getAttribute('open'), null);
  assert.equal(await page.locator('.bot-work-panel[aria-hidden=false]').isVisible(), true);
  await shot('01-light-needs-you-decision-card', 'light');
  await shot('03-dark-needs-you-decision-card', 'dark');
  await verifyScopedLog(quietTask, waiting);

  await page.reload();
  await page.locator('.bot-row').filter({ hasText: 'release-checklist' }).waitFor();
  if (!await page.locator('.bot-composer textarea').isVisible()) await selectBotByName(page, 'release-checklist');
  await openTask(waiting, 'needsYou');
  assert.equal(await decision().getAttribute('data-request-id'), requestId);
  await restart();
  const recovered = await taskFor(scenarios.choice, row => !!row.coordinationDecision);
  assert.deepEqual(recovered.coordinationDecision, waiting.coordinationDecision);
  await openTask(recovered, 'needsYou');
  const unrelated = await page.evaluate(({ workspaceId, inputId }) =>
    window.peerAgent.projectAgentSubmitInput({ workspaceId, inputId, text: 'Unrelated release note.', surface: 'desktop' }),
  { workspaceId: bot.workspaceId, inputId: randomUUID() });
  assert.ok(unrelated.ok);
  await until('unrelated input turn is handled', () => model.requests.some(request => request.kind === 'unrelated' && request.finished));
  assert.equal(await decision().getAttribute('data-request-id'), requestId);
  const log = coordinationLog();
  await log.locator('summary').click();
  await log.locator('[data-kind="escalated"]').waitFor();
  await decision().getByRole('button', { name: /Pilot group/ }).click();
  await decision().waitFor({ state: 'detached' });
  await page.locator('.bot-coordination-handoff').waitFor();
  await sessionRow(waiting, 'doing').waitFor();
  assert.match(await sessionRow(waiting, 'doing').getAttribute('aria-label'), /Decision received/);
  await log.locator('[data-kind="user_decision"]').getByText('Pilot group', { exact: true }).waitFor();

  await restart();
  const answered = await taskFor(scenarios.choice, row => row.blockedReason === 'parent_decision_pending_delivery');
  assert.equal(answered.coordinationDecision, undefined);
  await openTask(answered, 'doing');
  assert.equal(await decision().count(), 0);
  const recoveredLog = await until('restored coordination log', () => logPage(answered.sessionId), res => !!res.items);
  assert.equal(recoveredLog.items.filter(row => row.kind === 'user_decision').length, 1);
  report.checks.push({ gate: 'G07', requestId, sameCardAfterRendererAndElectronRestart: true, noDuplicateReceipt: true });
  await page.locator('.bot-crumb-parent').click();
  model.allowHandoffs();

  await sendInput(scenarios.text.input);
  const text = await taskFor(scenarios.text, row => !!row.coordinationDecision);
  await openTask(text, 'needsYou');
  await decision().getByRole('button', { name: 'Add details' }).click();
  const reply = decision().getByRole('textbox', { name: 'Your reply' });
  assert.equal(await reply.evaluate(input => input === document.activeElement), true);
  await reply.fill('Limit coverage to the internal checklist.');
  await reply.dispatchEvent('compositionstart', { data: '内' });
  await reply.dispatchEvent('keydown', { key: 'Enter', code: 'Enter', isComposing: true, bubbles: true });
  await reply.dispatchEvent('compositionend', { data: '内部' });
  await reply.dispatchEvent('keydown', { key: 'Enter', code: 'Enter', bubbles: true });
  await reply.dispatchEvent('keyup', { key: 'Enter', code: 'Enter', bubbles: true });
  const beforeImeSubmit = await until('the decision log is readable', () => logPage(text.sessionId), res => !!res.items);
  assert.equal(beforeImeSubmit.items.some(row => row.kind === 'user_decision'), false);
  await reply.fill('api_key=sk-proj-abcdefghijklmnopqrstuvwxyz0123456789');
  await reply.press('Enter');
  await decision().getByRole('alert').getByText(/Remove credentials/).waitFor();
  assert.equal(await decision().count(), 1);
  assert.equal(JSON.stringify(await logPage(text.sessionId)).includes('sk-proj-'), false);
  await reply.fill('Limit coverage to the internal checklist.');
  await reply.press('Enter');
  await decision().waitFor({ state: 'detached' });
  await until('free text receipt', () => logPage(text.sessionId), res => res.items?.some(row => row.kind === 'user_decision' && row.summary === 'Limit coverage to the internal checklist.'));
  await page.locator('.bot-crumb-parent').click();
  await sendInput(scenarios.cancel.input);
  const cancel = await taskFor(scenarios.cancel, row => !!row.coordinationDecision);
  await openTask(cancel, 'needsYou');
  await decision().getByRole('button', { name: 'Cancel this work', exact: true }).click();
  await decision().waitFor({ state: 'detached' });
  await until('cancel receipt', () => logPage(cancel.sessionId), res => res.items?.some(row => row.kind === 'delivery' && row.summary === 'User cancellation accepted'));
  await taskFor(scenarios.cancel, row => row.status === 'cancelled');
  report.checks.push({ gate: 'G03', quickChoice: true, freeText: true, separateCancellation: true,
    imeBlocked: true, sensitiveRejected: true, unrelatedChatDidNotResolveCard: true, liveLogRefreshed: true });
}

try {
  bot = seed();
  await launch();
  const quietTask = await verifySilentQuestion();
  await verifyDecisions(quietTask);
  assert.deepEqual(diagnostics.filter(line => line.includes('[pageerror]')), []);
  report.modelRequests = { loopback: model.requests.length, external: 0 };
  console.log(JSON.stringify(report, null, 2));
} catch (error) {
  report.failure = error.message;
  report.modelErrors = model.errors;
  report.modelRequests = model.requests;
  if (page && !page.isClosed()) await page.screenshot({ path: path.join(root, 'failure.png') }).catch(() => {});
  throw error;
} finally {
  closing = true;
  await electron?.close().catch(() => {});
  model.close();
  writeFileSync(path.join(root, 'electron.log'), diagnostics.join(''));
  writeFileSync(path.join(artifacts, 'electron-smoke.json'), JSON.stringify(report, null, 2) + '\n');
}
