import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { launchElectronTest } from './electron-test-launch.mjs';
import { CredentialHelperClient, createSubprocessCredentialTransport } from '@peer-agent/credential-helper';
import { createLlmConfigStore } from '../electron/main/llm-config-store.mjs';
import { seedBotShellHome, writeBotShellHistory } from './seed-bot-shell-home.mjs';

const desktop = fileURLToPath(new URL('..', import.meta.url));
const source = path.resolve(desktop, '../..');
const artifacts = path.resolve(process.argv[2] ?? '/tmp/global-peer-bot');
mkdirSync(artifacts, { recursive: true });
const root = mkdtempSync(path.join(artifacts, 'electron-'));
const screenshots = path.join(artifacts, 'phase2-shots');
mkdirSync(screenshots, { recursive: true });
const vault = path.join(source, 'target/debug/examples/vault-fixture');
const core = path.join(source, 'target/debug/peer-native');
const shimDirectory = path.join(root, 'bin');
mkdirSync(shimDirectory);
const realGit = execFileSync('which', ['git'], { encoding: 'utf8' }).trim();
writeFileSync(path.join(shimDirectory, 'git'), '#!/bin/sh\nprintf "%s %s\\n" "$PWD" "$*" >> "$PEER_ADR146_GIT_LOG"\nexec "$PEER_ADR146_REAL_GIT" "$@"\n', { mode: 0o700 });
const fixtureKey = 'isolated-loopback-fixture-key';
const modelName = 'peer-concierge-fixture';
const stats = { root, screenshots: [], observations: [], modelCalls: [], consoleErrors: [], pageErrors: [] };
let targetPath;
let app;
let page;
let closing = false;
let scenario;
let started = 0;

function sse(res, response) {
  res.writeHead(200, { 'Content-Type': 'text/event-stream' });
  const id = 'peer-global-fixture-' + (++started);
  const event = (delta, finish_reason = null, usage) =>
    res.write('data: ' + JSON.stringify({ id, choices: [{ index: 0, delta, finish_reason }], usage }) + '\n\n');
  if (typeof response === 'string') {
    event({ role: 'assistant', content: response });
    event({}, 'stop', { prompt_tokens: 40, completion_tokens: 15, total_tokens: 55 });
  } else {
    if (response.text) event({ role: 'assistant', content: response.text });
    event({ role: 'assistant', tool_calls: [{ index: 0, type: 'function', id, function: {
      name: response.name, arguments: JSON.stringify(response.args),
    } }] });
    event({}, 'tool_calls', { prompt_tokens: 40, completion_tokens: 15, total_tokens: 55 });
  }
  res.end('data: [DONE]\n\n');
}

const server = createServer(async (req, res) => {
  try {
    assert.equal(req.headers.authorization, `Bearer ${fixtureKey}`);
    let input = '';
    for await (const chunk of req) input += chunk;
    const body = JSON.parse(input);
    const tools = (body.tools ?? []).map(tool => tool.function?.name);
    if (body.stream !== true) {
      res.writeHead(200, { 'Content-Type': 'application/json' });
      res.end(JSON.stringify({ model: modelName, choices: [{ message: { role: 'assistant', content: 'ready' } }] }));
      return;
    }
    const last = body.messages?.at(-1);
    const lastCall = body.messages?.findLast(row => row.tool_calls?.length)?.tool_calls?.[0]?.function?.name;
    stats.modelCalls.push({ scenario, tools: tools.filter(tool => typeof tool === 'string' && tool.includes('project_bot')), lastCall });
    if (last?.role === 'tool' && lastCall === 'list_project_bots') {
      sse(res, '已查看 3 个项目 Bot。');
    } else if (last?.role === 'tool' && lastCall === 'create_project_bot') {
      const output = JSON.parse(last.content);
      const receipt = output.output ?? output;
      stats.observations.push({ scenario, receipt });
      sse(res, receipt.ok === true ? 'nova-app 已绑定，可以从下面打开。' : '已记录本次请求的结果。');
    } else if (tools.includes('create_project_bot') && targetPath && JSON.stringify(last?.content).includes('绑定 nova-app')) {
      sse(res, { name: 'create_project_bot', args: { mode: 'bind', folderPath: targetPath, displayName: 'nova-app',
        avatar: { kind: 'generated', shape: 'star', color: '#6474e5', variant: 0, neck: 'moon', backdrop: true } },
        text: '请确认是否绑定 nova-app。' });
    } else if (tools.includes('list_project_bots') && targetPath) {
      sse(res, { name: 'list_project_bots', args: {}, text: '我先检查当前的项目 Bot。' });
    } else {
      sse(res, '模型已就绪。');
    }
  } catch (error) {
    stats.observations.push({ scenario, modelError: error.message });
    res.writeHead(500).end();
  }
});
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
const baseUrl = `http://127.0.0.1:${server.address().port}/v1`;

