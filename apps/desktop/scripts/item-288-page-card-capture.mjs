// Hidden, unfocused capture of the create_page direct-open card.
import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import path from 'node:path';
import test from 'node:test';
import { openCraftFixture } from './craft-electron-fixture.mjs';

const output = '/Users/yinliang/.gemini/antigravity-cli/brain/71d2dce5-5321-4860-b86b-b7cf7bbdfbf8/scratch/item-288-page-artifact-card';
const pageId = '01d249b0-page';

function installFixtureApi() {
  const record = {
    id: '01d249b0-page',
    kind: 'document',
    title: '设置界面重设计 · 表面层 Demo',
    format: 'html_canvas',
    ownerBotId: 'bot',
    revision: 1,
    updatedAt: '2026-12-09T00:00:00.000Z',
    pinned: false,
    pinRevision: 0,
    archived: false,
  };
  const version = {
    revision: 1,
    title: record.title,
    format: 'html_canvas',
    sha256: 'a'.repeat(64),
    updatedAt: record.updatedAt,
    archived: false,
    restoredFrom: null,
  };
  const off = () => () => {};
  window.peerAgent = new Proxy({
    projectAgentWorkspaceRequest: async (method) => {
      if (method === 'page.list') return { ok: true, items: [record], nextCursor: null, snapshotRevision: '1' };
      if (method === 'page.get') return { ok: true, record, version, content: '<h1>Demo</h1>' };
      return { ok: true };
    },
    preparePageCanvas: async () => ({ ok: true, partition: 'persist:item-288' }),
  }, {
    get(target, prop) {
      if (Object.prototype.hasOwnProperty.call(target, prop)) return target[prop];
      if (typeof prop === 'string' && prop.startsWith('on')) return off;
      return async () => ({ ok: true });
    },
  });
}

const fixture = `
import { useState } from 'react';
import { createRoot } from 'react-dom/client';
import { createI18n } from '@peer-agent/i18n';
import { PageArtifactCards } from './renderer/src/project-agent/conversation/PageArtifactCards.tsx';
import { WorkspacePages } from './renderer/src/project-agent/workspace/WorkspacePages.tsx';
import './renderer/src/styles.css';
import './renderer/src/project-agent/styles/bot-conversation.css';
import './renderer/src/project-agent/styles/persistent-workspace.css';

const params = new URLSearchParams(location.search);
document.documentElement.dataset.theme = params.get('theme') === 'dark' ? 'dark' : 'light';
document.documentElement.lang = 'zh-CN';
document.body.style.margin = '0';
const i18n = createI18n('zh-CN');
const artifact = {
  pageId: '${pageId}',
  title: '设置界面重设计 · 表面层 Demo',
  format: 'html_canvas',
  revision: 1,
  action: 'created',
};
function Fixture() {
  const [opened, setOpened] = useState('');
  return <div style={{ display: 'grid', gridTemplateColumns: 'minmax(0, 1fr) minmax(0, 1fr)', minHeight: '100vh' }}>
    <article className="bot-reply" style={{ padding: 28 }}>
      <div className="bot-reply-body"><div className="bot-reply-text">设计稿已经放进文档库。</div></div>
      <PageArtifactCards artifacts={[artifact]} i18n={i18n} onOpen={setOpened} />
    </article>
    <div>{opened ? <WorkspacePages zh initialPage={opened} onMatter={() => {}} /> : null}</div>
  </div>;
}
createRoot(document.getElementById('root')).render(<Fixture />);
`;

function cardMetrics() {
  const card = document.querySelector('.bot-page-card');
  if (!card) return null;
  const style = getComputedStyle(card);
  const box = card.getBoundingClientRect();
  return {
    borderTopWidth: style.borderTopWidth,
    borderRightWidth: style.borderRightWidth,
    borderBottomWidth: style.borderBottomWidth,
    borderLeftWidth: style.borderLeftWidth,
    svg: card.querySelectorAll('svg').length,
    height: Math.round(box.height),
    title: card.querySelector('.bot-page-card-title')?.textContent ?? '',
    meta: card.querySelector('.bot-page-card-meta')?.textContent ?? '',
  };
}

test('hidden unfocused Electron captures the page card in Paper and Obsidian', { timeout: 240_000 }, async (t) => {
  process.env.PEER_ELECTRON_SHOW_WINDOW = '0';
  await mkdir(output, { recursive: true });
  const { app, page, open } = await openCraftFixture(t, fixture, installFixtureApi, { width: 1280, height: 800 });
  const pageErrors = [];
  const consoleErrors = [];
  page.on('pageerror', (error) => pageErrors.push(error.message));
  page.on('console', (message) => {
    if (message.type() === 'error') consoleErrors.push(message.text());
  });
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

  await open('card', 'light', 'zh-CN');
  await page.locator('.bot-page-card').waitFor();
  await settle();
  const paperWindow = await blur();
  const paperCard = await page.evaluate(cardMetrics);
  await page.screenshot({ path: path.join(output, '01-page-card-paper.png'), animations: 'disabled' });

  await open('card', 'dark', 'zh-CN');
  await page.locator('.bot-page-card').waitFor();
  await page.locator('.bot-page-card').click();
  await page.locator(`[data-page-id="${pageId}"][aria-pressed="true"]`).waitFor();
  await page.locator('[data-page-preview="canvas"]').waitFor();
  await settle();
  const obsidianWindow = await blur();
  const obsidianCard = await page.evaluate(cardMetrics);
  const selected = await page.locator('[data-selected-page]').getAttribute('data-selected-page');
  await page.screenshot({ path: path.join(output, '02-page-card-obsidian.png'), animations: 'disabled' });

  const report = {
    paperWindow,
    obsidianWindow,
    paperCard,
    obsidianCard,
    selectedPageId: selected,
    pageErrors,
    consoleErrors,
  };
  await writeFile(path.join(output, 'assertions.json'), JSON.stringify(report, null, 2));
  for (const card of [paperCard, obsidianCard]) {
    assert.equal(card.borderTopWidth, '0px');
    assert.equal(card.borderRightWidth, '0px');
    assert.equal(card.borderBottomWidth, '0px');
    assert.equal(card.borderLeftWidth, '0px');
    assert.ok(card.svg >= 2, JSON.stringify(card));
    assert.ok(card.height >= 48 && card.height <= 52, JSON.stringify(card));
    assert.equal(card.meta, 'HTML 画布 · 已创建 · v1');
  }
  assert.equal(selected, pageId);
  assert.deepEqual(paperWindow, { visible: false, focused: false });
  assert.deepEqual(obsidianWindow, { visible: false, focused: false });
  assert.deepEqual(pageErrors, []);
  assert.deepEqual(consoleErrors, []);
});
