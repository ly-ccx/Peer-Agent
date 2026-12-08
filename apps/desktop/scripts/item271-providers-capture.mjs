// Real Desktop shell, preload, configuration store and account adapter on an isolated home.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { appendFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { once } from 'node:events';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { CredentialHelperClient, createSubprocessCredentialTransport } from '@peer-agent/credential-helper';
import { createLlmConfigStore } from '../electron/main/llm-config-store.mjs';
import { launchElectronTest } from './electron-test-launch.mjs';
import { seedBotShellHome } from './seed-bot-shell-home.mjs';

assert.ok(process.argv[2], 'Pass an output directory outside the worktree');
const output = path.resolve(process.argv[2]);
mkdirSync(output, { recursive: true });
const desktop = fileURLToPath(new URL('../', import.meta.url));
const repo = path.resolve(desktop, '../..');
const core = process.env.PEER_SMOKE_CORE_PATH ?? path.join(repo, 'target/debug/peer-native');
const vault = process.env.PEER_SMOKE_VAULT_PATH ?? path.join(repo, 'target/debug/examples/vault-fixture');
const root = mkdtempSync(path.join(os.tmpdir(), 'peer-item271-'));
const home = path.join(root, 'data');
const requests = path.join(root, 'requests.jsonl');
let recovered = false;
let fixture;
const sha256 = value => createHash('sha256').update(value).digest('hex');
const git = (...args) => execFileSync('git', args, { cwd: repo, encoding: 'utf8' }).trim();
const report = {
  commit: git('rev-parse', 'HEAD'), tree: git('rev-parse', 'HEAD^{tree}'), dirty: Boolean(git('status', '--short')),
  coreSha256: sha256(readFileSync(core)), vaultSha256: sha256(readFileSync(vault)),
  pageErrors: [], consoleErrors: [], images: {}, metrics: {}, checks: [],
};
let app;
try {
  const { bots } = seedBotShellHome({ home, scale: { bots: 1, messages: 0, inboxEvents: 0, memories: 0 } });
  const settingsFile = path.join(home, 'settings.json');
  const settings = JSON.parse(readFileSync(settingsFile, 'utf8'));
  const appearance = { ...settings.appearance, mode: 'dark', palette: 'default', windowMaterial: 'solid' };
  writeFileSync(settingsFile, JSON.stringify({ ...settings, appearance }));
  writeFileSync(path.join(home, '.native-cli-fixture'), 'isolated');
  writeFileSync(path.join(home, '.synthetic-vault-key'), Buffer.alloc(32, 41), { mode: 0o600 });
  writeFileSync(requests, '');
  const llm = createLlmConfigStore({
    configFile: path.join(home, 'llm-providers.json'),
    credentialClient: new CredentialHelperClient(createSubprocessCredentialTransport({ explicitPath: vault, dataHome: home })),
    providerFetch: async () => Response.json({ model: 'gpt-5.4' }),
  });
  const apiKey = 'sk-example-capture-ac46';
  const deepseek = llm.addProvider({
    name: 'DeepSeek', provider: 'anthropic', channelId: 'deepseek', wireOverride: 'anthropic-messages',
    baseUrl: 'https://api.deepseek.com/anthropic', apiKey, model: 'deepseek-flash', modelLabel: 'DeepSeek-V4.1-Flash',
    contextWindow: 1_000_000, maxOutputTokens: 393_000, currency: 'CNY', inputPrice: 2, outputPrice: 8,
    supportsVision: true, supportsReasoning: true, supportsPromptCaching: true,
  });
  llm.addModel(deepseek.groupId, { model: 'deepseek-reasoner', modelLabel: 'DeepSeek-R1', contextWindow: 128_000,
    maxOutputTokens: 64_000, currency: 'CNY', inputPrice: 4, outputPrice: 16, supportsReasoning: true, supportsPromptCaching: true });
  llm.setDefault(deepseek.id);
  llm.addProvider({ name: 'GLM Coding Plan', provider: 'anthropic', channelId: 'glm-coding-plan-cn',
    apiKey, model: 'glm-5', modelLabel: 'GLM-5', supportsVision: true });
  const openai = llm.addProvider({ name: 'OpenAI', provider: 'openai', channelId: 'openai',
    apiKey, model: 'gpt-5.4', modelLabel: 'GPT-5.4', supportsVision: true });
  assert.equal((await llm.testConnection(openai.id)).connectionState, 'available');
  llm.addProvider({ name: 'MiniMax', provider: 'anthropic', channelId: 'minimax-cn', apiKey,
    model: 'MiniMax-M2.7', supportsReasoning: true });
  fixture = createServer((request, response) => {
    appendFileSync(requests, JSON.stringify({ path: request.url, method: request.method }) + '\n');
    request.resume();
    if (request.method === 'GET' && request.url.endsWith('/models')) {
      response.writeHead(200, { 'Content-Type': 'application/json' });
      response.end(JSON.stringify({ data: [{ id: 'gpt-5.4' }, { id: 'gpt-5.4-fixture' }] }));
      return;
    }
    const payload = recovered ? { model: 'deepseek-flash' } : { error: { message: 'Fixture provider rejected the probe' } };
    response.writeHead(recovered ? 200 : 418, { 'Content-Type': 'application/json' });
    response.end(JSON.stringify(payload));
  });
  fixture.listen(0, '127.0.0.1');
  await once(fixture, 'listening');
  const fixtureUrl = `http://127.0.0.1:${fixture.address().port}/anthropic`;
  const { name, version } = JSON.parse(readFileSync(path.join(desktop, 'package.json'), 'utf8'));
  writeFileSync(path.join(root, 'package.json'), JSON.stringify({ name, version, main: 'entry.mjs', type: 'module' }));
  writeFileSync(path.join(root, 'entry.mjs'), `
    import { app } from 'electron';
    import { appendFileSync } from 'node:fs';
    app.setPath('home', ${JSON.stringify(root)});
    app.setPath('userData', ${JSON.stringify(path.join(root, 'chromium'))});
    const nativeFetch = globalThis.fetch;
    globalThis.fetch = (resource, init) => {
      const url = new URL(resource instanceof Request ? resource.url : resource);
      if (url.hostname !== 'api.deepseek.com') return nativeFetch(resource, init);
      appendFileSync(${JSON.stringify(requests)}, JSON.stringify({ path: url.pathname, method: init?.method ?? 'GET' }) + '\\n');
      if (url.pathname === '/user/balance') return Promise.resolve(Response.json({
        balance_infos: [{ currency: 'CNY', total_balance: '764.46', topped_up_balance: '710.00', granted_balance: '54.46' }],
      }));
      throw new Error('Unexpected fixture request: ' + url.pathname);
    };
    await import(${JSON.stringify(pathToFileURL(path.join(desktop, 'electron/main/main.mjs')).href)});
  `);
  const env = {
    ...process.env, CI: 'false', PEER_AGENT_HOME: home, PEER_AGENT_DATA_DIR: home,
    PEER_AGENT_DISABLE_LEGACY_MIGRATION: '1', PEER_CORE_BINARY_PATH: core, PEER_CREDENTIAL_HELPER_PATH: vault,
    PEER_ELECTRON_SHOW_WINDOW: '0', PEER_WORKSPACE_ROOT: bots[0].path,
  };
  delete env.VITE_DEV_SERVER_URL;
  delete env.PEER_CORE_DAEMON;
  app = await launchElectronTest({ args: [root], cwd: desktop, env });
  const page = await app.firstWindow();
  page.setDefaultTimeout(12_000);
  page.on('console', message => { if (message.type() === 'error') report.consoleErrors.push(message.text()); });
  page.on('pageerror', error => { report.pageErrors.push(error.message); });
  const nativeWindow = await app.browserWindow(page);
  report.window = await nativeWindow.evaluate(window => ({ visible: window.isVisible(), focused: window.isFocused() }));
  assert.deepEqual(report.window, { visible: false, focused: false });
  await page.emulateMedia({ reducedMotion: 'reduce' });
  const cdp = await page.context().newCDPSession(page);
  const resize = async width => {
    await cdp.send('Emulation.setDeviceMetricsOverride', { width, height: 870, deviceScaleFactor: 2, mobile: false });
    await page.waitForFunction(expected => innerWidth === expected, width);
  };
  await resize(1360);
  const panel = page.locator('.settings-provider-page');
  const select = name => panel.getByRole('tab', { name });
  const choose = name => panel.locator('.provider-directory-row').filter({ hasText: name }).click();
  const requestCount = (suffix) => readFileSync(requests, 'utf8').trim().split('\n').filter(Boolean)
    .map(line => JSON.parse(line).path).filter(url => url.endsWith(suffix)).length;
  const open = async mode => {
    if (await page.evaluate(() => document.documentElement.dataset.theme) !== mode) {
      await page.evaluate(appearance => window.peerAgent.updateSettings({ appearance }), { ...appearance, mode });
      await page.reload();
    }
    await page.waitForFunction(value => document.documentElement.dataset.theme === value, mode);
    await page.locator('.bot-settings-button').click();
    await page.locator('[data-settings-section="providers"]').click();
    await panel.locator('.provider-model-row').first().waitFor();
    await page.evaluate(() => document.fonts.ready);
    assert.equal(await panel.locator('.provider-directory-row').count(), 4);
  };
  const shot = async filename => {
    await page.mouse.move(196, 20);
    const { data } = await cdp.send('Page.captureScreenshot', { format: 'png' });
    const bytes = Buffer.from(data, 'base64');
    writeFileSync(path.join(output, filename), bytes);
    report.images[filename] = { width: bytes.readUInt32BE(16), height: bytes.readUInt32BE(20), sha256: sha256(bytes) };
  };
  const measureModels = async theme => {
    const actual = await panel.evaluate(root => {
      const rect = selector => root.querySelector(selector).getBoundingClientRect();
      const outer = root.getBoundingClientRect();
      const grid = rect('.provider-master-detail');
      const subtitle = root.querySelector('.llm-page-heading p');
      return {
        left: grid.left - outer.left, right: outer.right - grid.right, directory: rect('.provider-directory').width,
        gap: rect('.provider-detail').left - rect('.provider-directory').right,
        addHeight: rect('.llm-page-heading .provider-primary-button').height,
        subtitleLines: Math.round(subtitle.getBoundingClientRect().height / parseFloat(getComputedStyle(subtitle).lineHeight)),
        untestedLabels: (root.innerText.match(/需验证|Needs verification/g) ?? []).length,
        rowDetails: root.querySelectorAll('.provider-model-row details').length,
        capabilityPills: root.querySelectorAll('.llm-capability-state,.llm-metadata-state').length,
        rowBorders: [...root.querySelectorAll('.provider-model-row')].map(node => {
          const style = getComputedStyle(node);
          return [style.borderTopWidth, style.borderBottomWidth];
        }),
        nonSvgIcons: [...root.querySelectorAll('button')].filter(button => /^[+⋯…✓✕×→←]$/.test(button.textContent.trim())).length,
        directoryBrandSize: rect('.provider-directory-row .llm-brand-icon').width,
        headingBrandSize: rect('.provider-detail-identity .llm-brand-icon').width,
      };
    });
    report.metrics[theme] = actual;
    for (const [key, value] of Object.entries({
      left: 32, right: 32, directory: 276, gap: 28, addHeight: 30, subtitleLines: 1, untestedLabels: 0, rowDetails: 0,
      capabilityPills: 0, rowBorders: [['0px', '0px'], ['0px', '0px']], nonSvgIcons: 0, directoryBrandSize: 28, headingBrandSize: 34,
    })) assert.deepEqual(actual[key], value, `${theme}: ${key}`);
  };

  await open('light');
  await measureModels('paper');
  await shot('02-providers-models-paper.png');
  await open('dark');
  await measureModels('obsidian');
  await shot('01-providers-models-obsidian.png');
  assert.equal(requestCount('/balance'), 0);
  assert.equal(requestCount('/messages'), 0);
  assert.equal(await page.evaluate(async id => {
    const item = (await window.peerAgent.llmListProviders()).find(model => model.id === id);
    return item?.apiKeyConfigured && item.connectionState === 'pending_verification';
  }, deepseek.id), true);

  await select('额度与用量').click();
  await panel.getByText(/764\.46/).first().waitFor();
  assert.equal(requestCount('/balance'), 1);
  assert.doesNotMatch(await panel.innerText(), /尚未查询|Not queried yet/);
  await shot('03-providers-usage-obsidian.png');
  await select('连接设置').click();
  const endpoint = panel.getByLabel('Base URL', { exact: true });
  assert.equal(await endpoint.inputValue(), 'https://api.deepseek.com/anthropic');
  report.metrics.connection = await endpoint.evaluate(input => {
    input.focus();
    const style = getComputedStyle(input);
    return { height: input.getBoundingClientRect().height, border: style.borderTopWidth, focus: style.boxShadow, outline: style.outlineStyle };
  });
  assert.equal(report.metrics.connection.border, '0px');
  assert.match(report.metrics.connection.focus, /inset/);
  await endpoint.evaluate(input => input.blur());
  await shot('04-providers-connection-obsidian.png');
  await endpoint.fill('https://api.deepseek.com/temporary-draft');
  await select('额度与用量').click();
  const leave = page.getByRole('dialog', { name: '还有未保存的修改' });
  await leave.waitFor();
  await leave.getByRole('button', { name: '舍弃修改' }).click();
  await panel.getByText(/764\.46/).first().waitFor();
  assert.equal(requestCount('/balance'), 1, 'reopening usage reuses the matching observation');
  await select('连接设置').click();
  assert.equal(await endpoint.inputValue(), 'https://api.deepseek.com/anthropic');
  await endpoint.fill(fixtureUrl);
  await panel.getByRole('button', { name: '保存', exact: true }).click();
  await panel.getByText('已保存', { exact: true }).waitFor();

  await select(/^模型/).click();
  const firstModel = panel.locator('.provider-model-row').first();
  await firstModel.getByRole('button', { name: /更多操作/ }).click();
  await page.getByRole('menuitem', { name: '测试连通性' }).click();
  await firstModel.getByRole('button', { name: '重新测试' }).waitFor();
  assert.equal(await firstModel.locator('.provider-status').textContent(), '连接异常');
  await firstModel.getByText('诊断详情', { exact: true }).click();
  report.metrics.failure = await firstModel.locator('.provider-test-feedback').evaluate(node => ({
    text: node.innerText, details: node.querySelector('details')?.open,
  }));
  await firstModel.getByText(/HTTP 418/).first().waitFor();
  await shot('05-providers-error-diag-obsidian.png');
  recovered = true;
  await firstModel.getByRole('button', { name: '重新测试' }).click();
  await firstModel.locator('.provider-status').getByText(/已连通/).waitFor();
  assert.equal(await firstModel.getByRole('button', { name: '重新测试' }).count(), 0);
  assert.equal(requestCount('/messages'), 2);

  await choose('OpenAI');
  assert.equal(await page.evaluate(async id => (await window.peerAgent.llmListProviderGroups()).find(model => model.id === id)?.connectionState, openai.id), 'available');
  await select('额度与用量').click();
  await panel.getByText('此连接提供本地用量统计。').waitFor();
  assert.doesNotMatch(await panel.innerText(), /尚未查询|Not queried yet/);
  await select('连接设置').click();
  await endpoint.fill(`http://127.0.0.1:${fixture.address().port}/v1`);
  await panel.getByRole('button', { name: '保存', exact: true }).click();
  await panel.getByText('已保存', { exact: true }).waitFor();
  await select(/^模型/).click();
  await panel.getByRole('button', { name: '同步模型列表' }).click();
  const modelCatalog = page.getByRole('dialog', { name: '获取模型列表' });
  await modelCatalog.getByRole('checkbox', { name: 'gpt-5.4-fixture 未选择' }).click();
  await modelCatalog.getByRole('button', { name: /^应用选择/ }).click();
  await modelCatalog.waitFor({ state: 'hidden' });
  const importedRow = panel.locator('.provider-model-row').filter({ has: page.getByText('gpt-5.4-fixture', { exact: true }).first() });
  await importedRow.getByRole('button', { name: '设为默认', exact: true }).click();
  await importedRow.getByText('默认', { exact: true }).waitFor();
  assert.equal(await importedRow.locator('.provider-status').count(), 0);
  assert.equal(await page.evaluate(async () => {
    const imported = (await window.peerAgent.llmListProviders()).find(model => model.model === 'gpt-5.4-fixture');
    return imported?.isDefault && imported.apiKeyConfigured && imported.connectionState === 'pending_verification';
  }), true);
  await choose('DeepSeek');
  await resize(820);
  const narrow = await panel.locator('.provider-master-detail').evaluate(grid => {
    const [directory, detail] = [...grid.children].map(child => child.getBoundingClientRect());
    return { stacked: directory.bottom <= detail.top, clipped: grid.scrollWidth > grid.clientWidth };
  });
  assert.deepEqual(narrow, { stacked: true, clipped: false });
  report.metrics.narrow = narrow;
  await resize(1360);
  const add = panel.getByRole('button', { name: '添加提供商' });
  await add.click();
  const catalog = page.getByRole('dialog', { name: '添加提供商' });
  await catalog.getByRole('textbox', { name: '搜索服务' }).waitFor();
  await page.keyboard.press('Escape');
  await catalog.waitFor({ state: 'hidden' });
  assert.equal(await add.evaluate(button => button === document.activeElement), true);
  await add.click();
  await catalog.getByRole('button', { name: '关闭', exact: true }).click();
  await catalog.waitFor({ state: 'hidden' });
  assert.deepEqual(report.pageErrors, []);
  assert.deepEqual(report.consoleErrors, []);
  report.checks = ['untested model visible with usable credential', 'quota fetches on first visit and retains its observation',
    'unsupported vendor shows local usage', 'inline settings keep the saved connection through discarded drafts', 'test fails with an inline diagnostic and recovers on retry',
    'synced model can become default without a connectivity test',
    'responsive stacking', 'provider catalog Escape restores focus'];
} finally {
  writeFileSync(path.join(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
  await app?.close();
  if (fixture) await new Promise(resolve => fixture.close(resolve));
  rmSync(root, { recursive: true, force: true });
}
