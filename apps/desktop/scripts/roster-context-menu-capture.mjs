import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { openCraftFixture } from './craft-electron-fixture.mjs';

const outputDir = process.env.ROSTER_MENU_SHOTS
  || '/Users/yinliang/.gemini/antigravity-cli/brain/71d2dce5-5321-4860-b86b-b7cf7bbdfbf8/scratch/item-283-sidebar-context-menu';

function installApi() {
  window.peerAgent = {
    projectAgentWorkspaceRequest: async (method) => {
      if (method === 'group.chat.window') {
        return {
          ok: true,
          events: [{
            type: 'bot_message',
            at: new Date(Date.now() - 16 * 60000).toISOString(),
            payload: { text: '而且**该清的都清干净了' },
          }],
        };
      }
      return { ok: true, events: [], items: [], nextCursor: null, snapshotRevision: '1', snapshots: [] };
    },
    projectMatter: async () => ({ ok: true, needsYou: [] }),
    onProjectAgentChanged: () => () => {},
    onProjectAgentConversationChanged: () => () => {},
    onProjectAgentGroupChatChanged: () => () => {},
    onProjectAgentPresenceChanged: () => () => {},
    onProjectAgentBotTeamsChanged: () => () => {},
  };
}

const fixture = `
import { useState } from 'react';
import { createRoot } from 'react-dom/client';
import { createI18n } from '@peer-agent/i18n';
import { BOT_AVATAR_COLORS } from '@peer-agent/protocol';
import { I18nContext } from './renderer/src/app/I18nContext.ts';
import { BotList } from './renderer/src/project-agent/BotList.tsx';
import './renderer/src/styles.css';
import './renderer/src/project-agent/styles/bot-list.css';
import './renderer/src/project-agent/styles/persistent-workspace.css';
import './renderer/src/project-agent/styles/roster-surfaces.css';
const params = new URLSearchParams(location.search);
const theme = params.get('theme') === 'dark' ? 'dark' : 'light';
document.documentElement.dataset.theme = theme;
document.documentElement.dataset.os = 'darwin';
document.documentElement.lang = 'zh-CN';
const i18n = createI18n('zh-CN');
const ago = (minutes) => new Date(Date.now() - minutes * 60000).toISOString();
const [indigo, , amber, , , , teal] = BOT_AVATAR_COLORS;
const bot = (workspaceId, name, shape, color, neck, preview, extra) => ({
  workspaceId,
  profile: {
    kind: extra.kind || 'project',
    workspaceId,
    displayName: name,
    agentConversationId: 'root-' + workspaceId,
    avatar: { kind: 'generated', shape, color, variant: 0, neck },
  },
  state: { needsYou: 0, running: extra.running || 0, unread: extra.unread || 0 },
  preview,
  lastActiveAt: extra.lastActiveAt,
  activeSessions: [],
});
const bots = [
  bot('peer', 'Peer', 'star', indigo, 'moon', '所有子项目巡检完毕，当前无阻断项。', { kind: 'global', lastActiveAt: ago(5) }),
  bot('dev', 'peer-dev', 'square', teal, 'none', '而且**该清的都清干净了', { unread: 2, lastActiveAt: ago(16) }),
  bot('wendy', 'Wendy', 'diamond', amber, 'scarf', '侧栏菜单正在对齐设计稿', { running: 1, lastActiveAt: ago(2) }),
  bot('silly', 'Silly', 'circle', indigo, 'none', '待命中', { lastActiveAt: ago(80) }),
];
const presence = (state, minutes, summary) => ({
  state,
  activitySummary: summary || '',
  pendingApprovalCount: 0,
  activeRunCount: state === 'working' ? 1 : 0,
  activeMatterCount: 0,
  updatedAt: ago(minutes),
  revision: 1,
});
const group = {
  meta: {
    id: 'release',
    title: '联调群',
    memberBotIds: ['peer', 'dev', 'wendy'],
    coordinatorBotId: 'peer',
    revision: 3,
    updatedAt: ago(40),
  },
  latestSeq: 4,
  effectiveMembers: [{ botId: 'peer' }, { botId: 'dev' }, { botId: 'wendy' }],
};
const teams = [
  { id: 'core', title: '核心研发', collapsed: false, memberBotIds: ['dev'] },
  { id: 'ops', title: '运维与自动化', collapsed: false, memberBotIds: [] },
];
const directory = {
  chats: { data: [group] },
  teams,
  states: new Map([
    ['bot:peer', presence('idle', 5)],
    ['bot:dev', presence('idle', 16)],
    ['bot:wendy', presence('working', 2, '正在核对侧栏菜单')],
    ['bot:silly', presence('done_recent', 80)],
    ['group:release', presence('idle', 40)],
  ]),
  toggle: async () => {},
  assignTeam: async () => {},
};
const commands = {
  newConversation: async () => {},
  markRead: async () => {},
  openSettings: () => {},
  moveToTeam: async () => {},
  openDirectory: async () => {},
  copyPath: async () => true,
  deleteBot: async () => {},
  editGroup: () => {},
  archiveGroup: async () => {},
  resolvePath: async (id) => id === 'peer' ? null : '/Users/yinliang/Documents/Develop/peer-dev',
};
localStorage.setItem('peer.desktop.sidebar.pins.v1', JSON.stringify(['bot:peer', 'bot:wendy', 'bot:silly']));
function Fixture() {
  const [owner, setOwner] = useState('peer');
  const [highlight, setHighlight] = useState('peer');
  return <I18nContext.Provider value={i18n}>
    <div className="bot-shell" data-bot-shell="open" style={{ '--peer-bot-list-width': '280px' }}>
      <aside className="bot-column" aria-label="机器人">
        <header className="bot-sidebar-utilbar"><span /></header>
        <BotList
          roster={{ directory, catalog: bots, groupId: null, onGroup: () => {}, onCreateGroup: () => {}, commands }}
          items={bots}
          pinnedId="peer"
          openedId={owner}
          highlightedId={highlight}
          onOpen={setOwner}
          onHighlight={setHighlight}
          emptyLabel=""
          i18n={i18n}
        />
      </aside>
      <main className="bot-main">
        <header className="bot-main-head"><strong>{bots.find((item) => item.workspaceId === owner)?.profile.displayName}</strong></header>
      </main>
    </div>
  </I18nContext.Provider>;
}
createRoot(document.getElementById('root')).render(<Fixture />);
`;

