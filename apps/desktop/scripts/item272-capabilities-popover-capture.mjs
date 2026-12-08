// Hidden, unfocused full-shell capture of the session capabilities popover.
import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import path from 'node:path';
import test from 'node:test';
import { openCraftFixture } from './craft-electron-fixture.mjs';

const output = '/Users/yinliang/.gemini/antigravity-cli/brain/71d2dce5-5321-4860-b86b-b7cf7bbdfbf8/scratch/item-272-capabilities-popover';

function installFixtureApi() {
  const off = () => () => {};
  const ok = () => Promise.resolve({});
  window.peerAgent = new Proxy({
    getShortcutStatus: async () => ({ bindings: {}, sendMessage: 'enter' }),
    getSettings: async () => ({}),
  }, {
    get(target, prop) {
      if (Object.prototype.hasOwnProperty.call(target, prop)) return target[prop];
      if (typeof prop === 'string' && prop.startsWith('on')) return off;
      return ok;
    },
  });
}

const fixture = `
import React from 'react';
import { createRoot } from 'react-dom/client';
import { createI18n } from '@peer-agent/i18n';
import { BotCapabilitiesButton } from './renderer/src/project-agent/BotCapabilitiesPopover.tsx';
import './renderer/src/styles.css';
import './renderer/src/project-agent/styles/bot-list.css';
import './renderer/src/project-agent/styles/bot-conversation.css';

const params = new URLSearchParams(location.search);
document.documentElement.dataset.theme = params.get('theme') === 'dark' ? 'dark' : 'light';
document.documentElement.dataset.os = 'darwin';
document.documentElement.lang = 'zh-CN';
document.body.style.margin = '0';
document.body.style.height = '100%';
const i18n = createI18n('zh-CN');
const view = params.get('view') || 'empty';
const refresh = async () => {};
const idle = {
  loading: false, saving: false, error: '', builtins: [], hasOverrides: false,
  refresh, toggleSkill: refresh, toggleMcp: refresh, resetOverrides: refresh,
};
const empty = {
  ...idle, skills: [], mcps: [],
  mountedSkillCount: 0, mountedMcpCount: 0, mountedMcpToolCount: 0, mountedTotalCount: 0,
};
const populated = {
  ...idle,
  mountedSkillCount: 3, mountedMcpCount: 2, mountedMcpToolCount: 7, mountedTotalCount: 5,
  skills: [
    { skillId: 'review', name: '代码审阅', description: '', scope: 'global', defaultEnabled: true, effectiveEnabled: true, overridden: false },
    { skillId: 'search', name: '文献检索', description: '', scope: 'global', defaultEnabled: true, effectiveEnabled: true, overridden: false },
    { skillId: 'release', name: '发布前检查清单与变更说明归档以及回滚步骤和验收记录', description: '', scope: 'workspace', defaultEnabled: true, effectiveEnabled: true, overridden: false },
  ],
  mcps: [
    { id: 'github', name: 'GitHub', description: '', transport: 'stdio', toolsCount: 4, visibleToolsCount: 4, tools: [], healthStatus: 'ready', trusted: true, defaultEnabled: true, effectiveEnabled: true, overridden: false },
    { id: 'files', name: '本地文件', description: '', transport: 'stdio', toolsCount: 3, visibleToolsCount: 3, tools: [], healthStatus: 'ready', trusted: true, defaultEnabled: true, effectiveEnabled: true, overridden: false },
    { id: 'lab', name: '实验服务', description: '', transport: 'stdio', toolsCount: 1, visibleToolsCount: 0, tools: [], healthStatus: 'failed', trusted: false, defaultEnabled: true, effectiveEnabled: true, overridden: false },
  ],
};
function Row({ name, open }) {
  return <div className={open ? 'bot-row is-open' : 'bot-row'}>
    <span className="bot-row-avatar-wrap"><span className="bot-avatar">{name.slice(0, 1)}</span></span>
    <span className="bot-row-copy"><span className="bot-row-name">{name}</span></span>
  </div>;
}
function Fixture() {
  return <div className="bot-shell" data-bot-shell="open">
    <aside className="bot-column">
      <div className="bot-sidebar-utilbar"><strong>Peer</strong></div>
      <div className="bot-search-frame"><span>搜索机器人</span></div>
      <div className="bot-list">
        <div className="bot-group">
          <Row name="Peer" open />
          <Row name="研究助手" />
          <Row name="发布助手" />
        </div>
      </div>
    </aside>
    <main className="bot-main">
      <div className="bot-main-thread">
        <header className="bot-main-head">
          <div className="bot-main-identification">
            <button type="button" className="bot-main-identity">
              <span className="bot-avatar">P</span>
              <span className="bot-main-title">Peer</span>
            </button>
          </div>
          <BotCapabilitiesButton mode="bot" botName="Peer" capabilities={view === 'populated' ? populated : empty} i18n={i18n}
            onOpenDrawerCapabilities={() => {}} />
        </header>
        <div className="bot-convo">
          <div className="bot-thread">
            <div className="bot-thread-empty"><p>今天想推进哪一件事？</p></div>
          </div>
          <div className="bot-composer" />
        </div>
      </div>
    </main>
  </div>;
}
createRoot(document.getElementById('root')).render(<Fixture />);
`;

