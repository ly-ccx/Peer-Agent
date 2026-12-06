// Run from a built workspace with peer-native and the isolated vault fixture.
// This exercises the production preload, IPC, daemon and execution-engine components.
import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { chmod, mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { promisify } from 'node:util';
import { launchElectronTest } from './electron-test-launch.mjs';
import { seedBotShellHome } from './seed-bot-shell-home.mjs';

const source = fileURLToPath(new URL('../../../', import.meta.url));
const desktop = path.join(source, 'apps/desktop');
const binary = path.resolve(process.env.PEER_SMOKE_CORE_PATH ?? path.join(source, 'target/debug/peer-native'));
const vault = path.resolve(process.env.PEER_CREDENTIAL_HELPER_PATH ?? path.join(source, 'target/debug/examples/vault-fixture'));
const osPath = '/usr/bin:/bin:/usr/sbin:/sbin';
const approvalBlockers = [
  'The application server must support thread resume.',
  'The application server must support host approval callbacks.',
];
const fixture = path.join(source, 'crates/peer-core-rpc/tests/fixtures/runtime-probe-codex.sh');
const fixtureTemplate = await readFile(fixture, 'utf8');
// Keep the protocol process alive until the real Core terminates it. Reply to the
// model-list request so the handshake does not race a premature script exit.
const fixtureScript = fixtureTemplate.replace('    read -r initialized\n', [
  '    read -r initialized',
  '    read -r models',
  `    printf '%s\\n' '{"id":2,"result":{"data":[],"nextCursor":null}}'`,
  '    while read -r request; do :; done',
  '',
].join('\n'));
assert.notEqual(fixtureTemplate, fixtureScript);
const output = path.resolve(process.argv[2] ?? await mkdtemp('/tmp/peer-engine-evidence-'));
await mkdir(output, { recursive: true });
const report = [];
const run = promisify(execFile);

for (const [theme, locale, copy] of [
  ['light', 'zh-CN', {
    drawer: '机器人设置', brain: '大脑与能力', providers: '模型提供商', runtimes: '执行引擎', missing: '未检测到 CLI', failed: 'CLI 启动失败', timeout: '检测超时',
    gated: '已检测到 CLI（v0.174.0） · 仅探针', retry: '重新检测引擎', missingCatalog: '未能读取引擎模型列表，可重新检测。',
  }],
  ['dark', 'en-US', {
    drawer: 'Bot settings', brain: 'Brain & Tools', providers: 'Model Providers', runtimes: 'Execution Engines', missing: 'CLI not detected', failed: 'CLI failed to start', timeout: 'Probe timed out',
    gated: 'CLI detected (v0.174.0) · Probe only', retry: 'Probe engines again',
    missingCatalog: 'The engine model list is unavailable. Probe again to retry.',
  }],
]) {
  const root = await mkdtemp('/tmp/peer-engine-');
  const home = path.join(root, 'home');
  const data = path.join(root, 'data');
  const settingsFile = path.join(data, 'settings.json');
  const descriptor = path.join(data, 'core-daemon.json');
  const readJson = async file => JSON.parse(await readFile(file, 'utf8'));
  await mkdir(home);
  const { bots: [bot] } = seedBotShellHome({ home: data, scale: { bots: 1, messages: 0, inboxEvents: 0, memories: 0 } });
  const settings = await readJson(settingsFile);
  await writeFile(settingsFile, JSON.stringify({ ...settings, locale, appearance: { mode: theme, windowMaterial: 'solid' } }));
  await writeFile(path.join(data, '.native-cli-fixture'), 'isolated');
  await writeFile(path.join(data, '.synthetic-vault-key'), Buffer.alloc(32, 17), { mode: 0o600 });

  const entry = path.join(root, 'electron.mjs');
  await writeFile(entry, `
    import { app } from 'electron';
    app.setPath('home', ${JSON.stringify(home)});
    app.setPath('userData', ${JSON.stringify(path.join(root, 'chromium'))});
    await import(${JSON.stringify(pathToFileURL(path.join(desktop, 'electron/main/main.mjs')).href)});
  `);
  const env = {
    HOME: home, SHELL: '/bin/sh', PATH: osPath, TMPDIR: root,
    DISPLAY: process.env.DISPLAY, XAUTHORITY: process.env.XAUTHORITY,
    PEER_AGENT_HOME: data, PEER_AGENT_DISABLE_LEGACY_MIGRATION: '1',
    PEER_CORE_BINARY_PATH: binary, PEER_CREDENTIAL_HELPER_PATH: vault,
    PEER_WORKSPACE_ROOT: bot.path,
  };
  const electron = await launchElectronTest({ args: [entry], cwd: desktop, env, timeout: 30_000 });
  const errors = [];
  electron.process().stderr?.on('data', chunk => errors.push(chunk.toString()));
  let page;
  try {
    page = await electron.firstWindow();
    page.setDefaultTimeout(15_000);
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.emulateMedia({ reducedMotion: 'reduce' });
    await page.locator(`html[data-theme="${theme}"]`).waitFor();
    await page.locator('.bot-settings-button').click();
    await page.locator('.settings-nav').getByRole('button', { name: copy.providers, exact: true }).click();

    await page.getByRole('heading', { name: copy.providers, exact: true }).waitFor();
    assert.equal(await page.locator('.llm-runtime-engines, .llm-runtime-card').count(), 0);
    await page.locator('.settings-nav').getByRole('button', { name: copy.runtimes, exact: true }).click();
    const engines = page.locator('.llm-runtime-engines');
    const card = engines.locator('.llm-runtime-card').filter({ hasText: 'Codex CLI' });
    const probe = card.getByRole('button');
    const status = card.getByRole('status');
    await probe.click();
    await card.getByText(copy.missing, { exact: true }).waitFor();
    const before = (await readJson(descriptor)).pid;
    assert.doesNotMatch(await card.innerText(), /登录|sign in/i);

    const bin = path.join(home, '.local/bin');
    await mkdir(bin, { recursive: true });
    const codex = path.join(bin, 'codex');
    await writeFile(codex, '#!/peer-fixture-missing-runtime-dependency\n', { mode: 0o700 });
    await probe.click();
    await card.getByText(copy.failed, { exact: true }).waitFor();

    await writeFile(codex, '#!/bin/sh\nexec /bin/sleep 10\n');
    await probe.click();
    await card.getByText(copy.timeout, { exact: true }).waitFor();

    await writeFile(codex, fixtureScript);
    await chmod(codex, 0o700);
    await probe.click();
    await card.getByText(copy.gated, { exact: true }).waitFor();
    const blockers = [...approvalBlockers, copy.missingCatalog];
    const diagnostic = card.locator('.llm-runtime-copy small');
    for (const message of blockers) await diagnostic.filter({ hasText: message }).waitFor();
    assert.equal((await readJson(descriptor)).pid, before);
    const settingsMetrics = await status.evaluate(node => {
      const style = getComputedStyle(node);
      const dot = getComputedStyle(node, '::before');
      return { text: node.textContent, state: node.dataset.state, color: style.color,
        borderWidth: style.borderTopWidth, dotWidth: dot.width, width: node.getBoundingClientRect().width,
        overflow: node.scrollWidth > node.clientWidth };
    });
    assert.equal(settingsMetrics.state, 'gated');
    assert.equal(settingsMetrics.borderWidth, '0px');
    assert.equal(settingsMetrics.dotWidth, '7px');
    assert.equal(settingsMetrics.overflow, false);
    await engines.screenshot({ path: path.join(output, `settings-${theme}.png`) });

    await page.locator('.settings-nav-header button').click();
    await page.locator('.bot-row').filter({ hasText: 'project-000' }).click();
    const draft = page.locator('.bot-composer textarea');
    await draft.fill('Keep this unsent draft.');
    const trigger = page.locator('.bot-composer-runtime-picker .pa-dropdown-trigger');
    await trigger.click();
    const option = page.getByRole('option', { name: 'Codex CLI', exact: true });
    await option.waitFor();
    assert.equal(await option.getAttribute('aria-disabled'), 'true');
    const probeOnly = option.getByText(copy.gated, { exact: false }).last();
    await probeOnly.waitFor();
    for (const message of blockers) assert.ok((await probeOnly.innerText()).includes(message));
    const composerWidth = await probeOnly.evaluate(node => {
      if (node.scrollWidth > node.clientWidth) throw new Error('Engine description is clipped');
      return node.clientWidth;
    });
    const menu = option.locator('xpath=ancestor::*[contains(@class, "pa-dropdown-menu")][1]');
    await menu.screenshot({ path: path.join(output, `composer-${theme}.png`) });
    await page.getByRole('button', { name: copy.retry, exact: true }).click();
    await trigger.focus();
    await trigger.press('Enter');
    await option.waitFor();
    assert.equal(await option.getAttribute('aria-disabled'), 'true');
    assert.equal(await draft.inputValue(), 'Keep this unsent draft.');
    assert.equal((await readJson(descriptor)).pid, before);

    await page.keyboard.press('Escape');
    await page.getByRole('button', { name: copy.drawer, exact: true }).click();
    await page.getByRole('tab', { name: copy.brain, exact: true }).click();
    await page.locator('.bot-runtime-binding-row .pa-dropdown-trigger').click();
    await option.waitFor();
    assert.equal(await option.getAttribute('aria-disabled'), 'true');
    await probeOnly.waitFor();
    const drawerWidth = await probeOnly.evaluate(node => {
      if (node.scrollWidth > node.clientWidth) throw new Error('Engine description is clipped');
      return node.clientWidth;
    });
    await menu.screenshot({ path: path.join(output, `drawer-${theme}.png`) });
    report.push({ theme, locale, daemonPid: before, providersSeparated: true, settings: settingsMetrics,
      blockers, composer: { disabled: true, draftPreserved: true, reprobed: true, descriptionWidth: composerWidth },
      drawer: { disabled: true, descriptionWidth: drawerWidth } });
  } catch (error) {
    console.error(errors.join(''));
    console.error(await page?.locator('.llm-runtime-engines').textContent({ timeout: 1000 }).catch(() => 'Runtime page unavailable'));
    throw error;
  } finally {
    await electron.close();
    await run(binary, ['core', 'stop'], { env, timeout: 8_000 });
    await rm(root, { recursive: true, force: true });
  }
}
await writeFile(path.join(output, 'metrics.json'), JSON.stringify(report, null, 2) + '\n');
console.log(JSON.stringify({ output, report }));
