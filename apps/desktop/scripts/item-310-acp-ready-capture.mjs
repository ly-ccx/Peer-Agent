// Hidden, unfocused capture of Settings → 执行引擎 after ACP admission.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { access, mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import test from 'node:test';
import { launchElectronTest } from './electron-test-launch.mjs';
import { seedBotShellHome } from './seed-bot-shell-home.mjs';
import { closeDesktop } from '../../../scripts/release/pre-release-realworld-desktop.mjs';

const output = process.env.PEER_CAPTURE_OUT || path.join(os.tmpdir(), 'item-310-acp-ready-and-layout');
const source = fileURLToPath(new URL('../../../', import.meta.url));
const desktop = path.join(source, 'apps/desktop');
const userHome = os.homedir();

function measure() {
  const detail = document.querySelector('.runtime-detail');
  const frame = detail?.getBoundingClientRect();
  const inside = (node) => {
    if (!node || !frame) return false;
    const rect = node.getBoundingClientRect();
    return rect.width > 1 && rect.height > 1
      && rect.left >= frame.left - 0.5
      && rect.right <= frame.right + 0.5
      && rect.right <= window.innerWidth + 0.5;
  };
  const text = (node) => (node?.textContent || '').replace(/\s+/g, ' ').trim();
  const cards = [...document.querySelectorAll('.runtime-stat-cell')];
  const executable = [...document.querySelectorAll('.runtime-detail-row')].find(row => text(row.querySelector('dt')) === '可执行文件');
  const statuses = [...document.querySelectorAll('.llm-runtime-card')].map(card => {
    const status = card.querySelector('.llm-runtime-status');
    const statusRect = status?.getBoundingClientRect();
    const cardRect = card.getBoundingClientRect();
    return {
      id: card.getAttribute('data-runtime-instance'),
      name: text(card.querySelector('strong')),
      status: text(status),
      state: status?.getAttribute('data-state') || '',
      statusInsideCard: Boolean(statusRect && cardRect && statusRect.right <= cardRect.right + 0.5 && statusRect.width > 1),
    };
  });
  const setDefault = [...document.querySelectorAll('.runtime-stat-cell button, .runtime-detail button')]
    .find(button => text(button) === '设为新对话默认');
  const recheck = document.querySelector('.runtime-detail-actions .runtime-detail-probe');
  const more = document.querySelector('.runtime-detail-actions .runtime-detail-more');
  return {
    detailHorizontalOverflowPx: detail ? detail.scrollWidth - detail.clientWidth : null,
    recheckButtonInsideBounds: inside(recheck),
    moreButtonInsideBounds: inside(more),
    summaryCardsAllInsideBounds: cards.length > 0 && cards.every(inside),
    executableRowInsideBounds: inside(executable),
    executable: text(executable),
    modelSummary: text(cards[2] || cards.at(-1)),
    boundary: text(document.querySelector('.runtime-boundary-note')),
    detailStatus: text(document.querySelector('.runtime-detail .llm-runtime-status')),
    setDefaultButtonDisabled: setDefault ? setDefault.disabled : null,
    statuses,
    cardCount: cards.length,
  };
}

async function existing(candidates) {
  for (const candidate of candidates) {
    if (!candidate) continue;
    try {
      await access(candidate);
      return candidate;
    } catch { /* try the next candidate */ }
  }
  return undefined;
}

