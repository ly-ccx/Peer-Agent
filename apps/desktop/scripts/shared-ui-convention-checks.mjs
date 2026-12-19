import { electronTestWindowPath } from './electron-test-launch.mjs';
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import path from 'node:path';
import { mkdirSync, writeFileSync, readdirSync, readFileSync } from 'node:fs';
import { execFileSync } from 'node:child_process';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { writeBotShellHistory } from './seed-bot-shell-home.mjs';
import { cutoverLegacyAutomations } from './bot-logical-history.mjs';

export const sharedUiShots = ['diagnostics', 'appearance', 'automation-list', 'automation-receipt', 'automation-editor', 'bot-chat', 'bot-image-lightbox', 'evidence-deliveries', 'resource-diff']
  .flatMap(scene => [`ui-${scene}-1280-dark.png`, `ui-${scene}-760-light.png`]);

export function seedUiAutomation({ home, workspacePath }) {
  const dir = path.join(home, 'automations');
  const runDir = path.join(dir, 'runs');
  mkdirSync(runDir, { recursive: true });
  const now = '2026-10-01T01:00:00.000Z';
  const schedule = { kind: 'daily', timezone: 'Asia/Shanghai', hour: 9, minute: 0 };
  const grant = { preset: 'observe', workspacePath, allowedCapabilityIds: [], askCapabilityIds: [], blockedCapabilityIds: [], confirmedAt: now, version: 1 };
  const budget = { timeoutMs: 60000 };
  const definition = {
    schemaVersion: 1,
    automationId: 'rc-ui-conventions',
    version: 1,
    name: 'UI 规范回归',
    prompt: '核对界面层级与键盘操作。',
    workspacePath,
    status: 'paused',
    schedule,
    grant,
    notifications: { needsAttention: 'badge_only', failed: false, succeeded: false },
    budget,
    missedRunPolicy: 'skip',
    overlapPolicy: 'skip',
    consecutiveFailures: 0,
    createdAt: now,
    updatedAt: now,
  };
  writeFileSync(path.join(dir, 'definitions.json'), `${JSON.stringify({ schemaVersion: 1, definitions: [definition] }, null, 2)}\n`);
  const run = {
    schemaVersion: 1,
    runId: 'rc-ui-conventions-receipt',
    automationId: 'rc-ui-conventions',
    idempotencyKey: 'rc-ui-conventions:receipt',
    triggerSource: 'manual',
    status: 'succeeded',
    scheduledAt: now,
    startedAt: now,
    finishedAt: now,
    createdAt: now,
    updatedAt: now,
    snapshot: { definitionVersion: 1, name: definition.name, prompt: definition.prompt, workspacePath, schedule, grant, budget },
    receipt: {
      summary: '已核对两种主题中的控件层级。',
      previousSummary: '上次已核对消息与来源引用的边界。',
      comparisonSummary: '新增键盘披露与窄窗口检查。',
      resultChanged: true,
      verifications: [],
      evidenceRefs: [],
      durationMs: 1200,
    },
  };
  writeFileSync(path.join(runDir, 'rc-ui-conventions-receipt.json'), `${JSON.stringify(run, null, 2)}\n`);
  cutoverLegacyAutomations(home);
}

