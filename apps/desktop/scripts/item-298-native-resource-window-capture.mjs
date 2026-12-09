// Hidden, unfocused capture of the Frost v2 native resource window.
import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import path from 'node:path';
import test from 'node:test';
import { openCraftFixture } from './craft-electron-fixture.mjs';

const output = '/Users/yinliang/.gemini/antigravity-cli/brain/71d2dce5-5321-4860-b86b-b7cf7bbdfbf8/scratch/item-298-native-resource-window';
const demoHtml = `<!doctype html><html><head><meta charset="utf-8"><title>全幅网页</title>
<style>body{margin:0;font-family:var(--font-sans,system-ui);background:var(--paper,var(--background,#f7f7f8));color:var(--ink,var(--foreground,#1c1b19))}main{padding:28px 32px}h1{margin:0 0 8px;font-size:28px}</style>
</head><body><main><h1>全幅网页正文</h1><p>HTML 预览紧贴单轨顶栏。</p></main>
${Array.from({ length: 80 }, (_, index) => `<!-- source-line ${index + 1} -->`).join('\n')}
</body></html>`;
const demoMarkdown = '# 阅读笔记\n\n独立视图的正文落在居中的阅读栏里。路径留在标题浮层，不再占一行。\n';

function installFixtureApi() {
  const params = new URLSearchParams(location.search);
  const theme = params.get('theme') === 'dark' ? 'dark' : 'light';
  const view = params.get('view') === 'markdown' ? 'markdown' : params.get('view') === 'source' ? 'source' : 'html';
  const sha = (char) => `sha256:${char.repeat(64)}`;
  const filePath = view === 'markdown' ? '/fixture/notes/readme.md' : '/fixture/demo.html';
  const observation = { sourceId: sha('a'), resourceId: sha('b'), contentVersion: sha('c'), relativePath: view === 'markdown' ? 'readme.md' : 'demo.html' };
  const mode = view === 'source' ? 'source' : 'preview';
  const context = () => ({
    viewId: 'view-298', windowId: 'window-298', generation: 1, phase: 'ready',
    title: filePath.split('/').pop(),
    owner: { workspaceId: 'bot', conversationId: 'conversation' },
    resource: { kind: 'document', mode, reference: { workspaceId: 'bot', path: filePath } },
    navigation: { top: 0, left: 0, mode },
    navigationVersion: 1,
  });
  const unavailable = async () => ({ ok: false, code: 'unavailable' });
  window.peerResource = {
    platform: 'darwin',
    initialAppearance: { mode: theme, palette: 'frost' },
    initialLocale: 'zh-CN',
    onAppearanceChanged: () => () => {},
    onFullscreenChange: () => () => {},
    onCheckpointRequest: () => () => {},
    onCloseBlocked: () => () => {},
    prepareFeedback: async () => ({ ok: false, status: 'source_unavailable' }),
    bootstrap: async () => ({ ok: true, persisted: true, context: context() }),
    ready: async () => ({ ok: true, context: context() }),
    read: async () => ({
      ok: true, status: 'ok',
      document: { ok: true, status: 'ok', media: 'text', content: view === 'markdown' ? (window.__ITEM298_MD || '') : (window.__ITEM298_HTML || ''), observation },
    }),
    navigation: async (request) => ({ ok: true, persisted: true, context: { ...context(), navigation: request.navigation, navigationVersion: request.sequence || 1 } }),
    acknowledgeCheckpoint: async () => ({ ok: true }),
    returnToSource: async () => ({ ok: true, returnStatus: 'returned', context: context() }),
    close: async () => ({ ok: true }),
    resourceEdits: {
      onChanged: () => () => {}, open: unavailable, resume: unavailable, cancelOpen: async () => ({ ok: true }),
      read: unavailable, acquire: unavailable, save: unavailable, discard: async () => ({ ok: true }), close: async () => ({ ok: true }),
      list: async () => ({ ok: true, drafts: [] }), history: async () => ({ ok: true, entries: [] }), readSnapshot: unavailable,
      cleanup: async () => ({ ok: true }), archive: async () => ({ ok: true }), clearDelivery: async () => ({ ok: true }),
      submit: unavailable, continueSubmission: unavailable, operationStatus: unavailable, reconcileSubmission: unavailable,
      cancelSubmission: async () => ({ ok: true }), decideSubmissionPermission: async () => ({ ok: true }),
      readExecution: unavailable, readSubmission: unavailable,
    },
  };
  document.documentElement.dataset.os = 'darwin';
}

