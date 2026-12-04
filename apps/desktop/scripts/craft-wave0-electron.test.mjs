import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { mkdtemp, mkdir, readdir, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { build, transformWithEsbuild } from 'vite';
import { electronTestWindowPath, launchElectronTest } from './electron-test-launch.mjs';

const desktop = fileURLToPath(new URL('..', import.meta.url));
const require = createRequire(new URL('../package.json', import.meta.url));
const shots = process.env.PEER_CRAFT_SCREENSHOTS;

const fixture = `
import React, { useState } from 'react';
import { createRoot } from 'react-dom/client';
import { createI18n } from '@peer-agent/i18n';
import { AttentionSheet } from './renderer/src/project-agent/AttentionSheet.tsx';
import { GroupThread } from './renderer/src/project-agent/workspace/GroupThread.tsx';
import { AppErrorBoundary } from './renderer/src/app/components/AppErrorBoundary.tsx';
import { ConversationSearchPalette } from './renderer/src/chat/components/ConversationSearchPalette.tsx';
import './renderer/src/styles.css';
import './renderer/src/project-agent/styles/bot-list.css';
import './renderer/src/project-agent/styles/bot-conversation.css';
import './renderer/src/project-agent/styles/persistent-workspace.css';

const params = new URLSearchParams(location.search);
const locale = params.get('lang') ?? 'zh-CN';
document.documentElement.lang = locale;
document.documentElement.dataset.theme = params.get('theme') ?? 'light';
const i18n = createI18n(locale);
const mode = params.get('view');
const data = window.craftFixture;
Object.defineProperty(navigator, 'clipboard', { value: { writeText: async text => {
  if (data.clipboardFails) throw Error('Clipboard unavailable');
  data.copied = text;
} } });
function Crash() { throw Error('Fixture render failure'); }
function Fixture() {
  const [open, setOpen] = useState(true);
  if (mode === 'error') return <AppErrorBoundary><Crash /></AppErrorBoundary>;
  if (mode === 'search') return <ConversationSearchPalette open={open} mode="bots" i18n={i18n}
    onClose={() => setOpen(false)} onSelectConversation={() => {}} onNewTask={() => {}} />;
  if (mode === 'group') return <main className="bot-main-stage" style={{ height:'100%', display:'flex', justifyContent:'center' }}>
    <div style={{ width:'min(100%, 840px)', display:'flex' }}><GroupThread group={data.group} bots={[]}
      directory={{ chats: { data: [data.group], refresh() {} }, states: null }} i18n={i18n}
      onEdit={() => {}} onMatter={() => {}} /></div>
  </main>;
  if (mode === 'tooltip') return <div className="app-tooltip" style={{top:40,left:40}}>Tooltip text</div>;
  return open ? <AttentionSheet i18n={i18n} onClose={() => setOpen(false)} onChanged={() => {}}
    onLocate={() => {}} onOpenPlan={(workspaceId, sessionId) => { data.openedPlan = [workspaceId, sessionId]; }} /> : null;
}
createRoot(document.getElementById('root')).render(<Fixture />);
`;

function installFixtureApi() {
  const at = '2026-12-04T03:20:00Z';
  const workspaceId = 'workspace';
  const question = { cardId: 'card:question:review', kind: 'question', resolvedState: 'open',
    content: '这份交付说明要发给谁？', actions: [{ id: 'answer', channel: 'project-agent:submit-input',
      payload: { answerTo: 'card:question:review' } }] };
  const planCard = { cardId: 'card:plan_approval:review', kind: 'plan_approval', content: '计划待批准',
    refs: { sessionId: 'session' }, actions: ['reject', 'approve'].map(id => ({ id })) };
  const group = {
    meta: { id: 'group', title: '发布协调', revision: 1, coordinatorBotId: 'lead', memberBotIds: ['lead', 'design'] },
    effectiveMembers: [{ botId: 'lead', name: '主理人' }, { botId: 'design', name: '设计助手' }],
    latestSeq: 6,
  };
  const row = (seq, type, payload, authorKind = 'bot') => ({
    groupId: 'group', eventId: String(seq), seq, type, payload, at, authorBotId: 'lead', authorKind,
  });
  const events = [
    row(1, 'context_boundary', {}, 'system'),
    row(2, 'user_input', { text: '请检查 **发布说明**。' }, 'user'),
    row(3, 'bot_message', { text: '## 发布检查\n\n- 对齐 **版本说明**\n- 保留测试结果\n\n```sh\npnpm test\n```' }),
    row(4, 'handoff', { targetBotId: 'design', status: 'accepted', reason: '检查发布说明的版式' }),
    row(5, 'handoff', { targetBotId: 'unknown', status: 'rejected', reason: '目标不在群内' }),
    row(6, 'matter_ref', { workspaceId, matterId: 'matter' }),
  ];
  const data = window.craftFixture = { group, answers: [], answerFails: true, sends: [], searchFails: false };
  let answered = false;
  let revision = 0;
  const subscribe = () => () => {};
  window.peerAgent = {
    onProjectAgentChanged: subscribe,
    onProjectAgentConversationChanged: subscribe,
    projectAgentListAttention: async () => ({ ok: true, items: [
      ...(answered ? [] : [{ id: 'q', workspaceId, botName: '交付助手', kind: 'question', title: question.content, card: question }]),
      { id: 'p', workspaceId, botName: '交付助手', kind: 'approval', title: '交付计划', card: planCard },
    ] }),
    projectAgentGetSession: async () => ({ ok: true, session: { sessionId: 'session', planId: 'plan', title: '更新发布说明' } }),
    goalPlansGet: async () => ({ planId: 'plan', conversationId: 'session', title: '更新发布说明', goal: '核对发布说明与测试结果，整理给协作者审阅。',
      targetWorkspacePath: '/projects/release',
      tasks: ['核对版本变更', '汇总验证结果', '更新说明文档', '确认交付清单'].map((title, i) => ({ taskId: String(i), title })),
      successCriteria: [{ id: 'criteria', description: '发布说明包含版本与测试结果' }] }),
    projectAgentReadInputDraft: async () => ({ ok: true, snapshot: { revision, draft: { text: '', attachments: [] }, pending: [] } }),
    projectAgentWriteInputDraft: async () => ({ ok: true, revision: ++revision }),
    projectAgentSubmitInput: async input => {
      data.answers.push(input);
      if (data.answerFails) return { ok: false, code: 'INVALID_INPUT' };
      answered = true;
      return { ok: true, input };
    },
    projectAgentReadConversation: async () => ({ ok: true, cards: [{ ...question, resolvedState: 'resolved' }] }),
    projectAgentWorkspaceRequest: async (action, payload) => {
      if (action === 'group.chat.window') return { ok: true, events, nextBeforeCursor: null };
      if (action === 'group.chat.send' || action === 'group.chat.newConversation') {
        data.sends.push(payload);
        return new Promise(resolve => { data.finishSend = () => resolve({ ok: true }); });
      }
      throw Error(action);
    },
    projectMatter: async () => ({ ok: true, matter: { number: 3, title: '发布说明',
      source: { originKind: 'group_chat', originGroupChatId: 'group' } } }),
    projectAgentSearch: async ({ query }) => data.searchFails ? { ok: false, code: 'SEARCH_UNAVAILABLE' }
      : { ok: true, hits: query === 'peer' ? [{ id: 'hit', workspaceId, kind: 'message', title: 'Peer discussion' }] : [] },
  };
}

async function buildFixture(output) {
  const id = '\0peer-craft-fixture.tsx';
  await build({
    root: desktop, configFile: path.join(desktop, 'vite.config.ts'), logLevel: 'error',
    plugins: [{ name: 'peer-craft-fixture', enforce: 'pre',
      resolveId(specifier, importer) {
        if (specifier === id) return id;
        if (importer === id && specifier.startsWith('./')) return path.resolve(desktop, specifier);
      },
      load(specifier) { if (specifier === id) return transformWithEsbuild(fixture, id, { loader: 'tsx', jsx: 'automatic' }); },
    }],
    build: { outDir: output, emptyOutDir: true, cssCodeSplit: false, rollupOptions: { input: id,
      output: { entryFileNames: 'fixture.js' } } },
  });
  const css = (await readdir(path.join(output, 'assets'))).filter(name => name.endsWith('.css'))
    .map(name => `<link rel="stylesheet" href="./assets/${name}">`).join('');
  await writeFile(path.join(output, 'index.html'), `<!doctype html><html><meta charset="utf-8">${css}
    <body><div id="root"></div><script>(${installFixtureApi.toString()})();</script><script type="module" src="./fixture.js"></script></body></html>`);
}

test('Wave 0 Electron regressions on the production renderer components', { timeout: 90_000 }, async t => {
  const output = await mkdtemp(path.join(tmpdir(), 'peer-craft-'));
  t.after(() => rm(output, { recursive: true, force: true }));
  await buildFixture(output);
  const launcher = path.join(output, 'main.cjs');
  await writeFile(launcher, `const {app,BrowserWindow}=require('electron');
    const createWindow=require(${JSON.stringify(electronTestWindowPath)}).setupElectronFixtureWindows(app,BrowserWindow);
    app.setPath('userData',${JSON.stringify(path.join(output, 'profile'))});
    app.whenReady().then(() => createWindow({ width: 1100, height: 760, webPreferences: { sandbox: true, contextIsolation: true } })
      .loadFile(${JSON.stringify(path.join(output, 'index.html'))}));`);
  const app = await launchElectronTest({ args: [launcher], executablePath: require('electron') });
  t.after(() => app.close());
  const page = await app.firstWindow();
  page.setDefaultTimeout(8_000);
  async function open(view, theme = 'light', lang = 'zh-CN') {
    const url = pathToFileURL(path.join(output, 'index.html'));
    url.search = new URLSearchParams({ view, theme, lang }).toString();
    await page.goto(url.href);
  }
  async function capture(name) {
    if (!shots) return;
    await mkdir(shots, { recursive: true });
    await page.screenshot({ path: path.join(shots, name), animations: 'disabled' });
  }

  await t.test('attention renders and submits free text and offers the complete plan before approval', async () => {
    await open('attention');
    const answer = page.getByRole('textbox', { name: '你的回答' });
    const send = page.getByRole('button', { name: '发送回答' });
    await send.waitFor();
    assert.ok(await send.isDisabled());
    await answer.fill('   ');
    assert.ok(await send.isDisabled());
    await answer.fill('请发给发布小组。');
    await page.getByText('核对版本变更', { exact: true }).waitFor();
    assert.equal(await page.getByText('确认交付清单', { exact: true }).count(), 0);
    await capture('attention-free-text-light.png');
    await page.getByRole('button', { name: '查看完整计划' }).click();
    await page.getByText('确认交付清单', { exact: true }).waitFor();
    await page.getByText('发布说明包含版本与测试结果', { exact: true }).waitFor();
    await answer.press('Control+Enter');
    await page.getByRole('alert').waitFor();
    assert.equal(await answer.inputValue(), '请发给发布小组。');
    assert.deepEqual(await page.evaluate(() => window.craftFixture.answers.map(({ answerTo, text }) => ({ answerTo, text }))),
      [{ answerTo: 'card:question:review', text: '请发给发布小组。' }]);
    await page.evaluate(() => { window.craftFixture.answerFails = false; });
    await send.click();
    await answer.waitFor({ state: 'detached' });
  });

  await t.test('group messages render Markdown and successful receipts preserve subsequent edits', async () => {
    for (const theme of ['light', 'dark']) {
      await open('group', theme);
      await page.getByRole('heading', { name: '发布检查' }).waitFor();
      assert.deepEqual(await page.locator('.ws-bubble strong').allTextContents(), ['发布说明', '版本说明']);
      await page.getByText('主理人请设计助手接手 · 已接手', { exact: false }).waitFor();
      await page.getByText('未接手', { exact: false }).waitFor();
      await page.getByText('来源 · 发布协调', { exact: true }).waitFor();
      await page.getByRole('separator', { name: '开启了新对话' }).waitFor();
      await capture(`group-handoff-markdown-${theme}.png`);
    }
    const codeCopy = page.getByRole('button', { name: '复制', exact: true });
    await codeCopy.focus();
    await page.waitForFunction(() => getComputedStyle(document.activeElement).opacity === '1');
    await page.evaluate(() => { window.craftFixture.clipboardFails = true; });
    await codeCopy.press('Enter');
    await page.locator('.code-copy-btn').getByText('复制失败').waitFor();
    await page.evaluate(() => { window.craftFixture.clipboardFails = false; });
    await codeCopy.press('Enter');
    await page.locator('.code-copy-btn').getByText('已复制').waitFor();
    assert.equal(await page.evaluate(() => window.craftFixture.copied), 'pnpm test');
    const draft = page.getByRole('textbox', { name: '发布协调' });
    await draft.fill('第一条消息');
    await draft.press('Enter');
    await page.waitForFunction(() => window.craftFixture.sends.length === 1);
    await draft.fill('@设计');
    await draft.press('Enter');
    await draft.press('End');
    await draft.pressSequentially('下一条消息');
    await page.evaluate(() => window.craftFixture.finishSend());
    const send = page.getByRole('button', { name: '发送', exact: true });
    await page.waitForFunction(() => !document.querySelector('.ws-thread form button:last-child').disabled);
    assert.equal(await draft.inputValue(), '@设计助手 下一条消息');
    await send.click();
    await page.waitForFunction(() => window.craftFixture.sends.length === 2);
    const sent = await page.evaluate(() => window.craftFixture.sends[1]);
    assert.deepEqual(sent.mentions, [{ botId: 'design', start: 0, end: 5 }]);
    await page.evaluate(() => window.craftFixture.finishSend());
    await page.waitForFunction(() => document.querySelector('.ws-thread textarea').value === '');
  });

  await t.test('crash recovery actions precede collapsed diagnostic information', async () => {
    for (const theme of ['light', 'dark']) {
      await open('error', theme);
      await page.getByRole('button', { name: '重新加载 Peer' }).waitFor();
      await page.getByRole('button', { name: '复制诊断信息' }).waitFor();
      assert.equal(await page.locator('details').getAttribute('open'), null);
      assert.equal(await page.locator('details pre').isVisible(), false);
      await capture(`error-boundary-${theme}.png`);
      await page.getByRole('button', { name: '复制诊断信息' }).click();
      assert.match(await page.evaluate(() => window.craftFixture.copied), /Fixture render failure/);
      await page.locator('details summary').click();
      assert.match(await page.locator('details pre').innerText(), /Fixture render failure/);
    }
  });

  await t.test('command search keeps its query and a trusted result when a new index read fails', async () => {
    await open('search', 'light', 'en-US');
    const query = page.getByRole('textbox');
    await query.fill('peer');
    await page.getByText('Peer discussion', { exact: true }).waitFor();
    await page.evaluate(() => { window.craftFixture.searchFails = true; });
    await query.fill('peer task');
    await page.getByText('Search is temporarily unavailable', { exact: false }).waitFor();
    assert.equal(await query.inputValue(), 'peer task');
    assert.ok(await page.getByText('Peer discussion', { exact: true }).isVisible());
    assert.equal(await page.getByText('No matches', { exact: true }).count(), 0);
    await page.evaluate(() => { window.craftFixture.searchFails = false; });
    await page.getByRole('button', { name: 'Retry' }).click();
    await page.getByText('No matches', { exact: true }).waitFor();
  });
  await t.test('tooltip foreground stays at least 7:1 in both themes and transparency modes', async () => {
    const cdp = await page.context().newCDPSession(page);
    try {
      for (const theme of ['light', 'dark']) {
        await open('tooltip', theme);
        const tooltip = page.locator('.app-tooltip');
        for (const preference of ['no-preference', 'reduce']) {
          await cdp.send('Emulation.setEmulatedMedia', {
            features: [{ name: 'prefers-reduced-transparency', value: preference }],
          });
          const { contrast, solid, filter } = await tooltip.evaluate((element, dark) => {
            const canvas = document.createElement('canvas');
            canvas.width = canvas.height = 1;
            const ctx = canvas.getContext('2d');
            const style = getComputedStyle(element);
            const paint = (color, base) => {
              ctx.clearRect(0, 0, 1, 1);
              if (base) { ctx.fillStyle = base; ctx.fillRect(0, 0, 1, 1); }
              ctx.fillStyle = color;
              ctx.fillRect(0, 0, 1, 1);
              return [...ctx.getImageData(0, 0, 1, 1).data];
            };
            // Glass is measured against the backdrop that gives the lowest text contrast.
            const foreground = paint(style.color);
            const background = paint(style.backgroundColor, dark ? 'white' : 'black');
            const luminance = rgb => rgb.slice(0, 3).map(value => value / 255)
              .map(value => value <= 0.04045 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4)
              .reduce((total, value, index) => total + [0.2126, 0.7152, 0.0722][index] * value, 0);
            const values = [luminance(foreground), luminance(background)].sort((a, b) => b - a);
            return { contrast: (values[0] + 0.05) / (values[1] + 0.05),
              solid: paint(style.backgroundColor)[3] === 255, filter: style.backdropFilter };
          }, theme === 'dark');
          assert.ok(contrast >= 7, `${theme} ${preference} measured ${contrast.toFixed(2)}:1`);
          assert.equal(solid, preference === 'reduce');
          assert.equal(filter === 'none', preference === 'reduce');
        }
      }
    } finally {
      await cdp.detach();
    }
  });

});