const cleanups = [];
const pageErrors = [];
const consoleErrors = [];

function installPage(page) {
  page.on('pageerror', (error) => pageErrors.push(String(error)));
  page.on('console', (message) => {
    if (message.type() === 'error') consoleErrors.push(message.text());
  });
}

async function rest(page) {
  await page.mouse.move(1100, 700, { steps: 1 });
  await page.evaluate(() => {
    const active = document.activeElement;
    if (active instanceof HTMLElement) active.blur();
  });
  await page.waitForTimeout(40);
}

async function closeMenu(page) {
  for (let attempt = 0; attempt < 3; attempt += 1) {
    if (await page.locator('.roster-menu').count() === 0) return;
    await page.keyboard.press('Escape');
    await page.waitForTimeout(30);
  }
  await page.locator('.roster-menu').waitFor({ state: 'detached' });
}

async function measure(page, kind) {
  return page.evaluate((label) => {
    const menu = document.querySelector('.roster-menu:not(.roster-submenu)');
    const items = menu ? [...menu.querySelectorAll(':scope > [role="menuitem"]')] : [];
    const submenu = document.querySelector('.roster-submenu');
    const peek = document.querySelector('.roster-peek');
    const rawTime = /\d{4}\/\d{1,2}\/\d{1,2}\s+\d{1,2}:\d{2}:\d{2}/;
    const previews = [...document.querySelectorAll('.bot-row-preview, .ws-copy small, .roster-peek-summary')]
      .map((node) => node.textContent || '');
    return {
      kind: label,
      menuCount: items.length,
      items: items.map((item) => {
        const style = getComputedStyle(item);
        return {
          text: (item.textContent || '').replace(/\s+/g, ' ').trim(),
          svg: item.querySelectorAll('svg').length,
          borderTopWidth: style.borderTopWidth,
          backgroundColor: style.backgroundColor,
          height: Math.round(item.getBoundingClientRect().height),
          disabled: item.hasAttribute('disabled'),
        };
      }),
      hasTime: Boolean(menu?.querySelector('time')),
      hasOldPinLabel: Boolean(menu?.textContent?.includes('置顶到顶部大头像区')),
      submenuCount: submenu ? submenu.querySelectorAll('[role="menuitem"]').length : 0,
      peekMenuitems: peek ? peek.querySelectorAll('[role="menuitem"]').length : null,
      peekText: peek?.innerText || '',
      peekHasRawTime: peek ? rawTime.test(peek.innerText) : null,
      sidebarHasMarkdown: previews.some((text) => text.includes('**')),
      previews,
    };
  }, kind);
}