function prepare(name, theme, existing) {
  const top = path.join(root, name);
  const home = path.join(top, 'data');
  const chromium = path.join(top, 'chromium');
  const temp = path.join(top, 'tmp');
  for (const directory of [home, chromium, temp]) mkdirSync(directory, { recursive: true });
  const seeded = existing ? seedBotShellHome({ home, scale: { bots: 3, messages: 2, inboxEvents: 0, memories: 0 } }) : undefined;
  const settingsFile = path.join(home, 'settings.json');
  const settings = existing ? JSON.parse(readFileSync(settingsFile, 'utf8')) : { schemaVersion: 3 };
  settings.locale = 'zh-CN';
  settings.appearance = { mode: theme, palette: 'default' };
  settings.projectAgent = { shell: 'bots', shellIntroDismissed: true };
  writeFileSync(settingsFile, JSON.stringify(settings));
  writeFileSync(path.join(home, '.native-cli-fixture'), 'isolated');
  writeFileSync(path.join(home, '.synthetic-vault-key'), Buffer.alloc(32, 46), { mode: 0o600 });
  if (existing) {
    for (const [index, bot] of seeded.bots.entries()) {
      const file = path.join(home, 'projects', bot.workspaceId, 'profile.json');
      const profile = JSON.parse(readFileSync(file, 'utf8'));
      profile.displayName = ['Peer-Agent', 'swim', 'Peer-Knowledge'][index];
      writeFileSync(file, JSON.stringify(profile));
    }
    writeBotShellHistory(home, seeded.bots[0].conversationId, [
      { id: 'fixture-user', kind: 'user_input', role: 'user', content: 'RC.51 前置配置', createdAt: new Date().toISOString() },
      { id: 'fixture-bot', kind: 'agent_reply', role: 'assistant', content: '等待交付验收', createdAt: new Date().toISOString() },
    ]);
    const providers = createLlmConfigStore({
      configFile: path.join(home, 'llm-providers.json'),
      credentialClient: new CredentialHelperClient(createSubprocessCredentialTransport({ explicitPath: vault, dataHome: home })),
    });
    providers.addProvider({ provider: 'openai', groupId: 'adr146-loopback', model: modelName,
      name: 'Loopback concierge fixture', apiKey: fixtureKey, baseUrl, wireOverride: 'openai-chat' });
  }
  return { top, home, chromium, temp, seeded, settingsFile };
}