const fixture = `
import { createRoot } from 'react-dom/client';
import { AppearanceProvider } from './renderer/src/appearance/AppearanceProvider.tsx';
import { ConfirmProvider } from './renderer/src/app/components/ConfirmProvider.tsx';
import { NativeResourceWindow } from './renderer/src/workbench/NativeResourceWindow.tsx';
import './renderer/src/styles.css';

window.__ITEM298_HTML = ${JSON.stringify(demoHtml)};
window.__ITEM298_MD = ${JSON.stringify(demoMarkdown)};
document.documentElement.lang = 'zh-CN';
document.documentElement.dataset.os = 'darwin';
document.documentElement.style.height = '100%';
document.body.style.margin = '0';
document.body.style.height = '100%';
const root = document.getElementById('root');
root.style.height = '100%';
createRoot(root).render(<AppearanceProvider><ConfirmProvider><NativeResourceWindow /></ConfirmProvider></AppearanceProvider>);
`;

function sceneFacts() {
  const rectOf = (node) => {
    if (!node) return null;
    const box = node.getBoundingClientRect();
    return { top: box.top, right: box.right, bottom: box.bottom, left: box.left, width: box.width, height: box.height };
  };
  const header = document.querySelector('.resource-native-header');
  const shell = document.querySelector('.resource-native-shell');
  const content = document.querySelector('.resource-native-content');
  const frame = document.querySelector('iframe[data-peer-html-preview="sandbox"]');
  const track = document.querySelector('.resource-native-header .resource-document-modes');
  const active = document.querySelector('.resource-native-header .resource-document-mode[aria-selected="true"]');
  const inactive = document.querySelector('.resource-native-header .resource-document-mode[aria-selected="false"]');
  const popover = document.querySelector('.resource-native-path-popover');
  const sourceCopy = document.querySelector('.resource-native-reading .workbench-source-copy');
  const body = document.querySelector('.resource-document-body');
  if (!header || !shell || !content) return null;
  const shellStyle = getComputedStyle(shell);
  const contentStyle = getComputedStyle(content);
  const headerText = header.innerText || '';
  const headerButtons = [...header.querySelectorAll('button')];
  return {
    headerHeight: Math.round(header.getBoundingClientRect().height),
    shellPaddingTop: Number.parseFloat(shellStyle.paddingTop),
    shellPaddingLeft: Number.parseFloat(shellStyle.paddingLeft),
    contentBorderWidth: Number.parseFloat(contentStyle.borderTopWidth),
    hasSeparateViewText: headerText.includes('独立视图') || headerText.includes('Separate view'),
    hasTopRightCloseButton: headerButtons.some((button) => {
      const name = `${button.getAttribute('aria-label') || ''} ${button.textContent || ''}`;
      return name.includes('关闭此窗口') || name.includes('Close this window') || name.includes('×');
    }),
    htmlCanvasTop: frame ? Math.round(frame.getBoundingClientRect().top) : null,
    segmentedSelectedLabel: active ? active.textContent : null,
    pathPopoverOpen: !!popover,
    trackRect: rectOf(track),
    activeTabRect: rectOf(active),
    inactiveTabRect: rectOf(inactive),
    sourceCopyRect: rectOf(sourceCopy),
    bodyRect: rectOf(body),
    sourceScrollable: body ? body.scrollHeight > body.clientHeight + 24 : false,
  };
}

