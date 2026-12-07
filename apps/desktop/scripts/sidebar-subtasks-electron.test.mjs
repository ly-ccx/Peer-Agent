import assert from 'node:assert/strict';
import test from 'node:test';
import { openCraftFixture } from './craft-electron-fixture.mjs';

function installApi() {
  window.peerAgent = {
    projectAgentWorkspaceRequest: async () => ({ ok: true, events: [] }),
    onProjectAgentChanged: () => () => {},
    onProjectAgentConversationChanged: () => () => {},
    projectMatter: async () => ({ ok: true, needsYou: [] }),
  };
}

// Vite bundles the production roster, task disclosure and Matter renderer. Only the data at their interfaces is seeded.
const fixture = `
import React, { useState } from 'react';
import { createRoot } from 'react-dom/client';
import { createI18n } from '@peer-agent/i18n';
import { BOT_AVATAR_COLORS } from '@peer-agent/protocol';
import { I18nContext } from './renderer/src/app/I18nContext.ts';
import { BotList } from './renderer/src/project-agent/BotList.tsx';
import { BotAvatar } from './renderer/src/project-agent/BotAvatar.tsx';
import { MatterDetailView } from './renderer/src/project-agent/matter/MatterDetailView.tsx';
import { PeerIcon } from './renderer/src/ui/icons/index.ts';
import './renderer/src/styles.css';
import './renderer/src/project-agent/styles/bot-list.css';
import './renderer/src/project-agent/styles/persistent-workspace.css';
import './renderer/src/project-agent/styles/bot-matter.css';
const params = new URLSearchParams(location.search);
const view = params.get('view') ?? 'single';
const multi = view.endsWith('multi');
const theme = params.get('theme') || 'light';
const lang = params.get('lang') || 'zh-CN';
const i18n = createI18n(lang), zh = lang === 'zh-CN', noop = () => {};
document.documentElement.dataset.theme = theme;
document.documentElement.lang = lang;
window.openedBots = [];
window.openedRuns = [];
const at = minutes => new Date(Date.now() - minutes * 60000 - 5000).toISOString();
const task = (sessionId, title, status, minutes) => ({
  sessionId, title, status, updatedAt: at(0), startedAt: at(minutes),
  ...(status !== 'running' && { endedAt: at(0) }),
});
const bot = (workspaceId, name, shape, color, neck, preview, activeSessions = []) => ({
  workspaceId, profile: { displayName: name, avatar: { kind: 'generated', shape, color, variant: 0, neck } },
  state: { needsYou: activeSessions.filter(task => task.status === 'waiting_user').length,
    running: activeSessions.filter(task => task.status === 'running').length, unread: 0 },
  preview, lastActiveAt: at(60), activeSessions,
});
const [indigo, , amber, , purple, rose, teal] = BOT_AVATAR_COLORS;
const bots = [
  bot('peer', 'Peer-Agent', 'star', indigo, 'none', 'Wave 3 收官与精工图标验收中', [
    task('wave3', 'Wave 3 收官大扫除', 'running', 18),
    task('icons', '精工微质感对象图标 8 类落地', 'running', 6),
  ]),
  bot('dev', 'peer-dev', 'square', teal, 'sweater', '三端 L2 CI 回归排查中', [
    task('windows', 'Windows NTFS 内存索引热查询优化', 'running', 4),
    task('ubuntu', 'Ubuntu 240px 底栏布局回归修复', 'result_ready', 12),
  ]),
  bot('kxt', 'kxt', 'diamond', amber, 'scarf', '有一项数据库迁移等待审批', [
    task('approval', '生产配置写回需要你确认', 'waiting_user', 3),
  ]),
  bot('qa', 'QA 验收', 'hex', purple, 'none', '5,861 项 Desktop 回归全绿'),
  bot('docs', '知识库管家', 'circle', rose, 'none', 'ADR 148 矩阵已同步'),
];
const teams = [
  { id: 'core', title: 'Peer 核心研发', memberBotIds: ['peer', 'dev', 'kxt', 'qa'] },
  { id: 'docs', title: '知识与文档', memberBotIds: ['docs'] },
];
const group = { meta: { id: 'release', title: 'RC.51 联调群', memberBotIds: ['peer', 'dev', 'kxt'], updatedAt: at(0) }, latestSeq: 0 };
const directory = { chats: { data: [group] }, teams, states: new Map(bots.map((item) => ['bot:' + item.workspaceId, {
  state: item.state.needsYou ? 'needs_you' : item.state.running ? 'working' : 'idle',
  pendingApprovalCount: item.state.needsYou, activeRunCount: item.state.running,
}])) };
localStorage.setItem('peer.desktop.sidebar.pins.v1', JSON.stringify(multi ? ['bot:peer', 'bot:dev', 'bot:kxt', 'group:release']
  : [view === 'idle' ? 'bot:qa' : 'bot:peer']));
const leadTitle = multi ? '生产配置写回需要你确认' : 'Wave 3 收官大扫除';
function Fixture() {
  const [expanded, setExpanded] = useState({});
  const [owner, setOwner] = useState(multi ? 'kxt' : 'peer');
  const [highlight, setHighlight] = useState('peer');
  const [session, setSession] = useState(null);
  const active = bots.find(item => item.workspaceId === owner);
  const work = active?.activeSessions.find(item => item.sessionId === session);
  const matterId = 'sidebar-regression';
  const matter = {
    matterId, number: 176, title: work?.title || leadTitle, status: work?.status === 'waiting_user' ? 'waiting' : 'in_progress',
    goal: active?.preview, origin: { kind: 'bot_chat' }, briefRevision: 1,
    constraints: [], doneMeans: [], deliveryHistory: [], deliverables: [],
  };
  return <I18nContext.Provider value={i18n}>
    <div className="bot-shell" style={{ '--peer-bot-list-width': (view.startsWith('narrow') ? 240 : 258) + 'px' }}>
      <aside className="bot-column">
        <header className="bot-sidebar-utilbar">
          <span />
          <div className="bot-util-nav">
            <button type="button" className="bot-util-btn" aria-label="Search"><PeerIcon name="search" size={16} /></button>
            <button type="button" className="bot-util-btn" aria-label="New bot"><PeerIcon name="plus" size={16} /></button>
          </div>
        </header>
        <BotList roster={{ directory, catalog: bots, groupId: null, onGroup: noop, onCreateGroup: noop }}
          items={bots} openedId={owner} highlightedId={highlight} activeSessionId={session}
          expandedBots={expanded} onToggleExpand={id => setExpanded(current => ({ ...current, [id]: !current[id] }))}
          onOpenTask={(id, run) => { window.openedRuns.push([id, run]); setOwner(id); setSession(run); }}
          onOpen={id => { window.openedBots.push(id); setOwner(id); setSession(null); }}
          onHighlight={setHighlight} emptyLabel="" i18n={i18n} />
      </aside>
      <main className="bot-main">
        <header className="bot-main-head">
          {active && <BotAvatar avatar={active.profile.avatar} label={active.profile.displayName} workspaceId={owner} />}
          <strong>{active?.profile.displayName}</strong>
        </header>
        <MatterDetailView hidden={false} workspaceId={owner} matterId={matterId}
          read={{ value: { matter, activities: [], runs: [], nextActivitySeq: null }, messages: [], reload: noop }}
          workIndex={{ byId: new Map() }} i18n={i18n} isZh={zh} onRun={noop} onEvidence={noop} />
      </main>
    </div>
  </I18nContext.Provider>;
}
createRoot(document.getElementById('root')).render(<Fixture />);
`;