const shots = {};
const t = { after(fn) { cleanups.push(fn); } };

try {
  const { page, open } = await openCraftFixture(t, fixture, installApi, { width: 1280, height: 860 });
  installPage(page);
  const cdp = await page.context().newCDPSession(page);
  await cdp.send('Emulation.setDeviceMetricsOverride', {
    width: 1280,
    height: 860,
    deviceScaleFactor: 2,
    mobile: false,
  });
  await mkdir(outputDir, { recursive: true });

  await open('menu', 'light');
  await page.locator('.ws-roster').waitFor();
  await page.waitForFunction(() => {
    const nodes = [...document.querySelectorAll('.bot-row-preview, .ws-copy small')];
    return nodes.some((node) => node.textContent?.includes('该清'))
      && nodes.every((node) => !node.textContent?.includes('**'));
  });

  await page.locator('[data-entry="bot:dev"]').click({ button: 'right' });
  await page.getByRole('menuitem', { name: '在访达中打开目录', exact: true }).waitFor();
  await rest(page);
  shots.project = await measure(page, 'project');
  await page.screenshot({ path: path.join(outputDir, '01-bot-context-menu-paper.png'), animations: 'disabled' });
  await closeMenu(page);

  await page.locator('[data-entry="bot:dev"]').hover();
  await page.locator('.roster-peek').waitFor();
  await page.locator('.roster-peek').getByText('右键更多', { exact: true }).waitFor();
  await page.locator('.roster-peek-path').getByText('/Users/yinliang/Documents/Develop/peer-dev', { exact: true }).waitFor();
  await page.locator('.roster-peek').getByText('分钟前').waitFor();
  shots.peek = await measure(page, 'peek');
  await page.screenshot({ path: path.join(outputDir, '05-hover-peek-card-paper.png'), animations: 'disabled' });
  await page.mouse.move(1100, 700, { steps: 1 });
  await page.locator('.roster-peek').waitFor({ state: 'detached' });

  await page.locator('[data-entry="group:release"]').click({ button: 'right' });
  await page.getByRole('menuitem', { name: '归档群聊…', exact: true }).waitFor();
  await rest(page);
  shots.group = await measure(page, 'group');
  await page.screenshot({ path: path.join(outputDir, '04-group-context-menu-paper.png'), animations: 'disabled' });
  await closeMenu(page);

  await open('menu', 'dark');
  await page.locator('.ws-roster').waitFor();
  await page.locator('[data-entry="bot:dev"]').click({ button: 'right' });
  await page.getByRole('menuitem', { name: /移动到分组/ }).hover();
  await page.getByRole('menuitem', { name: '不归属任何分组', exact: true }).waitFor();
  await rest(page);
  shots.cascade = await measure(page, 'cascade');
  await page.screenshot({ path: path.join(outputDir, '02-bot-context-menu-obsidian.png'), animations: 'disabled' });
  await closeMenu(page);

  await page.locator('.ws-pin[data-entry="bot:wendy"]').click({ button: 'right' });
  await page.getByRole('menuitem', { name: '取消置顶', exact: true }).waitFor();
  await page.getByRole('menuitem', { name: '向前移动', exact: true }).waitFor();
  await rest(page);
  shots.pinned = await measure(page, 'pinned');
  await page.screenshot({ path: path.join(outputDir, '03-pinned-context-menu-obsidian.png'), animations: 'disabled' });
  await closeMenu(page);

  await page.locator('.ws-pin[data-entry="bot:peer"]').click({ button: 'right' });
  await page.getByRole('menuitem', { name: '机器人设置…', exact: true }).waitFor();
  await rest(page);
  shots.global = await measure(page, 'global');
  await closeMenu(page);

  const measurements = {
    pageErrors,
    consoleErrors,
    projectMenuCount: shots.project.menuCount,
    projectItems: shots.project.items,
    projectHasTime: shots.project.hasTime,
    projectHasOldPinLabel: shots.project.hasOldPinLabel,
    cascadeSubmenuCount: shots.cascade.submenuCount,
    pinnedItems: shots.pinned.items.map((item) => item.text),
    globalItems: shots.global.items.map((item) => item.text),
    globalHasDelete: shots.global.items.some((item) => item.text.includes('删除')),
    globalHasDirectory: shots.global.items.some((item) => /访达|资源管理器|复制项目路径|移动到分组/.test(item.text)),
    groupItems: shots.group.items.map((item) => item.text),
    peekMenuitems: shots.peek.peekMenuitems,
    peekHasRawTime: shots.peek.peekHasRawTime,
    peekText: shots.peek.peekText,
    sidebarHasMarkdown: shots.project.sidebarHasMarkdown || shots.peek.sidebarHasMarkdown,
    previews: shots.peek.previews,
  };
  await writeFile(path.join(outputDir, 'measurements.json'), JSON.stringify(measurements, null, 2));

  assert.deepEqual(pageErrors, []);
  assert.deepEqual(consoleErrors, []);
  assert.ok(measurements.projectMenuCount >= 7, 'project menu items');
  for (const item of shots.project.items) {
    assert.ok(item.svg >= 1, item.text);
    assert.equal(item.borderTopWidth, '0px', item.text);
    assert.equal(item.backgroundColor, 'rgba(0, 0, 0, 0)', item.text);
    assert.ok(item.height >= 30, item.text);
  }
  assert.equal(measurements.projectHasTime, false);
  assert.equal(measurements.projectHasOldPinLabel, false);
  assert.ok(measurements.cascadeSubmenuCount >= 3, 'team cascade');
  assert.equal(measurements.globalHasDelete, false);
  assert.equal(measurements.globalHasDirectory, false);
  assert.ok(measurements.pinnedItems.includes('取消置顶'));
  assert.ok(measurements.pinnedItems.includes('向前移动'));
  assert.ok(measurements.pinnedItems.includes('向后移动'));
  assert.ok(measurements.groupItems.some((label) => label.includes('归档群聊')));
  assert.equal(measurements.peekMenuitems, 0);
  assert.equal(measurements.peekHasRawTime, false);
  assert.equal(measurements.sidebarHasMarkdown, false);
  console.log(JSON.stringify({ outputDir, projectMenuCount: measurements.projectMenuCount, cascadeSubmenuCount: measurements.cascadeSubmenuCount, peekMenuitems: measurements.peekMenuitems }, null, 2));
} finally {
  for (const cleanup of cleanups.reverse()) await cleanup();
}