test('hidden unfocused Electron renders the Frost v2 native resource window', { timeout: 240_000 }, async (t) => {
  process.env.PEER_ELECTRON_SHOW_WINDOW = '0';
  await mkdir(output, { recursive: true });
  const pageErrors = [];
  const consoleErrors = [];
  const { app, page, open } = await openCraftFixture(t, fixture, installFixtureApi, { width: 1280, height: 800 });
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
  const scenes = {};
  const windows = {};

  await open('html', 'light');
  await page.frameLocator('iframe[data-peer-html-preview="sandbox"]').getByRole('heading', { name: '全幅网页正文' }).waitFor();
  await settle();
  scenes['01'] = await page.evaluate(sceneFacts);
  windows['01'] = await blur();
  await page.screenshot({ path: path.join(output, '01-native-html-paper.png'), animations: 'disabled' });

  await open('html', 'dark');
  await page.frameLocator('iframe[data-peer-html-preview="sandbox"]').getByRole('heading', { name: '全幅网页正文' }).waitFor();
  await settle();
  scenes['02'] = await page.evaluate(sceneFacts);
  windows['02'] = await blur();
  await page.screenshot({ path: path.join(output, '02-native-html-obsidian.png'), animations: 'disabled' });

  await open('markdown', 'light');
  await page.getByRole('heading', { name: '阅读笔记', exact: true }).waitFor();
  await page.locator('.resource-native-title-trigger').click();
  await page.getByRole('dialog', { name: '本地文件路径' }).waitFor();
  await page.getByRole('button', { name: '复制路径', exact: true }).waitFor();
  await settle();
  scenes['03'] = await page.evaluate(sceneFacts);
  windows['03'] = await blur();
  await page.screenshot({ path: path.join(output, '03-native-path-popover-paper.png'), animations: 'disabled' });

  await open('source', 'dark');
  await page.getByRole('tab', { name: '源码', exact: true }).waitFor();
  await page.locator('.source-line').first().waitFor();
  await page.locator('.workbench-source-copy').waitFor();
  const sourceScroll = await page.evaluate(() => {
    const body = document.querySelector('.resource-document-body');
    if (!body) return null;
    const before = body.scrollTop;
    body.scrollTop = body.scrollHeight;
    const moved = body.scrollTop > 40;
    body.scrollTop = before;
    return { scrollHeight: body.scrollHeight, clientHeight: body.clientHeight, moved };
  });
  await settle();
  scenes['04'] = await page.evaluate(sceneFacts);
  scenes['04'].sourceScroll = sourceScroll;
  windows['04'] = await blur();
  await page.screenshot({ path: path.join(output, '04-native-source-obsidian.png'), animations: 'disabled' });

  const report = {
    headerHeight: scenes['01']?.headerHeight ?? null,
    shellPaddingTop: scenes['01']?.shellPaddingTop ?? null,
    shellPaddingLeft: scenes['01']?.shellPaddingLeft ?? null,
    contentBorderWidth: scenes['01']?.contentBorderWidth ?? null,
    hasSeparateViewText: scenes['01']?.hasSeparateViewText ?? null,
    hasTopRightCloseButton: scenes['01']?.hasTopRightCloseButton ?? null,
    htmlCanvasTop: scenes['01']?.htmlCanvasTop ?? null,
    segmentedSelectedLabel: { '01': scenes['01']?.segmentedSelectedLabel ?? null, '04': scenes['04']?.segmentedSelectedLabel ?? null },
    trackRect: scenes['01']?.trackRect ?? null,
    activeTabRect: scenes['01']?.activeTabRect ?? null,
    inactiveTabRect: scenes['01']?.inactiveTabRect ?? null,
    sourceCopyRect: scenes['04']?.sourceCopyRect ?? null,
    bodyRect: scenes['04']?.bodyRect ?? null,
    windowVisible: Object.values(windows).some((item) => item.visible),
    windowFocused: Object.values(windows).some((item) => item.focused),
    pageErrors,
    consoleErrors,
    scenes,
    windows,
  };
  await writeFile(path.join(output, 'report.json'), `${JSON.stringify(report, null, 2)}\n`);

  for (const id of ['01', '02', '03', '04']) {
    const facts = scenes[id];
    assert.ok(facts, `${id} facts missing`);
    assert.equal(facts.headerHeight, 48, id);
    assert.equal(facts.shellPaddingTop, 0, id);
    assert.equal(facts.shellPaddingLeft, 0, id);
    assert.equal(facts.contentBorderWidth, 0, id);
    assert.equal(facts.hasSeparateViewText, false, id);
    assert.equal(facts.hasTopRightCloseButton, false, id);
    assert.deepEqual(windows[id], { visible: false, focused: false }, id);
    assert.equal(Math.round(facts.trackRect.height), 28, id);
    assert.equal(Math.round(facts.activeTabRect.height), 22, id);
    assert.ok(Math.abs(facts.activeTabRect.height - facts.inactiveTabRect.height) <= 1, id);
    assert.ok(facts.activeTabRect.top >= facts.trackRect.top - 0.5, id);
    assert.ok(facts.activeTabRect.bottom <= facts.trackRect.bottom + 0.5, id);
  }
  const source = scenes['04'];
  assert.ok(source.sourceCopyRect.height <= 32, JSON.stringify(source.sourceCopyRect));
  assert.ok(source.sourceCopyRect.left > source.bodyRect.left + source.bodyRect.width * 0.5, JSON.stringify({ copy: source.sourceCopyRect, body: source.bodyRect }));
  assert.equal(source.sourceScroll?.moved, true);
  assert.ok(scenes['01'].htmlCanvasTop <= 50, JSON.stringify(scenes['01']));
  assert.ok(scenes['02'].htmlCanvasTop <= 50, JSON.stringify(scenes['02']));
  assert.equal(scenes['01'].segmentedSelectedLabel, '正文');
  assert.equal(scenes['04'].segmentedSelectedLabel, '源码');
  assert.equal(scenes['03'].pathPopoverOpen, true);
  assert.equal(report.windowVisible, false);
  assert.equal(report.windowFocused, false);
  assert.deepEqual(pageErrors, []);
  assert.deepEqual(consoleErrors, []);
});
