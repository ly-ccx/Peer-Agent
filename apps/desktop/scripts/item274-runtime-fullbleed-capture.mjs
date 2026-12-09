// Hidden, unfocused full-shell capture of Settings → 执行引擎.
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

const output = process.env.PEER_RUNTIME_CAPTURE_OUTPUT ?? path.join(os.tmpdir(), 'item-280-single-install-cta');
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

function measure(scene) {
  const glyph = /[▾▸‹›×✓↑🔒→↔←]|[\u{1F300}-\u{1FAFF}]/u;
  const glyphs = [];
  const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
  let text;
  while ((text = walker.nextNode())) {
    const value = text.textContent || '';
    if (glyph.test(value)) glyphs.push(value.trim());
  }
  const paper = document.querySelector('.settings-content')?.getBoundingClientRect();
  const page = document.querySelector('.llm-runtime-engines')?.getBoundingClientRect();
  const detail = document.querySelector('.runtime-detail')?.getBoundingClientRect();
  const stats = document.querySelector('.runtime-stat-grid')?.getBoundingClientRect();
  const grid = document.querySelector('.runtime-grid');
  const actions = document.querySelector('.runtime-detail-actions');
  const buttons = actions
    ? [...actions.querySelectorAll('button')].filter(button => !button.closest('.runtime-detail-menu-pop') && button.getClientRects().length)
    : [];
  const installButtonCount = [...document.querySelectorAll('.llm-runtime-engines button')]
    .filter(button => button.textContent?.trim() === '一键安装').length;
  const bannerButtons = [...document.querySelectorAll('.runtime-detail-banner button')]
    .map(button => button.textContent?.trim());
  const pageStyle = page ? getComputedStyle(document.querySelector('.llm-runtime-engines')) : null;
  const columns = stats ? getComputedStyle(document.querySelector('.runtime-stat-grid')).gridTemplateColumns.split(' ').filter(Boolean) : [];
  const subtitle = document.querySelector('.llm-runtime-copy > small');
  return {
    scene,
    glyphs,
    gutterLeft: paper && page ? Math.round((page.left - paper.left) * 10) / 10 : null,
    gutterRight: paper && page ? Math.round((paper.right - page.right) * 10) / 10 : null,
    paddingLeft: pageStyle ? Number.parseFloat(pageStyle.paddingLeft) : null,
    paddingRight: pageStyle ? Number.parseFloat(pageStyle.paddingRight) : null,
    pageWidth: page ? Math.round(page.width) : null,
    paperWidth: paper ? Math.round(paper.width) : null,
    listColumn: grid ? getComputedStyle(grid).gridTemplateColumns.split(' ')[0] : null,
    subtitleNowrap: subtitle ? getComputedStyle(subtitle).whiteSpace : null,
    headerButtons: buttons.map(button => (button.getAttribute('aria-label') || button.textContent || '').trim()),
    installButtonCount,
    bannerButtons,
    statColumns: columns.length,
    statWidth: stats ? Math.round(stats.width * 10) / 10 : null,
    detailWidth: detail ? Math.round(detail.width * 10) / 10 : null,
    statAligned: stats && detail ? Math.abs(stats.width - detail.width) <= 2 && Math.abs(stats.left - detail.left) <= 2 : false,
    primary: buttons[0] ? (buttons[0].textContent || '').trim() : null,
    menu: [...document.querySelectorAll('.runtime-detail-menu-pop [role="menuitem"]')].map(node => (node.textContent || '').trim()),
  };
}