export function seedSharedUiFixture({ home, bot }) {
  const workspacePath = path.join(home, 'ui-resource-workspace');
  mkdirSync(workspacePath);
  const git = args => execFileSync('git', ['-C', workspacePath, ...args], { encoding: 'utf8' }).trim();
  git(['init', '-q', '-b', 'main']);
  const content = Array.from({ length: 20 }, (_, i) => `export const item${i} = ${i};`).join('\n') + '\n';
  writeFileSync(path.join(workspacePath, 'old-name.ts'), content);
  // A wide image with four colored corners exposes accidental ellipse clipping.
  writeFileSync(path.join(workspacePath, 'preview.png'), Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAUAAAAC0CAIAAABqhmJGAAABxElEQVR42u3VsQ1AQBiGYSemUGMAnV5tACsYQAyjl1hFVDqG0euvwPMMcJd8yZs/bFOfxLQWXQJ/NVRH1PdTE8N7CRgEDAgYEDAIGBAwIGBAwCBgQMCAgEHAgIABAQMCBgEDAgYEDAgYBAwIGBAwCBgQMCBgQMAgYEDAgIABAcPbhXFerAAuMCBgQMAgYEDAgIABAYOAAQEDAgYBAwIGBAwIGAQMCBgQMCBgEDAgYEDAIGBAwICAAQGDgAEBAwIGBAwCBgQMCBgEDAgYEDAgYBAwIGBAwCBgQMCAgAEBg4ABAQMCBgQMAgYEDAgYBAwIGBAwIGAQMCBgQMCAgEHAgIABAYOAAQEDAgYEDAIGBAwIGARsAhAwIGBAwCBgQMCAgAEBg4ABAQMCBgEDAgYEDAgYBAwIGBAwIGAQMCBgQMAgYEDAgIABAYOAAQEDAgYEDAIGBAwIGAQMCBgQMCBgEDAgYEDAIGBAwICAAQGDgAEBAwIGnrJrP6N+UNSllfmttsldYEDAIGBAwICAQcCAgAEBAwIGAQMCBgQMCBgEDAgYEDAIGBAwIGBAwCBgQMCAgAEBg4ABAQMCBgEDAgYEDAgYvukG710K3Y1DwUgAAAAASUVORK5CYII=', 'base64'));
  git(['add', '.']);
  const commit = message => git(['-c', 'user.name=UI Fixture', '-c', 'user.email=fixture@example.invalid', 'commit', '-qm', message]);
  commit('fixture base');
  const baseCommit = git(['rev-parse', 'HEAD']);
  git(['mv', 'old-name.ts', 'new-name.ts']);
  writeFileSync(path.join(workspacePath, 'new-name.ts'), content.replace('item0 = 0', 'item0 = 100'));
  git(['add', '.']); commit('fixture rename');
  const image = readFileSync(path.join(workspacePath, 'preview.png'));
  const imageDataUrl = 'data:image/png;base64,' + image.toString('base64');
  if (bot) {
    const blobDigest = createHash('sha256').update(image).digest('hex');
    const blobs = path.join(home, 'project-runtime', bot.workspaceId, 'attachment-blobs');
    mkdirSync(blobs, { recursive: true });
    writeFileSync(path.join(blobs, blobDigest + '.png'), image);
    const createdAt = new Date().toISOString();
    writeBotShellHistory(home, bot.conversationId, [
      { id: 'rc-ui-user', kind: 'user_input', role: 'user', content: '整理文件命名，并说明改动。', createdAt,
        attachments: [{ id: 'rc-ui-image', kind: 'image', name: 'preview.png', mimeType: 'image/png', size: image.length, blobDigest }] },
      { id: 'rc-ui-reply', kind: 'agent_reply', role: 'assistant', createdAt,
        content: '文件已改名为 `new-name.ts`，保留现有内容并调整第一项。' },
    ]);
  }
  return {
    workspacePath, baseCommit,
    diff: git(['diff', '--find-renames', baseCommit, 'HEAD']),
    ordinaryDiff: git(['diff', '--no-renames', baseCommit, 'HEAD']),
    imageDataUrl,
  };
}

/** Mount the production delivery and Diff components in an isolated window. */
export async function buildResourceComponentFixture({ captureDirectory, uiFixture }) {
  const { build } = await import('vite');
  const desktop = fileURLToPath(new URL('..', import.meta.url));
  const output = path.join(captureDirectory, 'resource-components');
  const entryId = '\0ui-convention-fixture';
  const entry = `
    import React from 'react';
    import { createRoot } from 'react-dom/client';
    import { EvidenceDeliveries } from './renderer/src/project-agent/drawer/EvidenceDeliveries.tsx';
    import { DiffViewer } from './renderer/src/workbench/file-preview/DiffViewer.tsx';
    import './renderer/src/styles.css';
    import './renderer/src/project-agent/styles/bot-drawer.css';
    const delivery = { kind: 'image', evidenceRef: 'fixture-evidence', artifactRef: 'file:///fixture/preview.png',
      label: 'preview.png', savedPreview: { kind: 'image', dataUrl: ${JSON.stringify(uiFixture.imageDataUrl)}, width: 320, height: 180 } };
    createRoot(document.getElementById('root')).render(React.createElement('main',
      { style: { margin: '32px', padding: '24px' } },
      React.createElement('h2', null, '交付与文件对照'),
      React.createElement(EvidenceDeliveries, { deliveries: [delivery], isZh: true }),
      React.createElement('h3', null, '重命名文件对照'),
      React.createElement(DiffViewer, { diffText: ${JSON.stringify(uiFixture.ordinaryDiff)}, showFileIndex: true, isZh: true }),
      React.createElement(DiffViewer, { diffText: ${JSON.stringify(uiFixture.diff)}, isZh: true })));
  `;
  await build({ root: desktop, configFile: path.join(desktop, 'vite.config.ts'), logLevel: 'error',
    plugins: [{
      name: 'ui-convention-isolated-components',
      resolveId(id, importer) {
        if (id === entryId) return entryId;
        if (importer === entryId && id.startsWith('./')) return path.resolve(desktop, id);
      },
      load(id) { if (id === entryId) return entry; },
    }],
    build: { outDir: output, emptyOutDir: true, rollupOptions: { input: entryId,
      output: { entryFileNames: 'fixture.js' } } },
  });
  const css = readdirSync(path.join(output, 'assets')).filter(file => file.endsWith('.css'))
    .map(file => `<link rel="stylesheet" href="./assets/${file}">`).join('');
  // The fixture has no production App shell to constrain the desktop body's
  // minimum width. Its host must fit the requested viewport, like the real shell.
  writeFileSync(path.join(output, 'index.html'), `<!doctype html><html data-theme="dark"><meta charset="utf-8">${css}<style>body{min-width:0}</style><body><div id="root"></div><script type="module" src="./fixture.js"></script></body></html>`);
  return pathToFileURL(path.join(output, 'index.html')).href;
}

/** Production components and isolated stores; no real scheduling or model requests. */
export async function checkSharedUiConventions({ page, app, report, captureDirectory, uiFixture }) {
  const cases = [];
  // Establish the viewport before focusing an offscreen disclosure. Otherwise
  // Chromium may retain a document scroll from the initial, shorter window.
  await page.setViewportSize({ width: 1280, height: 900 });
  async function layouts(scene, check) {
    for (const [width, theme] of [[1280, 'dark'], [760, 'light']]) {
      await page.setViewportSize({ width, height: 900 });
      await page.evaluate(value => { document.documentElement.dataset.theme = value; }, theme);
      if (check) await check();
      await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
      assert.equal(await page.evaluate(() => document.documentElement.getBoundingClientRect().top === 0
        && document.getElementById('root')?.scrollTop === 0
        && (document.querySelector('.app-shell')?.scrollTop ?? 0) === 0
        && (document.querySelector('.bot-resource-primary')?.scrollTop ?? 0) === 0
        && (document.querySelector('.bot-shell')?.getBoundingClientRect().top ?? 0) >= 0
        && (document.querySelector('.bot-resource-layout')?.getBoundingClientRect().right ?? 0) <= innerWidth
        && document.body.getBoundingClientRect().right <= innerWidth), true,
        'the capture must not crop a scrolled root document');
      await page.screenshot({ animations: 'disabled', path: path.join(captureDirectory, `ui-${scene}-${width}-${theme}.png`) });
      cases.push({ scene, width, theme });
    }
  }
  const nav = page.locator('.settings-nav');
  await nav.getByRole('button', { name: '更新与关于', exact: true }).click();
  const diagnostics = page.locator('.settings-diagnostics-export');
  const exportButton = diagnostics.getByRole('button', { name: '导出 JSON', exact: true });
  await diagnostics.getByRole('heading', { name: '导出脱敏诊断报告' }).waitFor();
  await layouts('diagnostics', async () => {
    assert.equal(await diagnostics.locator('details, pre').count(), 0);
    await exportButton.focus();
    assert.equal(await exportButton.evaluate(node => node === document.activeElement), true);
  });
  await nav.getByRole('button', { name: '通用', exact: true }).click();
  const modes = page.getByRole('radiogroup', { name: '主题模式', exact: true });
  await modes.waitFor();
  await layouts('appearance', async () => {
    const segments = await modes.getByRole('radio').evaluateAll(nodes => nodes.map(node => {
      const style = getComputedStyle(node);
      const { left, right, width, height } = node.getBoundingClientRect();
      const control = parseFloat(style.getPropertyValue('--ui-radius-control'));
      return { radius: parseFloat(style.borderRadius), expected: control - 3,
        width, height, left, right };
    }));
    const viewportWidth = await page.evaluate(() => innerWidth);
    assert.deepEqual(await modes.getByRole('radio').allTextContents(), ['浅色', '深色', '跟随系统']);
    for (const [index, segment] of segments.entries()) {
      assert.equal(segment.radius, segment.expected, 'theme segments use the concentric inner radius');
      assert.ok(segment.radius > 0 && segment.radius < Math.min(segment.width, segment.height) / 2);
      assert.ok(segment.left >= 0 && segment.right <= viewportWidth);
      if (index > 0) assert.ok(segments[index - 1].right <= segment.left);
    }
  });
  await nav.getByRole('button', { name: '设置', exact: true }).click();
  await page.locator('.ws-pins [data-entry^="bot:"]').first().click();
  const workToggle = page.locator('.bot-work-panel-toggle');
  if (await workToggle.getAttribute('aria-expanded') === 'false') await workToggle.click();
  await page.locator('.bot-work-panel').getByRole('button', { name: '自动化与守望', exact: true }).click();
  await page.getByRole('button', { name: '管理计划', exact: true }).click();
  await page.locator('.automation-list-row').filter({ hasText: 'UI 规范回归' }).waitFor();
  await layouts('automation-list');
  await page.locator('.automation-list-row').filter({ hasText: 'UI 规范回归' }).click();
  await page.locator('.automation-latest-result').click();
  const summary = page.locator('.automation-comparison summary');
  await summary.focus(); await page.keyboard.press('Enter');
  assert.equal(await summary.evaluate(node => node.parentElement.open), true);
  assert.equal(await summary.locator('svg').count(), 1);
  await layouts('automation-receipt', async () => { await summary.focus(); });
  await page.locator('.automation-back').click();
  await page.getByRole('button', { name: '编辑', exact: true }).click();
  await page.locator('.automation-select select').waitFor();
  await layouts('automation-editor', async () => {
    const select = page.locator('.automation-select select').first();
    assert.equal(await select.evaluate(node => getComputedStyle(node).appearance), 'none');
    assert.equal(await select.locator('..').locator('svg').count(), 1);
    const typography = node => {
      const style = getComputedStyle(node);
      return { fontSize: style.fontSize, fontWeight: style.fontWeight, color: style.color };
    };
    assert.deepEqual(await select.evaluate(typography),
      await page.locator('.automation-field input').first().evaluate(typography));
    await select.focus();
    assert.equal(await select.evaluate(node => node === document.activeElement), true);
  });
  await page.locator('.bot-row').filter({ hasText: 'project-000' }).click();
  await page.getByText('文件已改名为', { exact: false }).last().waitFor();
  const image = page.locator('.bot-attachment-image');
  await image.waitFor();
  await page.waitForFunction(() => document.querySelector('.bot-attachment-image img')?.naturalWidth === 320);
  await layouts('bot-chat', async () => {
    assert.equal(await image.evaluate(node => getComputedStyle(node).borderRadius),
      await image.evaluate(node => getComputedStyle(node).getPropertyValue('--ui-radius-control').trim()),
      'Bot image attachments use the shared control radius');
    assert.equal(await image.locator('img').evaluate(node => node.naturalHeight), 180);
  });
  await layouts('bot-image-lightbox', async () => {
    if (await page.locator('.markdown-local-image-lightbox').isVisible()) await page.keyboard.press('Escape');
    await page.locator('.markdown-local-image-lightbox').waitFor({ state: 'hidden' });
    await image.focus(); await page.keyboard.press('Enter');
    await page.locator('.markdown-local-image-lightbox-stage img').waitFor();
    assert.equal(await page.locator('.markdown-local-image-lightbox-stage img').evaluate(node => node.naturalWidth), 320);
    assert.equal(await page.locator('.markdown-local-image-lightbox-panel').evaluate(node => {
      const rect = node.getBoundingClientRect();
      return rect.left >= 0 && rect.right <= window.innerWidth && rect.bottom <= window.innerHeight;
    }), true);
  });
  await page.keyboard.press('Escape');
  await page.locator('.markdown-local-image-lightbox').waitFor({ state: 'hidden' });
  const fixtureUrl = await buildResourceComponentFixture({ captureDirectory, uiFixture });
  const componentWindow = app.waitForEvent('window');
  await app.evaluate(({ app, BrowserWindow }, { url, modulePath }) => {
    const { setupElectronFixtureWindows } = process.getBuiltinModule('module').createRequire(modulePath)(modulePath);
    const createWindow = setupElectronFixtureWindows(app, BrowserWindow);
    const window = createWindow({ width: 1280, height: 900, show: false,
      webPreferences: { sandbox: true, contextIsolation: true, nodeIntegration: false, backgroundThrottling: false } });
    void window.loadURL(url);
  }, { url: fixtureUrl, modulePath: electronTestWindowPath });
  page = await componentWindow;
  page.on('pageerror', error => report.pageErrors.push(error.message));
  const artifacts = page.locator('.resource-evidence-deliveries summary');
  await artifacts.focus(); await page.keyboard.press('Enter');
  assert.equal(await artifacts.locator('svg').count(), 1);
  assert.equal(await artifacts.evaluate(node => node.parentElement.open), true);
  await layouts('evidence-deliveries', async () => {
    await artifacts.focus();
    const preview = page.locator('.resource-delivery-history img');
    await preview.waitFor();
    await page.waitForFunction(() => document.querySelector('.resource-delivery-history img')?.naturalWidth === 320);
    assert.equal(await preview.evaluate(node => node.naturalHeight), 180);
  });
  await page.locator('.resource-adapter-notice').filter({ hasText: '元数据' }).first().waitFor();
  assert.match(await page.locator('.workbench-diff-files').last().textContent(), /rename from old-name\.ts[\s\S]*rename to new-name\.ts/);
  const file = page.locator('.diff-file-index-row').filter({ hasText: 'new-name.ts' });
  await file.waitFor();
  await layouts('resource-diff', async () => {
    await page.locator('.diff-file-preview-portal').waitFor({ state: 'hidden' });
    await file.evaluate(node => node.blur());
    await file.focus();
    await page.locator('.diff-file-preview').waitFor();
    assert.equal(await page.locator('.diff-file-preview .diff-rename-arrow').count(), 0);
    assert.match(await page.locator('.diff-file-preview').textContent(), /item0 = 100/);
    assert.equal(await page.locator('.diff-file-preview-portal').evaluate(node => {
      const rect = node.getBoundingClientRect();
      return rect.left >= 0 && rect.right <= window.innerWidth && rect.bottom <= window.innerHeight;
    }), true);
  });
  report.sharedUiConventions = { keyboardDisclosure: true, svgSelect: true, rectangularPreviews: true, keyboardImagePreview: true, cases,
    limits: 'Source Electron and isolated stores; paused automation receipt. Artifact and Diff shots mount the production Evidence delivery and file comparison components with isolated inputs. Keyboard focus/activation checked; no OS picker, screen reader or installed build.' };
}
