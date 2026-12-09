// Hidden, unfocused capture of sandboxed HTML preview inside ScopedDocumentPage.
import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import path from 'node:path';
import test from 'node:test';
import { openCraftFixture } from './craft-electron-fixture.mjs';

const output = '/Users/yinliang/.gemini/antigravity-cli/brain/71d2dce5-5321-4860-b86b-b7cf7bbdfbf8/scratch/item-290-html-preview';
const demoPath = '/fixture/settings-redesign-demo.html';
const demoHtml = `<!doctype html>
<html>
<head>
<meta charset="utf-8">
<title>设置界面重设计</title>
<style>
  html, body { min-height: 100%; }
  body { margin: 0; font-family: var(--font-sans, system-ui); background: var(--paper, var(--background, #f4f1ea)); color: var(--ink, var(--foreground, #1c1b19)); }
  main { padding: 28px 32px 40px; }
  h1 { margin: 0 0 8px; font-size: 32px; letter-spacing: -0.03em; }
  .lead { margin: 0 0 22px; color: var(--ink-muted, var(--muted-foreground, #5c5852)); }
  .grid { display: grid; grid-template-columns: 1fr 1fr; gap: 16px; }
  button.card { text-align: left; border: 1px solid var(--border, #e4e0d8); background: var(--card, var(--paper-raised, #fff)); color: inherit; border-radius: 16px; padding: 18px; cursor: pointer; }
  button.card[aria-pressed="true"] { outline: 2px solid var(--ui-focus-color, #6d675d); }
  .kicker { font-size: 12px; letter-spacing: 0.08em; text-transform: uppercase; color: var(--ink-subtle, #8a847a); }
  h2 { margin: 6px 0; font-size: 20px; }
  p { margin: 0; }
</style>
</head>
<body>
<main>
  <h1>设置界面重设计</h1>
  <p class="lead" id="status">选择一张表面卡片，查看当前方案。</p>
  <div class="grid">
    <button class="card" type="button" aria-pressed="true" data-name="Paper">
      <div class="kicker">Surface</div>
      <h2>Paper</h2>
      <p>浅色纸面，正文直接铺开。</p>
    </button>
    <button class="card" type="button" aria-pressed="false" data-name="Obsidian">
      <div class="kicker">Surface</div>
      <h2>Obsidian</h2>
      <p>深色石面，控件保持同一结构。</p>
    </button>
  </div>
</main>
<script>
  const status = document.getElementById('status');
  for (const card of document.querySelectorAll('.card')) {
    card.addEventListener('click', () => {
      for (const other of document.querySelectorAll('.card')) other.setAttribute('aria-pressed', 'false');
      card.setAttribute('aria-pressed', 'true');
      status.textContent = '当前方案：' + card.dataset.name;
    });
  }
</script>
</body>
</html>`;

function installFixtureApi() {
  const sha = (char) => `sha256:${char.repeat(64)}`;
  const observation = {
    sourceId: sha('a'),
    resourceId: sha('b'),
    contentVersion: sha('c'),
    relativePath: 'settings-redesign-demo.html',
  };
  const off = () => () => {};
  window.peerAgent = new Proxy({
    readFile: async (_conversation, _root, _relative, reference) => {
      const html = window.__ITEM290_HTML || '';
      if (reference && reference.metadataOnly) {
        return { ok: true, status: 'ok', metadataOnly: true, content: '', resolvedPath: reference.path, identity: observation, observation };
      }
      return { ok: true, status: 'ok', content: html, resolvedPath: reference.path, observation };
    },
    getSettings: async () => ({ locale: 'zh-CN', appearance: { mode: 'light', palette: 'frost' } }),
  }, {
    get(target, prop) {
      if (Object.prototype.hasOwnProperty.call(target, prop)) return target[prop];
      if (prop === 'resourceEdits' || prop === 'resourceWindowOpen') return undefined;
      if (typeof prop === 'string' && prop.startsWith('on')) return off;
      return async () => ({ ok: true });
    },
  });
}

const fixture = `
import { useState } from 'react';
import { createRoot } from 'react-dom/client';
import { ScopedDocumentPage } from './renderer/src/workbench/ScopedDocumentPage.tsx';
import './renderer/src/styles.css';
import './renderer/src/workbench/resource-workspace.css';

window.__ITEM290_HTML = ${JSON.stringify(demoHtml)};
const params = new URLSearchParams(location.search);
document.documentElement.dataset.theme = params.get('theme') === 'dark' ? 'dark' : 'light';
document.documentElement.dataset.palette = 'frost';
document.documentElement.lang = 'zh-CN';
document.documentElement.style.height = '100%';
document.body.style.margin = '0';
document.body.style.height = '100%';
const root = document.getElementById('root');
root.style.height = '100%';

function Fixture() {
  const [mode, setMode] = useState('preview');
  return <div className="document-view">
    <div className="document-stage">
      <ScopedDocumentPage active isZh workspaceId="bot" tab={{ id: 'html-demo', absPath: ${JSON.stringify(demoPath)}, mode }} onModeChange={(_id, next) => setMode(next)} />
    </div>
  </div>;
}
createRoot(root).render(<Fixture />);
`;