async function launch(directories, width = 1440) {
  const { top, home, chromium, temp } = directories;
  const entry = path.join(top, 'entry.mjs');
  writeFileSync(entry, `
    import { app, ipcMain } from 'electron';
    app.setPath('userData', ${JSON.stringify(chromium)});
    app.setPath('home', ${JSON.stringify(top)});
    app.getVersion = () => ${JSON.stringify(JSON.parse(readFileSync(path.join(desktop, 'package.json'), 'utf8')).version)};
    const handle = ipcMain.handle.bind(ipcMain);
    globalThis.fixtureGitReads = [];
    let resumeUpdate;
    let holdUpdate;
    globalThis.fixtureHoldUpdate = () => { holdUpdate = new Promise(resolve => { resumeUpdate = resolve; }); };
    globalThis.fixtureReleaseUpdate = () => { resumeUpdate?.(); holdUpdate = undefined; };
    globalThis.fixtureWaitingUpdate = false;
    ipcMain.handle = (channel, listener) => handle(channel, async (event, payload) => {
      if (channel === 'project-agent:read-git-status' || channel.startsWith('project-agent:git-')) {
        globalThis.fixtureGitReads.push({ channel, workspaceId: payload?.workspaceId });
      }
      if (channel === 'project-agent:global-preferences-update' && holdUpdate) {
        globalThis.fixtureWaitingUpdate = true;
        await holdUpdate;
      }
      return listener(event, payload);
    });
    await import(${JSON.stringify(pathToFileURL(path.join(desktop, 'electron/main/main.mjs')).href)});
  `);
  const env = {
    ...process.env, PATH: shimDirectory + path.delimiter + process.env.PATH,
    PEER_ADR146_GIT_LOG: path.join(top, 'git.log'), PEER_ADR146_REAL_GIT: realGit, TMPDIR: temp, PEER_AGENT_HOME: home, PEER_AGENT_DISABLE_LEGACY_MIGRATION: '1',
    PEER_CORE_ENGINE: 'rust', PEER_CORE_CLASSIC: '1', PEER_CORE_DAEMON: '0',
    PEER_CORE_BINARY_PATH: core, PEER_CREDENTIAL_HELPER_PATH: vault,
    PEER_WORKSPACE_ROOT: home, NO_PROXY: '127.0.0.1,localhost', no_proxy: '127.0.0.1,localhost',
  };
  for (const name of ['ELECTRON_RUN_AS_NODE', 'VITE_DEV_SERVER_URL', 'PEER_MODEL_API_KEY', 'PEER_MODEL_ID', 'PEER_MODEL_BASE_URL']) delete env[name];
  closing = false;
  app = await launchElectronTest({ args: [entry], env, cwd: desktop, timeout: 30_000 });
  app.process().stderr?.on('data', chunk => process.stderr.write(chunk));
  const main = window => window.url().includes('/dist/index.html') && !new URL(window.url()).searchParams.has('window');
  page = app.windows().find(main) ?? await app.waitForEvent('window', { predicate: main, timeout: 30_000 });
  page.on('pageerror', error => { if (!closing) stats.pageErrors.push({ scenario, error: error.message }); });
  page.on('console', message => { if (!closing && message.type() === 'error') stats.consoleErrors.push({ scenario, error: message.text() }); });
  const window = await app.browserWindow(page);
  await window.evaluate(win => win.setContentSize(1440, 900));
  await page.setViewportSize({ width, height: 900 });
  await page.emulateMedia({ reducedMotion: 'reduce' });
  page.setDefaultTimeout(14_000);
}

async function close() {
  closing = true;
  await app?.close();
  app = undefined;
}

function row(name) { return page.locator('.bot-row').filter({ has: page.getByText(name, { exact: true }) }); }
const pinnedGlobal = '.ws-pin:has(.ws-star)';
const globalRow = () => page.locator(pinnedGlobal + ', .bot-row-global');
const draft = () => page.locator('.bot-composer textarea');
const approval = () => page.locator('.bot-project-creation-approval');
const jump = () => page.locator('.bot-concierge-jump');
const connectCard = () => page.locator('.bot-global-connect');

async function choosePeer() {
  await globalRow().click();
  await draft().waitFor();
  return (await globalRow().getAttribute('id')).slice('bot-row-'.length);
}

async function capture(name) {
  const file = path.join(screenshots, name + '.png');
  await page.screenshot({ path: file, animations: 'disabled' });
  stats.screenshots.push(file);
}

async function sizes(selector) {
  return page.locator(selector).first().evaluate(node => {
    const rect = node.getBoundingClientRect();
    const css = getComputedStyle(node);
    return { x: rect.x, y: rect.y, width: rect.width, height: rect.height, radius: css.borderRadius, padding: css.padding,
      background: css.backgroundColor, scrollHeight: node.scrollHeight, clientHeight: node.clientHeight,
      scrollWidth: node.scrollWidth, clientWidth: node.clientWidth };
  });
}

async function observe(part, values) {
  stats.observations.push({ scenario, part, ...values });
  console.log(JSON.stringify({ scenario, part, ...values }));
}