test('hidden unfocused shell captures the full-bleed runtime engines page', { timeout: 240_000 }, async () => {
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
  const root = await mkdtemp(path.join(os.tmpdir(), 'peer-item274-'));
  const home = path.join(root, 'home');
  const data = path.join(root, 'data');
  const entry = path.join(root, 'electron.mjs');
  await mkdir(home);
  seedBotShellHome({ home: data, scale: { bots: 1, messages: 0, inboxEvents: 0, memories: 0 } });
  const settingsFile = path.join(data, 'settings.json');
  const settings = JSON.parse(await readFile(settingsFile, 'utf8'));
  await writeFile(settingsFile, JSON.stringify({ ...settings, locale: 'zh-CN', appearance: { mode: 'dark', windowMaterial: 'solid' } }));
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
    const prepared = await page.evaluate(async () => {
      const catalog = await window.peerAgent.runtimeManifestsList();
      const list = await window.peerAgent.runtimeInstancesList();
      const manifest = catalog.manifests.find(item => item.id === 'antigravity_acp' || item.displayName === 'Google Antigravity');
      if (!manifest) return { error: 'missing-antigravity' };
      const instanceId = `${manifest.id.replaceAll('_', '-')}-default`;
      if (!list.instances.some(item => item.instanceId === instanceId)) {
        const saved = await window.peerAgent.runtimeInstancesUpsert({
          expectedRevision: list.revision,
          instance: {
            manifestId: manifest.id, instanceId, displayName: manifest.displayName,
            enabled: true, authMode: manifest.authModes[0].id,
          },
        });
        if (!saved.ok) return { error: saved.code ?? 'upsert-failed', supported: manifest.managedInstall ?? null };
      }
      return { instanceId, supported: Boolean(manifest.managedInstall?.supported), install: manifest.managedInstall ?? null };
    });
    assert.equal(prepared.error, undefined, JSON.stringify(prepared));
    assert.equal(prepared.supported, true, JSON.stringify(prepared));
    await page.locator('.bot-settings-button').click();
    await page.locator('[data-settings-section="runtimes"]').click();
    await page.locator('[data-runtime-instance="peer-builtin"] .llm-runtime-status[data-state="ready"]').waitFor();
    await page.waitForFunction(() => !document.querySelector('.llm-runtime-status[data-state="checking"]'));
    const settle = async () => {
      await page.evaluate(async () => {
        await document.fonts.ready;
        await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      });
    };
    const shot = async (file, scene) => {
      await settle();
      await window.evaluate(target => target.blur());
      const metrics = await page.evaluate(measure, scene);
      const frame = await cdp.send('Page.captureScreenshot', {
        format: 'png', fromSurface: true, captureBeyondViewport: true,
        clip: { x: 0, y: 0, width: 1440, height: 900, scale: 1 },
      });
      const bytes = Buffer.from(frame.data, 'base64');
      await writeFile(path.join(output, file), bytes);
      metrics.sha256 = createHash('sha256').update(bytes).digest('hex');
      metrics.window = await windowState();
      return metrics;
    };
    const report = { commit: execFileSync('git', ['rev-parse', 'HEAD'], { cwd: source, encoding: 'utf8' }).trim(), scenes: {}, pageErrors, consoleErrors };
    const expectLayout = metrics => {
      assert.ok(Math.abs(metrics.gutterLeft) <= 2 && Math.abs(metrics.gutterRight) <= 2, JSON.stringify(metrics));
      assert.ok(metrics.paddingLeft >= 32 && metrics.paddingLeft <= 36, JSON.stringify(metrics));
      assert.ok(Math.abs(metrics.paddingLeft - metrics.paddingRight) <= 1, JSON.stringify(metrics));
      assert.ok(metrics.headerButtons.length <= 2, JSON.stringify(metrics));
      assert.equal(metrics.statColumns, 3, JSON.stringify(metrics));
      assert.equal(metrics.statAligned, true, JSON.stringify(metrics));
      assert.equal(metrics.subtitleNowrap, 'nowrap', JSON.stringify(metrics));
      assert.deepEqual(metrics.glyphs, [], JSON.stringify(metrics.glyphs));
      assert.deepEqual(metrics.window, { visible: false, focused: false });
    };

    await page.locator('[data-runtime-instance="peer-builtin"]').click();
    report.scenes['01-engines-peer-obsidian.png'] = await shot('01-engines-peer-obsidian.png', 'peer-dark');
    await page.evaluate(() => { document.documentElement.dataset.theme = 'light'; });
    report.scenes['02-engines-peer-paper.png'] = await shot('02-engines-peer-paper.png', 'peer-light');
    await page.evaluate(() => { document.documentElement.dataset.theme = 'dark'; });
    for (const metrics of [report.scenes['01-engines-peer-obsidian.png'], report.scenes['02-engines-peer-paper.png']]) {
      expectLayout(metrics);
      assert.deepEqual(metrics.headerButtons, ['重新检测']);
      assert.equal(metrics.installButtonCount, 0);
      assert.deepEqual(metrics.bannerButtons, ['查看模型提供商']);
      assert.equal(metrics.listColumn, '276px');
    }

    await page.locator(`[data-runtime-instance="${prepared.instanceId}"]`).click();
    await page.locator('.runtime-detail-banner').waitFor();
    await page.locator('.runtime-detail-primary', { hasText: '一键安装' }).waitFor();
    report.scenes['03-engines-antigravity-obsidian.png'] = await shot('03-engines-antigravity-obsidian.png', 'antigravity-dark');
    await page.evaluate(() => { document.documentElement.dataset.theme = 'light'; });
    report.scenes['04-engines-antigravity-paper.png'] = await shot('04-engines-antigravity-paper.png', 'antigravity-light');
    await page.evaluate(() => { document.documentElement.dataset.theme = 'dark'; });
    for (const metrics of [report.scenes['03-engines-antigravity-obsidian.png'], report.scenes['04-engines-antigravity-paper.png']]) {
      expectLayout(metrics);
      assert.deepEqual(metrics.headerButtons, ['一键安装', '更多操作']);
      assert.equal(metrics.installButtonCount, 1);
      assert.deepEqual(metrics.bannerButtons, ['指定路径']);
    }
    assert.match(await page.locator('.runtime-detail-banner').innerText(), /可点击右上角「一键安装」部署到 Peer 受管目录/);

    await page.getByRole('button', { name: '更多操作', exact: true }).click();
    await page.locator('.runtime-detail-menu-pop').waitFor();
    report.scenes['05-engines-menu-open-obsidian.png'] = await shot('05-engines-menu-open-obsidian.png', 'menu');
    expectLayout(report.scenes['05-engines-menu-open-obsidian.png']);
    assert.deepEqual(report.scenes['05-engines-menu-open-obsidian.png'].menu, ['重新检测', '编辑配置', '克隆账号', '删除实例']);
    assert.deepEqual(pageErrors, []);
    assert.deepEqual(consoleErrors, []);
    await writeFile(path.join(output, 'measurements.json'), JSON.stringify(report, null, 2) + '\n');
  } finally {
    if (app) await closeDesktop(app);
    await rm(root, { recursive: true, force: true });
  }
});