function previewFacts() {
  const frame = document.querySelector('iframe[data-peer-html-preview="sandbox"]');
  const host = document.querySelector('.resource-document-body');
  const tab = [...document.querySelectorAll('[role="tab"]')].find((node) => node.textContent === '正文');
  if (!frame || !host || !tab) return null;
  const frameBox = frame.getBoundingClientRect();
  const hostBox = host.getBoundingClientRect();
  return {
    sandbox: frame.getAttribute('sandbox'),
    referrerPolicy: frame.getAttribute('referrerpolicy'),
    previewDisabled: tab.hasAttribute('disabled') || tab.getAttribute('aria-disabled') === 'true',
    ariaSelected: tab.getAttribute('aria-selected'),
    iframeRect: { x: frameBox.x, y: frameBox.y, width: frameBox.width, height: frameBox.height },
    hostWidth: hostBox.width,
  };
}

test('hidden unfocused Electron renders workbench HTML preview in Paper and Obsidian', { timeout: 240_000 }, async (t) => {
  process.env.PEER_ELECTRON_SHOW_WINDOW = '0';
  await mkdir(output, { recursive: true });
  const pageErrors = [];
  const consoleErrors = [];
  const { app, page, open } = await openCraftFixture(t, fixture, installFixtureApi, { width: 1280, height: 900 });
  page.setDefaultTimeout(20_000);
  page.on('pageerror', (error) => pageErrors.push(error.message));
  page.on('console', (message) => { if (message.type() === 'error') consoleErrors.push(message.text()); });
  const blur = () => app.evaluate(({ BrowserWindow }) => {
    const win = BrowserWindow.getAllWindows()[0];
    win.blur();
    return { visible: win.isVisible(), focused: win.isFocused() };
  });
  const settle = async () => {
    await page.evaluate(async () => {
      await document.fonts.ready;
      await new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    });
  };
  const openTheme = async (theme) => {
    await open('preview', theme, 'zh-CN');
    await page.locator('iframe[data-peer-html-preview="sandbox"]').waitFor();
    await page.frameLocator('iframe[data-peer-html-preview="sandbox"]').getByRole('heading', { name: '设置界面重设计' }).waitFor();
    await settle();
  };

  await openTheme('light');
  const paper = await page.evaluate(previewFacts);
  const paperWindow = await blur();
  await page.screenshot({ path: path.join(output, '01-html-preview-paper.png'), animations: 'disabled' });

  await page.getByRole('tab', { name: '源码', exact: true }).click();
  await page.locator('.source-line').first().waitFor();
  await settle();
  const sourceWindow = await blur();
  const sourceShowsMarkup = await page.locator('.source-line-text').filter({ hasText: '设置界面重设计' }).count();
  await page.screenshot({ path: path.join(output, '03-html-source-paper.png'), animations: 'disabled' });

  await openTheme('dark');
  const obsidian = await page.evaluate(previewFacts);
  const obsidianWindow = await blur();
  await page.screenshot({ path: path.join(output, '02-html-preview-obsidian.png'), animations: 'disabled' });

  const report = {
    defaultMode: 'preview',
    previewDisabled: false,
    sandbox: paper?.sandbox ?? null,
    referrerPolicy: paper?.referrerPolicy ?? null,
    iframeRect: paper?.iframeRect ?? null,
    obsidianIframeRect: obsidian?.iframeRect ?? null,
    ariaSelected: paper?.ariaSelected ?? null,
    pageErrors,
    consoleErrors,
    paperWindow,
    obsidianWindow,
    sourceWindow,
  };
  await writeFile(path.join(output, 'report.json'), `${JSON.stringify(report, null, 2)}\n`);

  for (const facts of [paper, obsidian]) {
    assert.ok(facts, 'preview facts missing');
    assert.equal(facts.sandbox, 'allow-scripts');
    assert.equal(facts.referrerPolicy, 'no-referrer');
    assert.equal(facts.previewDisabled, false);
    assert.equal(facts.ariaSelected, 'true');
    assert.ok(facts.iframeRect.height >= 400, JSON.stringify(facts.iframeRect));
    assert.ok(Math.abs(facts.iframeRect.width - facts.hostWidth) <= 2, JSON.stringify(facts));
  }
  assert.ok(sourceShowsMarkup > 0);
  assert.deepEqual(paperWindow, { visible: false, focused: false });
  assert.deepEqual(obsidianWindow, { visible: false, focused: false });
  assert.deepEqual(sourceWindow, { visible: false, focused: false });
  assert.deepEqual(pageErrors, []);
  assert.deepEqual(consoleErrors, []);
});