async function zeroGit(workspaceId, directories) {
  const reads = await app.evaluate(() => globalThis.fixtureGitReads);
  assert.equal(reads.filter(read => read.workspaceId === workspaceId).length, 0);
  assert.equal(await page.locator('.bot-branch-pill').count(), 0);
  const file = path.join(directories.top, 'git.log');
  const globalPath = realpathSync(path.join(directories.home, 'global-workspace'));
  const processes = existsSync(file) ? readFileSync(file, 'utf8').split('\n').filter(line => line.includes(globalPath)).length : 0;
  assert.equal(processes, 0);
  await observe('git', { ipcCalls: 0, processes });
}

async function cold(theme) {
  scenario = `coldstart-${theme}`;
  const directories = prepare(scenario, theme, false);
  await launch(directories);
  await connectCard().waitFor();
  assert.equal(await page.locator('.bot-row, .ws-pin[data-entry^="bot:"]').count(), 1);
  assert.match(await globalRow().getAttribute('aria-label'), /全局助手，已置顶/);
  assert.equal(await globalRow().locator('[data-avatar-shape="star"]').count(), 1);
  assert.equal(await globalRow().locator('g[transform="translate(-8, 12) rotate(19 42 62)"]').count(), 1);
  assert.equal(await page.getByText('熟悉项目 README', { exact: false }).count(), 0);
  assert.equal(await page.locator('.bot-composer button[type="submit"]').isDisabled(), true);
  const measurements = { row: await sizes(pinnedGlobal), pinned: await sizes('.ws-pins'),
    card: await sizes('.bot-global-connect'), thread: await sizes('.bot-thread') };
  assert.ok(measurements.row.height >= 56);
  assert.equal(measurements.row.radius, await globalRow().evaluate(node => getComputedStyle(node).getPropertyValue('--ui-radius-inset').trim()));
  assert.ok(measurements.pinned.height >= 28);
  assert.equal(measurements.card.width, 440);
  assert.equal(measurements.card.y - measurements.thread.y, 32);
  await zeroGit((await globalRow().getAttribute('id')).slice('bot-row-'.length), directories);
  await capture(scenario);
  await observe('cold start geometry', measurements);
  if (theme === 'dark') {
    await draft().fill('模型连接后保留草稿');
    await connectCard().getByRole('button', { name: '连接模型' }).click();
    await connectCard().locator('input[type="url"]').fill(baseUrl);
    await connectCard().getByLabel('模型', { exact: true }).fill(modelName);
    await connectCard().locator('input[type="password"]').fill(fixtureKey);
    await connectCard().getByRole('button', { name: '连接模型', exact: true }).click();
    await connectCard().waitFor({ state: 'detached' });
    assert.equal(await draft().inputValue(), '模型连接后保留草稿');
    assert.equal(await page.locator('.bot-composer button[type="submit"]').isEnabled(), true);
    assert.equal(await draft().evaluate(node => node === document.activeElement), true);
    await observe('model verified', { draft: await draft().inputValue(), sends: stats.modelCalls.length, composerFocused: true });
  }
  await close();
}

