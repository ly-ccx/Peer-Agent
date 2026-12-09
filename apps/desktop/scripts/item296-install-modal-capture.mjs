// Hidden, unfocused capture of the Frost install wizard. Not part of the default suite.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { access, mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import test from 'node:test';
import { launchElectronTest } from './electron-test-launch.mjs';
import { seedBotShellHome } from './seed-bot-shell-home.mjs';
import { closeDesktop } from '../../../scripts/release/pre-release-realworld-desktop.mjs';

const output = process.env.PEER_INSTALL_MODAL_OUTPUT
  ?? '/Users/yinliang/.gemini/antigravity-cli/brain/71d2dce5-5321-4860-b86b-b7cf7bbdfbf8/scratch/item-296-install-modal-redesign';
const source = fileURLToPath(new URL('../../../', import.meta.url));
const desktop = path.join(source, 'apps/desktop');

async function existing(candidates) {
  for (const candidate of candidates) {
    if (!candidate) continue;
    try {
      await access(candidate);
      return candidate;
    } catch { /* try the next build */ }
  }
  return undefined;
}

function wizardEvidence() {
  const wizard = document.querySelector('.runtime-wizard');
  const text = wizard?.innerText ?? '';
  return {
    text,
    steps: [...(wizard?.querySelectorAll('.runtime-wizard-steps') ?? [])].map(node => ({
      text: (node.textContent || '').trim(),
      rects: node.getClientRects().length,
      display: getComputedStyle(node).display,
    })),
    hasBrand: Boolean(wizard?.querySelector('.runtime-wizard-brand svg')),
    hasMinus: (wizard?.querySelector('.runtime-wizard-progress')?.innerHTML ?? '').includes('M5 12h14'),
    hasEllipsisTotal: /\/\s*…?\s*MB/.test(text) || /\/ .*MB/.test(text),
    states: [...(wizard?.querySelectorAll('.runtime-wizard-progress li') ?? [])].map(item => item.getAttribute('data-state')),
    buttons: [...(wizard?.querySelectorAll('button') ?? [])].map(button => (button.textContent || '').trim()).filter(Boolean),
    width: wizard ? Math.round(wizard.getBoundingClientRect().width) : null,
  };
}