test('hidden unfocused shell shows admitted ACP engines without detail overflow', { timeout: 300_000 }, async () => {
  process.env.PEER_ELECTRON_SHOW_WINDOW = '0';
  const core = await existing([
    process.env.PEER_SMOKE_CORE_PATH,
    path.join(source, 'target/debug/peer-native'),
  ]);
  const vault = await existing([
    process.env.PEER_CREDENTIAL_HELPER_PATH,
    path.join(source, 'target/debug/examples/vault-fixture'),
  ]);
  const antigravity = await existing([
    path.join(userHome, '.peer-agent/runtimes/managed/antigravity_acp/1.5.2/agy_acp_server.par'),
  ]);
  const opencode = await existing([
    path.join(userHome, '.opencode/bin/opencode'),
    path.join(userHome, '.local/bin/opencode'),
  ]);
  const cursorAgent = await existing([
    path.join(userHome, '.local/bin/cursor-agent'),
  ]);
  assert.ok(core, 'peer-native is required');
  assert.ok(vault, 'vault-fixture is required');
  assert.ok(antigravity, 'managed Antigravity 1.5.2 is required');
  assert.ok(opencode, 'OpenCode is required');
  assert.ok(cursorAgent, 'Cursor Agent is required for the list-status check');
  await mkdir(output, { recursive: true });
  const root = await mkdtemp(path.join(os.tmpdir(), 'peer-item310-'));
  const electronHome = path.join(root, 'home');
  const data = path.join(root, 'data');
  const entry = path.join(root, 'electron.mjs');
  await mkdir(electronHome);
  seedBotShellHome({ home: data, scale: { bots: 1, messages: 0, inboxEvents: 0, memories: 0 } });
  const settingsFile = path.join(data, 'settings.json');
  const settings = JSON.parse(await readFile(settingsFile, 'utf8'));
  await writeFile(settingsFile, JSON.stringify({
    ...settings,
    locale: 'zh-CN',
    appearance: { mode: 'light', windowMaterial: 'solid' },
  }));
  await writeFile(path.join(data, '.synthetic-vault-key'), Buffer.alloc(32, 17), { mode: 0o600 });
  await writeFile(entry, `
    import { app } from 'electron';
    app.setPath('home', ${JSON.stringify(electronHome)});
    app.setPath('userData', ${JSON.stringify(path.join(root, 'chromium'))});
    await import(${JSON.stringify(pathToFileURL(path.join(desktop, 'electron/main/main.mjs')).href)});
  `);
  const pageErrors = [];
  const consoleErrors = [];
  let app;
  try {
    app = await launchElectronTest({
      args: [entry], cwd: desktop, timeout: 40_000,
      env: {
        ...process.env,
        HOME: userHome,
        PEER_ELECTRON_SHOW_WINDOW: '0',
        PEER_AGENT_HOME: data,
        PEER_AGENT_DISABLE_LEGACY_MIGRATION: '1',
        PEER_CORE_BINARY_PATH: core,
        PEER_CREDENTIAL_HELPER_PATH: vault,
      },
    });
    const page = await app.firstWindow();
    page.on('console', message => { if (message.type() === 'error') consoleErrors.push(message.text()); });
    page.on('pageerror', error => pageErrors.push(error.message));
    page.setDefaultTimeout(90_000);
    await page.emulateMedia({ reducedMotion: 'reduce' });
    const cdp = await page.context().newCDPSession(page);
    const browserWindow = await app.browserWindow(page);
    const windowState = () => browserWindow.evaluate(target => ({
      visible: target.isVisible(), focused: target.isFocused(),
    }));
    const resize = async (width, height) => {
      await browserWindow.evaluate((target, size) => target.setContentSize(size.width, size.height), { width, height });
      await cdp.send('Emulation.setDeviceMetricsOverride', {
        width, height, deviceScaleFactor: 1, mobile: false,
      });
      await page.evaluate(async () => {
        await document.fonts.ready;
        await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      });
    };
    assert.deepEqual(await windowState(), { visible: false, focused: false });
    const prepared = await page.evaluate(async ({ binaries }) => {
      const catalog = await window.peerAgent.runtimeManifestsList();
      let list = await window.peerAgent.runtimeInstancesList();
      const saved = [];
      for (const spec of binaries) {
        const manifest = catalog.manifests.find(item => item.id === spec.id);
        if (!manifest) return { error: `missing-${spec.id}` };
        const instanceId = `${manifest.id.replaceAll('_', '-')}-default`;
        if (!list.instances.some(item => item.instanceId === instanceId)) {
          const receipt = await window.peerAgent.runtimeInstancesUpsert({
            expectedRevision: list.revision,
            instance: {
              manifestId: manifest.id,
              instanceId,
              displayName: manifest.displayName,
              enabled: true,
              authMode: manifest.authModes[0].id,
              binaryPath: spec.binaryPath,
            },
          });
          if (!receipt.ok) return { error: receipt.code || 'upsert-failed', spec: spec.id };
          list = { ...list, revision: receipt.value.revision };
        }
        saved.push(instanceId);
      }
      return { saved };
    }, {
      binaries: [
        { id: 'antigravity_acp', binaryPath: antigravity },
        { id: 'opencode', binaryPath: opencode },
        { id: 'cursor_agent', binaryPath: cursorAgent },
      ],
    });
    assert.equal(prepared.error, undefined, JSON.stringify(prepared));
    await page.locator('.bot-settings-button').click();
    await page.locator('[data-settings-section="runtimes"]').click();
    await page.locator('[data-runtime-instance="antigravity-acp-default"] .llm-runtime-status[data-state="ready"]').waitFor();
    await page.locator('[data-runtime-instance="opencode-default"] .llm-runtime-status[data-state="ready"]').waitFor();
    const shot = async (file, theme) => {
      await page.evaluate(next => { document.documentElement.dataset.theme = next; }, theme);
      await page.locator(`html[data-theme="${theme}"]`).waitFor();
      await browserWindow.evaluate(target => target.blur());
      const metrics = await page.evaluate(measure);
      const size = await page.evaluate(() => ({ width: window.innerWidth, height: window.innerHeight }));
      const frame = await cdp.send('Page.captureScreenshot', {
        format: 'png', fromSurface: true, captureBeyondViewport: true,
        clip: { x: 0, y: 0, width: size.width, height: size.height, scale: 1 },
      });
      await writeFile(path.join(output, file), Buffer.from(frame.data, 'base64'));
      metrics.theme = theme;
      metrics.viewport = size;
      metrics.window = await windowState();
      return metrics;
    };
    const expectReady = (metrics, version) => {
      assert.equal(metrics.detailHorizontalOverflowPx <= 0, true, JSON.stringify(metrics));
      assert.equal(metrics.recheckButtonInsideBounds, true, JSON.stringify(metrics));
      assert.equal(metrics.moreButtonInsideBounds, true, JSON.stringify(metrics));
      assert.equal(metrics.summaryCardsAllInsideBounds, true, JSON.stringify(metrics));
      assert.equal(metrics.executableRowInsideBounds, true, JSON.stringify(metrics));
      assert.equal(metrics.setDefaultButtonDisabled, false, JSON.stringify(metrics));
      assert.match(metrics.detailStatus, new RegExp(`就绪 · v${version.replaceAll('.', '\\.')}`));
      assert.deepEqual(metrics.window, { visible: false, focused: false });
      for (const row of metrics.statuses) {
        if (['Google Antigravity', 'OpenCode', 'Cursor Agent'].includes(row.name)) {
          assert.equal(row.statusInsideCard, true, JSON.stringify(row));
          assert.notEqual(row.status, '');
        }
      }
    };
    await resize(1040, 760);
    await page.locator('[data-runtime-instance="antigravity-acp-default"]').click();
    const narrowPaper = await shot('01-antigravity-ready-narrow-paper.png', 'light');
    const narrowObsidian = await shot('02-antigravity-ready-narrow-obsidian.png', 'dark');
    expectReady(narrowPaper, '1.5.2');
    expectReady(narrowObsidian, '1.5.2');
    assert.match(narrowPaper.boundary, /已接入标准 ACP 权限回调/);
    assert.match(narrowPaper.executable, /agy_acp_server\.par/);
    await resize(1280, 860);
    await page.evaluate(() => { document.documentElement.dataset.theme = 'light'; });
    await page.locator('[data-runtime-instance="opencode-default"]').click();
    const opencodePaper = await shot('03-opencode-ready-paper.png', 'light');
    expectReady(opencodePaper, '2.4.6');
    assert.match(opencodePaper.boundary, /v2\.4\.5 及以上已验证/);
    assert.equal(pageErrors.length, 0, JSON.stringify(pageErrors));
    assert.equal(consoleErrors.length, 0, JSON.stringify(consoleErrors));
    const report = {
      commit: execFileSync('git', ['rev-parse', 'HEAD'], { cwd: source, encoding: 'utf8' }).trim(),
      windowVisible: false,
      windowFocused: false,
      pageErrors,
      consoleErrors,
      detailHorizontalOverflowPx: Math.max(
        narrowPaper.detailHorizontalOverflowPx,
        narrowObsidian.detailHorizontalOverflowPx,
        opencodePaper.detailHorizontalOverflowPx,
      ),
      recheckButtonInsideBounds: narrowPaper.recheckButtonInsideBounds && narrowObsidian.recheckButtonInsideBounds && opencodePaper.recheckButtonInsideBounds,
      moreButtonInsideBounds: narrowPaper.moreButtonInsideBounds && narrowObsidian.moreButtonInsideBounds && opencodePaper.moreButtonInsideBounds,
      summaryCardsAllInsideBounds: narrowPaper.summaryCardsAllInsideBounds && narrowObsidian.summaryCardsAllInsideBounds && opencodePaper.summaryCardsAllInsideBounds,
      executableRowInsideBounds: narrowPaper.executableRowInsideBounds && narrowObsidian.executableRowInsideBounds && opencodePaper.executableRowInsideBounds,
      antigravityStatusReady: narrowPaper.detailStatus.includes('就绪 · v1.5.2') && narrowObsidian.detailStatus.includes('就绪 · v1.5.2'),
      opencode246StatusReady: opencodePaper.detailStatus.includes('就绪 · v2.4.6'),
      setDefaultButtonDisabled: narrowPaper.setDefaultButtonDisabled || opencodePaper.setDefaultButtonDisabled,
      scenes: {
        '01-antigravity-ready-narrow-paper.png': narrowPaper,
        '02-antigravity-ready-narrow-obsidian.png': narrowObsidian,
        '03-opencode-ready-paper.png': opencodePaper,
      },
    };
    await writeFile(path.join(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
    assert.equal(report.windowVisible, false);
    assert.equal(report.windowFocused, false);
    assert.equal(report.detailHorizontalOverflowPx <= 0, true);
    assert.equal(report.antigravityStatusReady, true);
    assert.equal(report.opencode246StatusReady, true);
    assert.equal(report.setDefaultButtonDisabled, false);
  } finally {
    // A live core can outlast closeDesktop's quit budget after the shots are
    // already on disk. Kill it, and keep the assertion that actually failed.
    if (app) {
      try { await closeDesktop(app); } catch { /* process is signaled inside closeDesktop */ }
    }
    await rm(root, { recursive: true, force: true });
  }
});