async function concierge(theme, narrow = false) {
  scenario = narrow ? 'narrow-longpath-dark' : `concierge-${theme}`;
  const directories = prepare(scenario, theme, true);
  const segments = narrow ? Array.from({ length: 10 }, (_, index) => `part-${index}` + 'x'.repeat(51)) : [];
  targetPath = path.join(directories.top, ...segments, 'nova-app');
  mkdirSync(targetPath, { recursive: true });
  targetPath = realpathSync(targetPath);
  await launch(directories, narrow ? 390 : 1440);
  await row('Peer-Agent').waitFor();
  if (!narrow) {
    await row('Peer-Agent').and(page.locator('.is-open')).waitFor();
    assert.equal(await globalRow().evaluate(node => node.matches('[data-selected="true"], .is-open')), false);
    await observe('upgrade selection', { preserved: 'Peer-Agent' });
  }
  const peerId = await choosePeer();
  if (narrow) {
    const sidebar = page.getByRole('button', { name: '收起侧栏' });
    if (await sidebar.isVisible()) await sidebar.click();
    // The framed Electron content includes a gutter around the reading column.
    const width = (await sizes('.bot-convo')).width;
    await page.setViewportSize({ width: Math.round(780 - width), height: 900 });
  }
  await draft().fill('帮我看看当前项目 Bot');
  await draft().press('Enter');
  await page.getByRole('log').getByText('已查看 3 个项目 Bot。', { exact: true }).waitFor();
  await page.locator('.bot-direct-process-toggle').first().waitFor();
  await draft().fill('绑定 nova-app');
  await draft().press('Enter');
  await approval().waitFor({ timeout: 30_000 });
  const pathCode = approval().locator('.bot-direct-creation-path code');
  assert.equal(await pathCode.textContent(), targetPath);
  assert.equal(await approval().locator('button').count(), 3);
  assert.ok(await approval().getByRole('button', { name: '仅此一次批准', exact: true }).isEnabled());
  const geometry = { card: await sizes('.bot-project-creation-approval'), path: await sizes('.bot-direct-creation-path code'),
    avatar: await sizes('.bot-direct-creation-preview .bot-avatar'), steps: await sizes('.bot-direct-process-toggle'),
    column: await sizes('.bot-convo'), workApprovals: await page.locator('.bot-work-panel .bot-work-panel-row').count() };
  assert.equal(geometry.card.radius, '14px');
  assert.equal(geometry.avatar.width, 24);
  assert.equal(geometry.steps.height, 28);
  assert.equal(geometry.workApprovals, 0);
  assert.ok(geometry.column.scrollWidth <= geometry.column.clientWidth);
  await zeroGit(peerId, directories);
  if (narrow) {
    assert.equal(geometry.column.width, 390);
    assert.ok(geometry.path.scrollHeight > geometry.path.clientHeight);
    await pathCode.focus();
    assert.equal(await pathCode.evaluate(node => node === document.activeElement), true);
    await capture(scenario);
    await observe('narrow approval', geometry);
    await approval().getByRole('button', { name: '取消本次请求' }).click();
    await approval().getByText('已取消', { exact: true }).waitFor();
    assert.equal(await approval().locator('button').count(), 0);
    assert.equal(await jump().count(), 0);
    await observe('cancel receipt', { actions: 0, jumps: 0 });
    await draft().fill('再次绑定 nova-app');
    await draft().press('Enter');
    const deny = page.getByRole('button', { name: '拒绝', exact: true });
    await deny.click();
    await approval().getByText('已拒绝', { exact: true }).waitFor();
    assert.equal(await jump().count(), 0);
    assert.equal(await row('nova-app').count(), 0);
    await observe('deny receipt', { created: false, jumps: 0 });
    await close();
    return;
  }
  await capture(`concierge-approval-${theme}`);
  await observe('approval geometry', geometry);
  await draft().fill('跳转回来继续写');
  await approval().getByRole('button', { name: '仅此一次批准', exact: true }).click();
  await jump().waitFor({ timeout: 30_000 });
  await row('nova-app').waitFor();
  assert.match(await approval().locator('[role="status"]').textContent(), /已批准/);
  assert.equal(await globalRow().evaluate(node => node.matches('[data-selected="true"], .is-open')), true);
  assert.equal(await draft().inputValue(), '跳转回来继续写');
  const jumpSize = await sizes('.bot-concierge-jump');
  assert.ok(jumpSize.height >= 28);
  await capture(`concierge-approved-jump-${theme}`);
  const id = (await row('nova-app').getAttribute('id')).slice('bot-row-'.length);
  assert.ok(existsSync(path.join(directories.home, 'projects', id, 'profile.json')));
  const creationStep = page.locator('.bot-direct-process-toggle').filter({ hasText: '新建项目机器人' });
  await creationStep.click();
  await jump().click();
  await page.locator('.bot-row.is-open').filter({ hasText: 'nova-app' }).waitFor();
  await page.getByRole('button', { name: '后退', exact: true }).click();
  await globalRow().and(page.locator('[data-selected="true"], .is-open')).waitFor();
  assert.equal(await draft().inputValue(), '跳转回来继续写');
  assert.equal(await creationStep.getAttribute('aria-expanded'), 'true');
  await page.waitForFunction(() => document.activeElement?.classList.contains('bot-concierge-jump'));
  await observe('creation and navigation', { workspaceId: id, jump: jumpSize, retainedDraft: true, retainedStepExpansion: true, focusRestored: true });
  if (theme === 'light') {
    await draft().fill('再次绑定 nova-app');
    await draft().press('Enter');
    await page.getByText('此目录已绑定', { exact: true }).waitFor();
    assert.equal(await jump().count(), 2);
    assert.equal(await row('nova-app').count(), 1);
    assert.equal(await approval().count(), 1);
    await observe('already bound receipt', { workspaceId: id, duplicateBots: 0, newApprovals: 0 });
    await draft().fill('跳转回来继续写');
  }

  await page.getByRole('button', { name: '机器人设置', exact: true }).click();
  const pin = page.getByRole('switch', { name: '在侧栏置顶', exact: true });
  const hide = page.getByRole('switch', { name: '在侧栏隐藏', exact: true });
  await pin.scrollIntoViewIfNeeded();
  await hide.scrollIntoViewIfNeeded();
  assert.equal(await page.getByRole('button', { name: /删除|更换目录/ }).count(), 0);
  await capture(`settings-visibility-${theme}`);
  await pin.click();
  await page.locator(pinnedGlobal).waitFor({ state: 'detached' });
  await hide.click();
  await globalRow().waitFor({ state: 'detached' });
  assert.equal(await pin.isDisabled(), true);
  assert.equal(await draft().inputValue(), '跳转回来继续写');
  await page.locator('.bot-app-menu-button').click();
  const menu = page.locator('.bot-app-menu-menu');
  await menu.getByRole('menuitem').first().click();
  const restore = page.getByRole('switch', { name: '在侧栏显示全局助手', exact: true });
  await restore.scrollIntoViewIfNeeded();
  await restore.click();
  await globalRow().waitFor({ state: 'attached' });
  assert.equal(await globalRow().getAttribute('id'), 'bot-row-' + peerId);
  assert.equal(await page.getByRole('switch', { name: '置顶全局助手', exact: true }).getAttribute('aria-checked'), 'false');
  await capture(`settings-global-recovery-${theme}`);
  await observe('preference transitions', { workspaceId: peerId, pinRetained: true, draftRetained: true });
  if (theme === 'dark') {
    // Delay delivery to the real CAS handler, then publish an atomic change
    // from another process while the originating renderer decision is pending.
    await app.evaluate(() => globalThis.fixtureHoldUpdate());
    await page.getByRole('switch', { name: '置顶全局助手', exact: true }).click();
    for (let retries = 0; !await app.evaluate(() => globalThis.fixtureWaitingUpdate); retries++) {
      assert.ok(retries < 20);
      await new Promise(resolve => setTimeout(resolve, 50));
    }
    execFileSync(process.execPath, ['--input-type=module', '-e', `
      import { readFileSync, renameSync, writeFileSync } from 'node:fs';
      const file = process.argv[1];
      const settings = JSON.parse(readFileSync(file, 'utf8'));
      settings.globalBot = { visible: false, pinned: false };
      writeFileSync(file + '.fixture', JSON.stringify(settings));
      renameSync(file + '.fixture', file);
    `, directories.settingsFile]);
    await globalRow().waitFor({ state: 'detached' });
    await app.evaluate(() => globalThis.fixtureReleaseUpdate());
    await page.locator('.general-section').getByText('偏好已在其他窗口或终端更新。本次更改未应用。').waitFor();
    await observe('cross-process preference conflict', { foreignSnapshotRetained: true, staleWriteRejected: true });
  }
  await close();
}

try {
  const requested = process.env.PEER_ADR146_SCENARIO;
  if (!requested || requested === 'cold-dark') await cold('dark');
  if (!requested || requested === 'cold-light') await cold('light');
  if (!requested || requested === 'concierge-dark') await concierge('dark');
  if (!requested || requested === 'concierge-light') await concierge('light');
  if (!requested || requested === 'narrow') await concierge('dark', true);
  assert.deepEqual(stats.consoleErrors, []);
  assert.deepEqual(stats.pageErrors, []);
} catch (error) {
  stats.failure = error.stack;
  if (page && app) await page.screenshot({ path: path.join(root, 'failure.png'), animations: 'disabled' }).catch(() => {});
  throw error;
} finally {
  writeFileSync(path.join(root, 'measurements.json'), JSON.stringify(stats, null, 2));
  console.log(path.join(root, 'measurements.json'));
  await close();
  server.closeAllConnections();
  await new Promise(resolve => server.close(resolve));
}