test('hidden unfocused shell captures the install wizard', { timeout: 240_000 }, async () => {
  process.env.PEER_ELECTRON_SHOW_WINDOW = '0';
  const core = await existing([
    process.env.PEER_SMOKE_CORE_PATH,
    path.join(source, 'target/debug/peer-native'),
  ]);
  const vault = await existing([
    process.env.PEER_CREDENTIAL_HELPER_PATH,
    path.join(source, 'target/debug/examples/vault-fixture'),
  ]);
  assert.ok(core, 'peer-native is required for the real settings shell');
  assert.ok(vault, 'vault-fixture is required for the real settings shell');
  await mkdir(output, { recursive: true });
  const root = await mkdtemp(path.join(os.tmpdir(), 'peer-item296-'));
  const home = path.join(root, 'home');
  const data = path.join(root, 'data');
  const entry = path.join(root, 'electron.mjs');
  await mkdir(home);
  seedBotShellHome({ home: data, scale: { bots: 1, messages: 0, inboxEvents: 0, memories: 0 } });
  const settingsFile = path.join(data, 'settings.json');
  const settings = JSON.parse(await readFile(settingsFile, 'utf8'));
  await writeFile(settingsFile, JSON.stringify({ ...settings, locale: 'zh-CN', appearance: { mode: 'light', windowMaterial: 'solid' } }));
  await writeFile(path.join(data, '.native-cli-fixture'), 'isolated');
  await writeFile(path.join(data, '.synthetic-vault-key'), Buffer.alloc(32, 17), { mode: 0o600 });
  await writeFile(entry, `
    import { app } from 'electron';
    app.setPath('home', ${JSON.stringify(home)});
    app.setPath('userData', ${JSON.stringify(path.join(root, 'chromium'))});
    await import(${JSON.stringify(pathToFileURL(path.join(desktop, 'electron/main/main.mjs')).href)});
  `);
  const pageErrors = [];
  const consoleErrors = [];
  let app;
  try {
    app = await launchElectronTest({
      args: [entry], cwd: desktop, timeout: 30_000,
      env: {
        HOME: home, SHELL: '/bin/sh', PATH: '/usr/bin:/bin:/usr/sbin:/sbin', TMPDIR: root,
        DISPLAY: process.env.DISPLAY, XAUTHORITY: process.env.XAUTHORITY,
        PEER_ELECTRON_SHOW_WINDOW: '0',
        PEER_AGENT_HOME: data, PEER_AGENT_DISABLE_LEGACY_MIGRATION: '1',
        PEER_CORE_BINARY_PATH: core, PEER_CREDENTIAL_HELPER_PATH: vault,
      },
    });
    const page = await app.firstWindow();
    page.on('console', message => { if (message.type() === 'error') consoleErrors.push(message.text()); });
    page.on('pageerror', error => pageErrors.push(error.message));
    page.setDefaultTimeout(20_000);
    await page.emulateMedia({ reducedMotion: 'reduce' });
    const cdp = await page.context().newCDPSession(page);
    await cdp.send('Emulation.setDeviceMetricsOverride', { width: 1440, height: 900, deviceScaleFactor: 1, mobile: false });
    const window = await app.browserWindow(page);
    const windowState = () => window.evaluate(target => ({ visible: target.isVisible(), focused: target.isFocused() }));
    assert.deepEqual(await windowState(), { visible: false, focused: false });
    await page.locator('.bot-settings-button').waitFor();
    await page.locator('.bot-settings-button').click();
    await page.locator('[data-settings-section="runtimes"]').click();
    await page.getByRole('button', { name: '接入引擎' }).waitFor();

    // contextBridge freezes window.peerAgent, so the install path is replaced in the main process.
    const arm = async (mode) => {
      const list = await page.evaluate(() => window.peerAgent.runtimeInstancesList());
      await app.evaluate(({ ipcMain, webContents }, payload) => {
        const mb = value => Math.round(value * 1024 * 1024);
        const send = (params, event) => {
          const progress = { operationId: params.operationId, manifestId: params.manifestId, ...event };
          for (const contents of webContents.getAllWebContents()) contents.send('runtime:install-progress', progress);
        };
        const probeBody = instanceId => ({
          instanceId, manifestId: 'antigravity_acp', transport: 'acp_stdio', installationPath: null,
          admitted: true, admissionCode: null, kind: 'acp', version: '1.5.2', protocol: 'acp_stdio',
          diagnostic: null, admissionBlockers: [],
          capabilities: {
            supportsDirectChat: true, supportsPersistentThread: true, supportsMidTurnSteer: false,
            supportsApprovalBridge: 'callback', supportsMcpPassthrough: false, supportsBrowserNative: false,
            supportsResume: true, supportsCancel: true, supportsPreDispatchRoundLimit: false,
            supportsProcessTreeContainment: true, quotaSource: 'log',
            models: ['m1', 'm2', 'm3', 'm4', 'm5', 'm6'], efforts: [],
          },
        });
        ipcMain.removeHandler('runtime:install');
        ipcMain.handle('runtime:install', async (_event, params) => {
          if (payload.mode === 'unknown') {
            send(params, { phase: 'downloading', downloadedBytes: mb(4.8) });
            return new Promise(() => {});
          }
          if (payload.mode === 'known') {
            send(params, { phase: 'downloading', downloadedBytes: mb(4.8), totalBytes: mb(12.6), percent: 38 });
            return new Promise(() => {});
          }
          if (payload.mode === 'ready') {
            send(params, { phase: 'extracting', downloadedBytes: mb(12.6), totalBytes: mb(12.6), percent: 100 });
            return {
              ok: true, manifestId: params.manifestId, installKind: 'binary', installedVersion: '1.5.2',
              binaryPath: '/usr/bin/true', launchArgs: [], managedDir: '/managed', alreadyInstalled: false,
            };
          }
          send(params, { phase: 'extracting', downloadedBytes: mb(12.6), totalBytes: mb(12.6), detail: '解压受阻' });
          return {
            ok: false, code: 'RUNTIME_INSTALL_EXTRACT_REJECTED',
            message: '请检查网络连通性后重试，或直接指定本机已安装的 CLI 路径。',
          };
        });
        if (payload.mode === 'ready') {
          ipcMain.removeHandler('runtime:instances:upsert');
          ipcMain.handle('runtime:instances:upsert', async (_event, params) => ({
            ok: true,
            value: {
              revision: payload.revision,
              defaultInstanceId: payload.defaultInstanceId,
              instance: {
                ...params.instance, builtin: false, launchArgs: params.instance.launchArgs ?? [],
                idleReleaseMinutes: params.instance.idleReleaseMinutes ?? 30,
                createdAt: '2026-12-09T00:00:00Z', updatedAt: '2026-12-09T00:00:00Z',
              },
            },
          }));
          ipcMain.removeHandler('runtime:instances:probe');
          ipcMain.handle('runtime:instances:probe', async (_event, params) => ({
            revision: payload.revision,
            probes: params.instanceId ? [probeBody(params.instanceId)] : [],
          }));
        }
      }, { mode, revision: list.revision, defaultInstanceId: list.defaultInstanceId });
    };

    const theme = name => page.evaluate(next => { document.documentElement.dataset.theme = next; }, name);
    const openInstall = async manifestId => {
      await page.getByRole('button', { name: '接入引擎' }).click();
      await page.locator(`[data-manifest-id="${manifestId}"]`).click();
      await page.getByRole('button', { name: '一键安装并接入' }).click();
      await page.locator('.runtime-wizard-progress').waitFor();
    };
    const closeWizard = async () => {
      await page.locator('.runtime-wizard button[aria-label="关闭"]').click();
      await page.locator('.runtime-wizard').waitFor({ state: 'detached' });
    };
    const shot = async (file, scene) => {
      await page.evaluate(async () => {
        await document.fonts.ready;
        await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      });
      await window.evaluate(target => target.blur());
      const evidence = await page.evaluate(wizardEvidence);
      const frame = await cdp.send('Page.captureScreenshot', {
        format: 'png', fromSurface: true, captureBeyondViewport: true,
        clip: { x: 0, y: 0, width: 1440, height: 900, scale: 1 },
      });
      const bytes = Buffer.from(frame.data, 'base64');
      await writeFile(path.join(output, file), bytes);
      return {
        scene,
        ...evidence,
        sha256: createHash('sha256').update(bytes).digest('hex'),
        window: await windowState(),
      };
    };

    const report = {
      commit: execFileSync('git', ['rev-parse', 'HEAD'], { cwd: source, encoding: 'utf8' }).trim(),
      scenes: {}, pageErrors, consoleErrors,
    };
    await theme('light');
    await arm('unknown');
    await openInstall('antigravity_acp');
    await page.locator('.runtime-wizard').getByText('已下载 4.8 MB').waitFor();
    report.scenes['01-install-downloading-unknown-paper.png'] = await shot('01-install-downloading-unknown-paper.png', 'unknown-paper');
    await closeWizard();

    await theme('dark');
    await arm('known');
    await openInstall('pi');
    await page.locator('.runtime-wizard').getByText('4.8 / 12.6 MB · 38%').waitFor();
    report.scenes['02-install-downloading-known-obsidian.png'] = await shot('02-install-downloading-known-obsidian.png', 'known-obsidian');
    await closeWizard();

    await theme('light');
    await arm('ready');
    await openInstall('antigravity_acp');
    await page.locator('.runtime-wizard').getByRole('button', { name: '完成' }).waitFor();
    report.scenes['03-install-ready-paper.png'] = await shot('03-install-ready-paper.png', 'ready-paper');
    await closeWizard();

    await theme('dark');
    await arm('failed');
    await openInstall('antigravity_acp');
    await page.locator('.runtime-wizard').getByRole('button', { name: '重试安装' }).waitFor();
    report.scenes['04-install-failed-obsidian.png'] = await shot('04-install-failed-obsidian.png', 'failed-obsidian');

    for (const [file, evidence] of Object.entries(report.scenes)) {
      assert.deepEqual(evidence.steps.filter(step => step.rects > 0 && step.display !== 'none'), [], `${file} ${JSON.stringify(evidence.steps)}`);
      assert.equal(evidence.hasBrand, true, file);
      assert.equal(evidence.hasMinus, false, file);
      assert.deepEqual(evidence.window, { visible: false, focused: false }, file);
      assert.ok(evidence.width != null && evidence.width <= 452, `${file} width=${evidence.width}`);
      assert.doesNotMatch(evidence.text, /选择引擎/, file);
    }
    assert.equal(report.scenes['01-install-downloading-unknown-paper.png'].hasEllipsisTotal, false);
    assert.match(report.scenes['01-install-downloading-unknown-paper.png'].text, /已下载 4\.8 MB/);
    assert.doesNotMatch(report.scenes['01-install-downloading-unknown-paper.png'].text, /\/ .*MB/);
    assert.match(report.scenes['02-install-downloading-known-obsidian.png'].text, /4\.8 \/ 12\.6 MB · 38%/);
    assert.match(report.scenes['03-install-ready-paper.png'].text, /6 个模型/);
    assert.match(report.scenes['04-install-failed-obsidian.png'].text, /解压受阻/);
    assert.match(report.scenes['04-install-failed-obsidian.png'].text, /改用本机路径/);
    await writeFile(path.join(output, 'report.json'), `${JSON.stringify(report, null, 2)}\n`);
    assert.deepEqual(pageErrors, []);
    assert.deepEqual(consoleErrors, []);
  } finally {
    if (app) await closeDesktop(app);
    await rm(root, { recursive: true, force: true });
  }
});