test('detached pinned trays and list trees keep their geometry, input and navigation in silent Electron', { timeout: 90_000 }, async t => {
  const width = 1100, height = 764;
  const { page, open, capture } = await openCraftFixture(t, fixture, installApi, { width, height });
  const errors = [];
  page.on('pageerror', error => { errors.push(error.message); t.diagnostic(error.stack); });
  const cdp = await page.context().newCDPSession(page);
  await cdp.send('Emulation.setDeviceMetricsOverride', { width, height, deviceScaleFactor: 2, mobile: false });
  const pins = page.locator('.ws-pins');
  const tile = id => pins.locator(`[data-entry="${id}"]`);
  const tray = page.locator('.ws-pins + .pin-tray');
  const pill = id => page.locator(`#bot-subtask-disclosure-${id}`);
  const tree = id => page.locator(`#bot-row-${id} + .bot-subtask-tree`);
  const row = session => page.locator(`[data-session-id="${session}"]`);
  const opened = () => page.evaluate(() => ({ bots: window.openedBots, runs: window.openedRuns }));
  const order = () => pins.locator('.ws-pin').evaluateAll(nodes => nodes.map(node => node.dataset.entry));
  const equalWidth = async (...locators) => {
    const bounds = await Promise.all(locators.map(locator => locator.boundingBox()));
    for (const box of bounds.slice(1)) {
      assert.ok(Math.abs(box.x - bounds[0].x) < 0.5);
      assert.ok(Math.abs(box.width - bounds[0].width) < 0.5);
    }
  };
  const geometry = () => page.evaluate(() => {
    const column = document.querySelector('.bot-column');
    const roster = document.querySelector('.ws-roster');
    const clipped = [...roster.querySelectorAll('.pin-tray, .ws-pin, .bot-subtask-toggle, .bot-row, .bot-sidebar-task, .bot-sidebar-task-duration')]
      .some(node => {
        const bounds = node.getBoundingClientRect();
        const outer = roster.getBoundingClientRect();
        return bounds.left < outer.left - 0.5 || bounds.right > outer.right + 0.5;
      });
    return { width: column.getBoundingClientRect().width, dpr: devicePixelRatio, viewportOverflow: document.documentElement.scrollWidth > innerWidth,
      rosterOverflow: roster.scrollWidth > roster.clientWidth, clipped };
  });
  const verifyTree = async () => {
    const [avatar, branch] = await Promise.all([
      page.locator('#bot-row-dev .bot-avatar').boundingBox(), tree('dev').boundingBox(),
    ]);
    assert.equal(avatar.width, 34);
    assert.equal(branch.x, avatar.x + avatar.width / 2);
    assert.deepEqual(await tree('dev').evaluate(el => {
      const vertical = getComputedStyle(el, '::before');
      const horizontal = getComputedStyle(el.querySelector('.bot-sidebar-task'), '::before');
      return [vertical.width, horizontal.width, horizontal.height];
    }), ['1px', '9px', '1px']);
  };
  const hover = page.locator('.ws-subtask-peek[role="tooltip"]');
  const parkMouse = () => page.mouse.move(950, 680);

  for (const theme of ['light', 'dark']) {
    await open('single', theme);
    const hero = pill('peer');
    await hero.waitFor();
    const bot = tile('bot:peer');
    assert.equal(await bot.locator('.bot-avatar').evaluate(el => el.getBoundingClientRect().width), 68);
    assert.equal(await hero.innerText(), '2 个子任务运行中');
    assert.equal(await hero.getAttribute('aria-expanded'), 'false');
    await bot.focus();
    await page.keyboard.press('Tab');
    assert.equal(await hero.evaluate(el => el === document.activeElement), true);
    await page.keyboard.press('Enter');
    await tray.waitFor();
    assert.equal(await hero.getAttribute('aria-expanded'), 'true');
    assert.equal(await tray.getAttribute('id'), await hero.getAttribute('aria-controls'));
    assert.equal(await bot.locator('.bot-sidebar-task').count(), 0);
    assert.equal(await tray.locator('.pin-tray-avatar').count(), 0);
    assert.equal(await tray.locator('.pin-tray-who').innerText(), '进行中的子任务 (2)');
    assert.deepEqual(await opened(), { bots: [], runs: [] });
    await equalWidth(bot, tray, page.locator('#bot-row-dev'));
    assert.equal(await row('wave3').locator('svg').count(), 0);
    await row('wave3').press('Space');
    assert.deepEqual((await opened()).runs, [['peer', 'wave3']]);
    assert.equal(await row('wave3').getAttribute('aria-current'), 'page');

    const dev = pill('dev');
    await dev.press('Space');
    await tree('dev').waitFor();
    assert.equal(await dev.getAttribute('aria-expanded'), 'true');
    assert.equal(await pill('kxt').getAttribute('data-tone'), 'warn');
    assert.equal(await pill('kxt').innerText(), '!');
    assert.match(await pill('kxt').getAttribute('aria-label'), /1 项待你决定/);
    assert.equal(await page.locator('#bot-row-qa .bot-row-time').count(), 1);
    assert.deepEqual(await page.locator('#bot-row-dev .bot-row-top').evaluate(el => [...el.children].map(child => {
      const r = child.getBoundingClientRect();
      return r.y + r.height / 2;
    }).reduce((delta, y, i, centers) => i ? Math.abs(y - centers[0]) : delta, 0)), 0);
    await verifyTree();
    await page.locator('.bot-main-head').click();
    await parkMouse();
    assert.deepEqual(await geometry(), { width: 258, dpr: 2, viewportOverflow: false, rosterOverflow: false, clipped: false });
    await capture(`sidebar-single-${theme}.png`);

    await row('windows').click();
    assert.deepEqual((await opened()).runs.at(-1), ['dev', 'windows']);
    await page.locator('.matter-ledger-cover').getByRole('heading', { name: '#176 Windows NTFS 内存索引热查询优化', exact: true }).waitFor();
    assert.equal(await row('windows').getAttribute('aria-current'), 'page');
    await dev.press('Enter');
    assert.equal(await dev.getAttribute('aria-expanded'), 'false');
    assert.equal(await tree('dev').count(), 0);
    await tray.getByRole('button', { name: '收起子任务' }).click();
    assert.equal(await hero.getAttribute('aria-expanded'), 'false');
    assert.equal(await hero.evaluate(el => el === document.activeElement), true);
    assert.equal(await tray.count(), 0);
  }

  for (const theme of ['light', 'dark']) {
    await open('multi', theme);
    await tile('bot:peer').waitFor();
    const grid = await pins.evaluate(el => ({
      columns: getComputedStyle(el).gridTemplateColumns.split(' ').length,
      width: el.getBoundingClientRect().width,
      tiles: [...el.querySelectorAll('.ws-pin')].map(node => {
        const rect = node.getBoundingClientRect();
        return [rect.x, rect.y, rect.width, rect.height];
      }),
    }));
    assert.equal(grid.columns, 3);
    assert.deepEqual(grid.tiles.map(tile => tile[3]), Array(4).fill(grid.tiles[0][3]));
    assert.equal(new Set(grid.tiles.slice(0, 3).map(tile => tile[1])).size, 1);
    assert.ok(grid.tiles[3][1] > grid.tiles[0][1]);
    assert.equal(await tile('group:release').locator('.bot-subtask-toggle').count(), 0);
    assert.equal(await tile('bot:dev').locator('.ws-pin-portrait').evaluate(el => el.getBoundingClientRect().width), 50);
    assert.equal(await pill('peer').innerText(), '2');
    assert.equal(await pill('kxt').innerText(), '!');
    assert.equal(await pill('kxt').getAttribute('data-tone'), 'warn');
    assert.deepEqual(await pill('kxt').evaluate(el => {
      const css = getComputedStyle(el);
      return [css.position, css.borderTopWidth, css.height];
    }), ['absolute', '2px', '18px']);
    await page.getByRole('button', { name: /置顶机器人共有 3 个子任务/ }).click();
    assert.equal(await pill('peer').getAttribute('aria-expanded'), 'true');
    assert.equal(await pill('peer').evaluate(el => el === document.activeElement), true);

    await pill('kxt').click();
    assert.equal(await pill('peer').getAttribute('aria-expanded'), 'false');
    assert.equal(await pill('kxt').getAttribute('aria-expanded'), 'true');
    assert.equal(await tray.locator('.pin-tray-who').innerText(), 'kxt · 1 个子任务');
    assert.equal(await tray.locator('.pin-tray-avatar .bot-avatar').evaluate(el => el.getBoundingClientRect().width), 16);
    assert.deepEqual(await opened(), { bots: [], runs: [] });
    await equalWidth(pins, tray, page.locator('#bot-row-qa'));
    assert.equal(await pins.locator('.bot-sidebar-task').count(), 0);
    const after = await pins.locator('.ws-pin').evaluateAll(nodes => nodes.map(node => {
      const rect = node.getBoundingClientRect();
      return [rect.x, rect.y, rect.width, rect.height];
    }));
    assert.deepEqual(after, grid.tiles);
    await row('approval').click();
    await parkMouse();
    await capture(`sidebar-multi-${theme}.png`);

    await tile('bot:peer').evaluate(el => {
      el.addEventListener('pointerenter', () => {
        const start = performance.now();
        const observer = new MutationObserver(() => {
          if (!document.querySelector('.ws-subtask-peek')) return;
          el.dataset.hoverMs = String(performance.now() - start);
          observer.disconnect();
        });
        observer.observe(document.body, { childList: true, subtree: true });
      }, { once: true });
    });
    await tile('bot:peer').hover();
    await hover.waitFor();
    assert.ok(Number(await tile('bot:peer').getAttribute('data-hover-ms')) >= 190);
    assert.equal(await hover.evaluate(el => {
      const r = el.getBoundingClientRect();
      return getComputedStyle(el).pointerEvents === 'none' && r.left >= 0 && r.top >= 0 && r.right <= innerWidth && r.bottom <= innerHeight;
    }), true);
    await pill('peer').click();
    await hover.waitFor({ state: 'detached' });
    await pill('peer').click();
    assert.equal(await tray.count(), 0);
  }

  await open('narrow-multi', 'light', 'en-US');
  await pill('kxt').click();
  assert.equal(await tray.locator('.pin-tray-who').innerText(), 'kxt · 1 subtask');
  assert.deepEqual(await geometry(), { width: 240, dpr: 2, viewportOverflow: false, rosterOverflow: false, clipped: false });

  await open('narrow', 'dark', 'en-US');
  await pill('peer').waitFor();
  assert.equal(await pill('peer').innerText(), '2 active subtasks');
  assert.match(await pill('kxt').getAttribute('aria-label'), /Expand subtasks · kxt · 1 subtask · 1 awaiting you/);
  await page.locator('#bot-list').press('ArrowRight');
  assert.equal(await tray.locator('.pin-tray-who').innerText(), 'Active subtasks (2)');
  await pill('dev').click();
  await verifyTree();
  assert.deepEqual(await geometry(), { width: 240, dpr: 2, viewportOverflow: false, rosterOverflow: false, clipped: false });
  await page.locator('#bot-list').press('ArrowLeft');
  assert.equal(await tray.count(), 0);
  assert.equal(await tree('dev').count(), 1);

  const devRow = page.locator('.ws-list-entry[data-entry="bot:dev"]');
  await devRow.dragTo(pins, { sourcePosition: { x: 15, y: 20 }, targetPosition: { x: 4, y: 4 } });
  assert.deepEqual(await order(), ['bot:dev', 'bot:peer']);
  await tile('bot:peer').dragTo(tile('bot:dev'), { targetPosition: { x: 3, y: 18 } });
  assert.deepEqual(await order(), ['bot:peer', 'bot:dev']);
  await tile('bot:peer').dragTo(page.locator('.ws-group-head'));
  assert.deepEqual(await order(), ['bot:dev']);
  await page.locator('.ws-list-entry[data-entry="bot:peer"]').waitFor();
  await tile('bot:dev').press('Shift+F10');
  const menu = page.getByRole('menu');
  await menu.waitFor();
  await page.keyboard.press('ArrowDown');
  assert.equal(await menu.evaluate(el => el.contains(document.activeElement)), true);
  await page.keyboard.press('Escape');
  await menu.waitFor({ state: 'detached' });

  await open('idle');
  await tile('bot:qa').waitFor();
  assert.equal(await tile('bot:qa').locator('.bot-subtask-toggle').count(), 0);
  assert.equal(await page.locator('.pin-tray, .pin-tray-summary').count(), 0);
  assert.deepEqual(errors, []);
});