function measure() {
  const glyph = /[▾▸‹›×✓↑🔒→↔←]|[\u{1F300}-\u{1FAFF}]/u;
  const glyphs = [];
  const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
  let text;
  while ((text = walker.nextNode())) {
    const value = text.textContent || '';
    if (glyph.test(value)) glyphs.push(value.trim());
  }
  const pop = document.querySelector('.bot-cap-popover');
  const strong = pop?.querySelector('.bot-cap-popover-head strong');
  const foot = pop?.querySelector('.bot-cap-foot-btn');
  const head = pop?.querySelector('.bot-cap-popover-head');
  const footBar = pop?.querySelector('.bot-cap-popover-foot');
  const paragraphs = [...(pop?.querySelectorAll('p') ?? [])].map((node) => ({
    className: node.className,
    fontSize: Number.parseFloat(getComputedStyle(node).fontSize),
    text: (node.textContent || '').trim(),
  }));
  const footStyle = foot ? getComputedStyle(foot) : null;
  return {
    glyphs,
    strongSize: strong ? Number.parseFloat(getComputedStyle(strong).fontSize) : null,
    bareLargeParagraphs: paragraphs.filter((item) => item.className === '' && item.fontSize > 14),
    paragraphs,
    footBorderTop: footStyle?.borderTopWidth ?? null,
    footBackground: footStyle?.backgroundColor ?? null,
    headBorderBottom: head ? getComputedStyle(head).borderBottomWidth : null,
    footBarBorderTop: footBar ? getComputedStyle(footBar).borderTopWidth : null,
    quiet: document.querySelector('.bot-cap-quiet-title')?.textContent ?? null,
    stats: [...document.querySelectorAll('.bot-cap-stat-value')].map((node) => node.textContent),
    preview: document.querySelectorAll('.bot-cap-preview-item').length,
    previewFit: [...document.querySelectorAll('.bot-cap-preview-item')].map((node) => {
      const label = node.querySelector('span');
      const box = node.getBoundingClientRect();
      const popBox = pop.getBoundingClientRect();
      return {
        text: label?.textContent ?? '',
        inside: box.left >= popBox.left - 1 && box.right <= popBox.right + 1,
        clipped: Boolean(label && label.scrollWidth > label.clientWidth + 1),
      };
    }),
    more: document.querySelector('.bot-cap-preview-more')?.textContent ?? null,
    width: pop ? Math.round(pop.getBoundingClientRect().width) : null,
  };
}

test('hidden unfocused Electron captures the capabilities popover in both themes', { timeout: 240_000 }, async (t) => {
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
  const report = { window: [], scenes: {}, pageErrors, consoleErrors };

  for (const scene of [
    ['empty', 'dark', '01-cap-empty-obsidian.png'],
    ['empty', 'light', '02-cap-empty-paper.png'],
    ['populated', 'dark', '03-cap-populated-obsidian.png'],
    ['populated', 'light', '04-cap-populated-paper.png'],
  ]) {
    const [view, theme, file] = scene;
    await open(view, theme);
    await page.locator('.bot-cap-trigger').click();
    await page.locator('.bot-cap-popover').waitFor();
    await settle();
    const windowState = await blur();
    const metrics = await page.evaluate(measure);
    report.window.push(windowState);
    report.scenes[file] = metrics;
    await page.screenshot({ path: path.join(output, file), animations: 'disabled' });
    assert.deepEqual(windowState, { visible: false, focused: false });
    assert.deepEqual(metrics.glyphs, [], JSON.stringify(metrics.glyphs));
    assert.ok(metrics.strongSize !== null && metrics.strongSize <= 13, JSON.stringify(metrics));
    assert.deepEqual(metrics.bareLargeParagraphs, []);
    assert.equal(metrics.footBorderTop, '0px', JSON.stringify(metrics));
    assert.equal(metrics.footBackground, 'rgba(0, 0, 0, 0)', JSON.stringify(metrics));
    assert.equal(metrics.headBorderBottom, '0px', JSON.stringify(metrics));
    assert.equal(metrics.footBarBorderTop, '0px', JSON.stringify(metrics));
    assert.equal(metrics.width, 288, JSON.stringify(metrics));
    if (view === 'empty') {
      assert.equal(metrics.quiet, '暂未挂载自定义技能或 MCP 服务');
      assert.equal(metrics.stats.length, 0);
    } else {
      assert.deepEqual(metrics.stats, ['3', '2', '7']);
      assert.equal(metrics.preview, 4);
      assert.equal(metrics.more, '还有 1 项…');
      assert.ok(metrics.previewFit.every((item) => item.inside), JSON.stringify(metrics.previewFit));
      assert.equal(metrics.previewFit.filter((item) => item.clipped).length, 1, JSON.stringify(metrics.previewFit));
    }
  }

  assert.deepEqual(pageErrors, []);
  assert.deepEqual(consoleErrors, []);
  await writeFile(path.join(output, 'measurements.json'), JSON.stringify(report, null, 2));
});
