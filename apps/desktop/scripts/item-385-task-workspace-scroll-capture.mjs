import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createRequire } from 'node:module';
import { mkdtemp, mkdir, readdir, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { build, transformWithEsbuild } from 'vite';
import { electronTestWindowPath, launchElectronTest } from './electron-test-launch.mjs';

const desktop = fileURLToPath(new URL('..', import.meta.url));
const require = createRequire(new URL('../package.json', import.meta.url));
const output = path.resolve(process.env.PEER_CAPTURE_OUT || path.join(tmpdir(), 'item-385-capture'));
const baseAt = Date.parse('2026-12-11T14:43:00.000Z');
const stamp = (offsetSec) => new Date(baseAt + offsetSec * 1000).toISOString();

const initialBrief = [
  '核查任务工作台无法滚动的完整高度断链，移除顶部突兀报错的协同记录条，并清洗同 Run 追发尾注与核查运行中底栏状态文案。',
  '',
  'Authoritative specification: spec.md',
  'Use the mounted Matter reader for spec.md and report.md if applicable.',
].join('\n');

const sameRunFollowUp = [
  '把同 Run 追发消息末尾露出的英文模板也一并清洗干净，保持只读投影不改动原始 JSONL。',
  '',
  'Matter a9f64220-4187-4bb8-bf49-162758ac3652 run c4199434-0d43-47bd-b92b-ea7bb81c40e4. Continue in this same run and worktree.',
  'eventId: e40384c80b09d8b35cead',
  '',
  'Authoritative specification: spec.md',
  'Use the mounted Matter reader for spec.md and report.md if applicable.',
].join('\n');

const conversationWindow = [
  { id: 'brief-385', role: 'user', createdAt: stamp(0), content: initialBrief },
  {
    id: 'assistant-1',
    role: 'assistant',
    createdAt: stamp(22),
    durationMs: 18400,
    content: '',
    segments: [
      {
        type: 'text',
        content: '已完成 `TaskWorkspaceView` → `ConversationSceneDrawer` → `ReadOnlyConversationView` 整条容器链的静态审计。关键断点如下：\n\n1. `.chat-surface-shell` 全仓没有任何 CSS 规则，默认退化为 `display: block; height: auto`。\n2. `.bot-inline-scene--seamless > .conversation-chat-drawer-shell` 与 `.conversation-chat-drawer__body` 缺少 `display: flex; flex-direction: column; overflow: hidden;`。\n3. 顶部无条件渲染 `<CoordinationLog>`，在现行 Matter Run 场景下展开必然触发红字错误。',
      },
      {
        type: 'toolCalls',
        calls: [
          {
            toolCallId: 'tc-1',
            name: 'read_file',
            status: 'done',
            summary: '读取 TaskWorkspaceView.tsx 与 ReadOnlyConversationView.tsx',
            args: { path: 'apps/desktop/renderer/src/project-agent/task-workspace/TaskWorkspaceView.tsx' },
            result: '已定位 493-497 行 CoordinationLog 与 273 行 .chat-surface-shell 断点。',
          },
          {
            toolCallId: 'tc-2',
            name: 'read_file',
            status: 'done',
            summary: '读取 BotDocumentPreview.tsx 确认零多余包裹 DOM',
            args: { path: 'apps/desktop/renderer/src/project-agent/conversation/BotDocumentPreview.tsx' },
            result: 'BotDocumentPreview 直接返回 DocumentPreviewContext.Provider，无额外 DOM wrapper。',
          },
        ],
      },
    ],
  },
  { id: 'user-followup-385', role: 'user', createdAt: stamp(60), content: sameRunFollowUp },
  {
    id: 'assistant-2',
    role: 'assistant',
    createdAt: stamp(95),
    durationMs: 24100,
    content: '',
    segments: [
      {
        type: 'text',
        content: '收到，已经把只读消息投影从 `brief-*` 扩展到所有只读 `role === "user"` 消息，并且严格保留原始 JSONL 不变。以下是完整的高度链补齐方案：',
      },
      {
        type: 'toolCalls',
        calls: [
          {
            toolCallId: 'tc-3',
            name: 'edit_file',
            status: 'done',
            summary: '补齐 chat-surface.css 与 bot-task-workspace.css 完整 flex 高度链',
            args: { path: 'apps/desktop/renderer/src/chat/styles/chat-surface.css' },
            result: '已为 .chat-surface-shell、.conversation-chat-drawer-shell 与 .conversation-chat-drawer__body 补齐 flex: 1 1 0; min-height: 0; overflow: hidden;。',
          },
        ],
      },
      {
        type: 'text',
        content: '```css\n.chat-surface-shell {\n  flex: 1 1 0;\n  min-width: 0;\n  min-height: 0;\n  width: 100%;\n  height: 100%;\n  display: flex;\n  flex-direction: column;\n  overflow: hidden;\n}\n```\n\n同时复核了非 `seamless` 的 `.bot-inline-scene` 与 `.resource-conversation-view` 容器，确保所有只读会话场景都保持统一约束，不引入嵌套滚动条或横向溢出。',
      },
    ],
  },
  {
    id: 'user-followup-385-2',
    role: 'user',
    createdAt: stamp(140),
    content: '顺便把底部「推进中断」的触发根因也记录下来，确认只在真正暂停或失败时才展示中断语义。',
  },
  {
    id: 'assistant-3',
    role: 'assistant',
    createdAt: stamp(190),
    durationMs: 31200,
    content: '',
    segments: [
      {
        type: 'text',
        content: '已查明根因：当计划状态为 `executing` 而旧版 `runner.status === "idle"` 时，`decide_goal_plan` 会返回 `"推进中断"`，但规范会话状态 `status` 仍落入 `"running"`，导致运行中的底栏出现转圈动画与「停止」按钮却同时展示吓人的「推进中断」。\n\n前端状态投影 `formatDrawerSessionStatus` 与 `taskWorkspaceSession` 现已精确区分：\n- 当 `status` 处于活跃 `running` / `starting` 且收到旧投影 `"推进中断"` 时，展示冷静准确的「仍在执行，暂无新输出」（英文 `Still running · awaiting output`）。\n- 当 `status` 真正进入 `paused` / `failed` / `awaiting_outcome` 时，保留原本的中断或失败语义。',
      },
      {
        type: 'toolCalls',
        calls: [
          {
            toolCallId: 'tc-4',
            name: 'run_command',
            status: 'done',
            summary: '运行桌面端单测、类型检查与 UI 契约审计',
            args: { command: 'pnpm architecture:check && pnpm check:packaged-main' },
            result: 'UI conventions 30/30 passed, 113 desktop unit tests passed, 0 errors.',
          },
        ],
      },
      {
        type: 'text',
        content: '补充核对只读会话在工作区文档抽屉（`.resource-conversation-view`）与无头模式（`.bot-inline-scene`）下的行为：\n\n- 两者共用 `.conversation-chat-drawer-shell`、`.conversation-chat-drawer__body` 与 `.chat-surface-shell`。\n- 统一补齐 `flex: 1 1 0; min-width: 0; min-height: 0; overflow: hidden;` 后，任意窄屏与宽屏比例下都能正常触发内部 `.chat-thread` 独立滚动，绝不把父级撑高或让外层页面出现双滚动条。\n- 滚动到底部后再次触发窗口尺寸变更，仍保持零横向溢出、零底部遮挡，且「滚动到底部」浮钮仅在确实存在可滚溢出且离开底部时显示。',
      },
    ],
  },
  {
    id: 'user-followup-385-3',
    role: 'user',
    createdAt: stamp(220),
    content: '再核验一次普通用户追问不会被误伤，并且把受影响的单元测试与构建门禁结果列出来。',
  },
  {
    id: 'assistant-3b',
    role: 'assistant',
    createdAt: stamp(238),
    durationMs: 22400,
    content: '',
    segments: [
      {
        type: 'text',
        content: '已逐项核对只读消息投影与所有受影响的桌面单测清单：\n\n1. `storedMatterAssignment.test.ts`：覆盖 Round 22 截图原样追发消息、`mustFix:` 非重复项提取与去重、旧版带 `absolutePath` 与 `.peer-agent` 尾注、独立 `Authoritative specification: spec.md` 尾注以及普通用户追问原样保留。\n2. `TaskWorkspaceView.test.ts`：确认现行 Matter Run 顶部零 `<CoordinationLog>`、无待决策卡时不渲染 `.bot-task-coordination-facts` 空容器；有待决策卡时仍正常显示决策卡片。\n3. `CoordinationDetails.test.ts`：确认旧版协同会话仅在存在 `session.coordination` 时于右侧「边界与信息」标签内按需提供 `<CoordinationLog>`。\n4. `drawerState.test.ts` & `workerPresentation.test.ts`：确认运行态收到 `"推进中断"` 时在中文显示「仍在执行，暂无新输出」、英文显示 `Still running · awaiting output`，而真实 `paused` / `failed` 状态保持原有中断与失败文案。\n5. `botTaskWorkspaceSurface.test.ts`：锁死整条 `.bot-task-conversation-stage` → `.bot-inline-scene--seamless` → `.conversation-chat-drawer-shell` → `.conversation-chat-drawer__body` → `.chat-surface-shell` → `.chat-thread` 高度与滚动样式契约。',
      },
      {
        type: 'toolCalls',
        calls: [
          {
            toolCallId: 'tc-5',
            name: 'run_command',
            status: 'done',
            summary: '执行 node --test 复跑受影响的 113 项桌面单元测试',
            args: { command: 'node --test apps/desktop/renderer/src/project-agent/**/*.test.ts' },
            result: 'pass 113, fail 0, skipped 0 (724ms).',
          },
          {
            toolCallId: 'tc-6',
            name: 'run_command',
            status: 'done',
            summary: '执行 pnpm --filter @peer-agent/desktop build 与 packaged-main 校验',
            args: { command: 'pnpm --filter @peer-agent/desktop build && pnpm check:packaged-main' },
            result: 'Vite production bundle built cleanly; 669 packaged main modules verified.',
          },
        ],
      },
    ],
  },
  {
    id: 'assistant-4',
    role: 'assistant',
    createdAt: stamp(250),
    durationMs: 28600,
    content: '',
    segments: [
      {
        type: 'text',
        content: '最后补充长对话尾部与代码块底部留白检查：\n\n- 滚动到最底部时，`.bot-task-workspace .bot-inline-scene--seamless .chat-thread` 提供清晰的底部呼吸留白。\n- `.chat-scroll-bottom-btn` 仅在确实存在可滚溢出且未位于底部时出现，贴齐对话底缘上方而不遮挡输入框。\n- 现行 Matter Run 顶部零 `.bot-coordination-log` 元素，历史旧版协同会话则按需收敛在右侧「任务详情 → 边界与信息」内。\n\n```ts\nexport const scrollAcceptance = {\n  unbrokenFlexHeightChain: true,\n  zeroBottomOcclusion: true,\n  zeroCoordinationLogErrorBar: true,\n  cleanSameRunFollowUpBubble: true,\n  calmRunningStatusLabel: true,\n};\n```\n\n最终验收尾行：最后一行文字与代码块均须完整露在底部输入框上方，零裁切、零遮挡。',
      },
    ],
  },
];

const fixture = `
import { useState } from 'react';
import { createRoot } from 'react-dom/client';
import { createI18n } from '@peer-agent/i18n';
import { TaskWorkspaceView } from './renderer/src/project-agent/task-workspace/TaskWorkspaceView.tsx';
import { ConfirmProvider } from './renderer/src/app/components/ConfirmProvider.tsx';
import { TaskCancellationProvider } from './renderer/src/project-agent/state/TaskCancellation.tsx';
import { readDrawerSession } from './renderer/src/project-agent/state/drawerState.ts';
import './renderer/src/styles.css';
import './renderer/src/workbench/resource-workspace.css';
import './renderer/src/project-agent/styles/bot-list.css';
import './renderer/src/project-agent/styles/bot-conversation.css';
import './renderer/src/project-agent/styles/bot-work-panel.css';
import './renderer/src/project-agent/styles/bot-matter.css';

const params = new URLSearchParams(location.search);
const theme = params.get('theme') === 'paper' ? 'light' : 'dark';
const locale = params.get('locale') || 'zh-CN';
const i18n = createI18n(locale);
const isZh = i18n.locale.startsWith('zh');
document.documentElement.dataset.theme = theme;
document.documentElement.dataset.palette = 'frost';

const profile = {
  workspaceId: 'fixture-ws',
  displayName: 'peer-dev',
  avatar: { kind: 'generated', shape: 'circle', color: 'neutral' },
};

const run = {
  sessionId: 'fixture-run-385',
  followUpEpoch: 1,
  state: 'running',
  hostStatus: 'running',
  executionMode: 'write',
  role: 'worker',
  git: {
    isolation: 'worktree',
    repo: 'Peer-Agent',
    baseBranch: 'PeerAgent/rc-55-train',
    baseSha: '3669d8d5453562211bd5e9b42a5cba6e294b0186',
    taskBranch: 'PeerAgent/fix-item-385-task-workspace-scroll-and-clean-chrome',
  },
};

const session = readDrawerSession({
  sessionId: 'fixture-run-385',
  planId: 'fixture-plan-385',
  matterId: 'a9f64220-4187-4bb8-bf49-162758ac3652',
  followUpEpoch: 1,
  title: isZh ? 'Item #385 · 任务工作台滚动与界面净化' : 'Item #385 · Task workspace scroll & clean chrome',
  status: 'running',
  statusLabel: '推进中断',
  cancelable: true,
  followUp: { owner: 'bot', inCurrentList: true, reason: 'live_execution' },
  conversationId: 'fixture-worker-conv-385',
  origin: {
    modelSelection: {
      worker: { modelId: 'opus-4-6', modelProviderId: 'worker-option', reasoningEffort: 'high' },
    },
  },
  report: {
    taskBrief: '核查任务工作台无法滚动、移除顶部突兀协同记录条、清洗追发尾注与核查推进中断文案。',
  },
});

const models = [
  { id: 'worker-option', model: 'opus-4-6', label: 'Claude Opus 4.6', defaultReasoningEffort: 'medium' },
];

function Frame() {
  const [tab, setTab] = useState(null);
  return (
    <ConfirmProvider>
      <TaskCancellationProvider workspaceId="fixture-ws" onRefresh={async () => {}}>
        <main style={{ display: 'flex', flexDirection: 'column', width: '100vw', height: '100vh', overflow: 'hidden', background: 'var(--paper-base)' }}>
          <TaskWorkspaceView
            workspaceId="fixture-ws"
            workspacePath="/workspace/Peer-Agent"
            matterId="a9f64220-4187-4bb8-bf49-162758ac3652"
            matterRun={run}
            sessionId={session.sessionId}
            session={session}
            title={session.title}
            titleId="fixture-title-385"
            taskReport={{ detail: session, state: 'ready', refresh: () => {} }}
            models={models}
            context={null}
            profile={profile}
            inspectorId="fixture-inspector-385"
            inspectorTab={tab}
            inspectorTriggerRef={{ current: null }}
            i18n={i18n}
            isZh={isZh}
            onOpenInspectorTab={setTab}
            onCloseInspector={() => setTab(null)}
            onBackToBot={() => {}}
            onTaskConversation={() => {}}
            onOpenTask={() => {}}
            onCiteToBot={() => {}}
            onRefreshSessions={async () => {}}
          />
        </main>
      </TaskCancellationProvider>
    </ConfirmProvider>
  );
}

createRoot(document.getElementById('root')).render(<Frame />);
`;

function isBlueColor(rgbText) {
  const match = /^rgba?\((\d+),\s*(\d+),\s*(\d+)/.exec(rgbText || '');
  if (!match) return false;
  const [, r, g, b] = match.map(Number);
  return b > 140 && b - r > 45 && b - g > 20;
}

const temporary = await mkdtemp(path.join(tmpdir(), 'peer385-capture-'));
const pageErrors = [];
const consoleErrors = [];
let app;

try {
  const id = '\0peer-item-385.tsx';
  await build({
    root: desktop,
    configFile: path.join(desktop, 'vite.config.ts'),
    logLevel: 'error',
    plugins: [{
      name: 'peer-item-385-fixture',
      enforce: 'pre',
      resolveId(specifier, importer) {
        if (specifier === id) return id;
        if (importer === id && specifier.startsWith('./')) return path.resolve(desktop, specifier);
      },
      load(specifier) {
        if (specifier === id) return transformWithEsbuild(fixture, id, { loader: 'tsx', jsx: 'automatic' });
      },
    }],
    build: {
      outDir: temporary,
      emptyOutDir: true,
      cssCodeSplit: false,
      rollupOptions: { input: id, output: { entryFileNames: 'fixture.js' } },
    },
  });

  const links = (await readdir(path.join(temporary, 'assets')))
    .filter((name) => name.endsWith('.css'))
    .map((name) => `<link rel="stylesheet" href="./assets/${name}">`)
    .join('');

  await writeFile(path.join(temporary, 'bootstrap.js'), `
window.peerAgent = {
  conversationsGet: async () => ({
    meta: { mode: 'chat' },
    window: ${JSON.stringify(conversationWindow)},
  }),
  projectAgentReadAccessPolicy: async () => ({
    ok: true,
    policy: { accessLevel: 'full_local', revision: 1, workspaceId: 'fixture-ws', conversationId: 'fixture-worker-conv-385' },
  }),
  projectAgentListApprovals: async () => ({ ok: true, approvals: [] }),
  projectAgentReadCoordinationLog: async () => ({ ok: false, code: 'coordination_unavailable' }),
  onProjectAgentChanged: () => () => {},
  onProjectAgentConversationChanged: () => () => {},
  onProjectMatterChanged: () => () => {},
  onRuntimeEvent: () => () => {},
};`);

  await writeFile(
    path.join(temporary, 'index.html'),
    `<!doctype html><html><meta charset="utf-8">${links}<body><div id="root"></div><script src="./bootstrap.js"></script><script type="module" src="./fixture.js"></script></body></html>`,
  );

  const launcher = path.join(temporary, 'main.cjs');
  await writeFile(launcher, `
const { app, BrowserWindow } = require('electron');
const create = require(${JSON.stringify(electronTestWindowPath)}).setupElectronFixtureWindows(app, BrowserWindow);
app.setPath('userData', ${JSON.stringify(path.join(temporary, 'profile'))});
app.whenReady().then(() => create({
  width: 1360,
  height: 880,
  show: false,
  focusable: false,
  webPreferences: { sandbox: true, contextIsolation: true },
}).loadFile(${JSON.stringify(path.join(temporary, 'index.html'))}));`);

  app = await launchElectronTest({
    args: [launcher],
    executablePath: require('electron'),
    env: { ...process.env, PEER_ELECTRON_SHOW_WINDOW: '0', PEER_AGENT_HOME: path.join(temporary, 'data') },
  }, 'hidden');

  const page = await app.firstWindow();
  page.on('pageerror', (error) => pageErrors.push(String(error)));
  page.on('console', (message) => {
    if (message.type() === 'error') consoleErrors.push(message.text());
  });
  await mkdir(output, { recursive: true });

  const themes = {};
  for (const theme of ['obsidian', 'paper']) {
    const url = new URL(page.url());
    url.search = new URLSearchParams({ theme, locale: 'zh-CN' });
    await page.setViewportSize({ width: 1360, height: 880 });
    await page.goto(url.href);
    await page.locator('[data-msg-id="assistant-4"]').waitFor();
    await page.evaluate(() => document.fonts.ready);
    await page.waitForTimeout(120);

    const windowState = await app.evaluate(({ BrowserWindow }) => ({
      windowVisible: BrowserWindow.getAllWindows().some((win) => win.isVisible()),
      windowFocused: BrowserWindow.getAllWindows().some((win) => win.isFocused()),
      focusable: BrowserWindow.getAllWindows().some((win) => win.isFocusable()),
    }));
    assert.deepEqual(windowState, { windowVisible: false, windowFocused: false, focusable: false });

    // 1. Scroll to top programmatically, verify top state + capture Obsidian top screenshot.
    await page.locator('.chat-thread').evaluate((el) => {
      el.scrollTop = 0;
      el.dispatchEvent(new Event('scroll'));
    });
    await page.waitForTimeout(80);

    const topMetrics = await page.evaluate(() => {
      const thread = document.querySelector('.chat-thread');
      const composer = document.querySelector('.bot-composer-shell');
      const scrollBtn = document.querySelector('.chat-scroll-bottom-btn');
      const touchBarText = document.querySelector('.bot-touchbar-strip')?.textContent?.trim() ?? '';
      const statusText = document.querySelector('.bot-tb-status-text')?.textContent?.trim() ?? '';
      const userBubbles = [...document.querySelectorAll('.chat-msg-user .chat-msg-text')].map((n) => n.textContent ?? '');
      const style = getComputedStyle(thread);
      const threadRect = thread.getBoundingClientRect();
      const composerRect = composer.getBoundingClientRect();
      const scrollBtnRect = scrollBtn ? scrollBtn.getBoundingClientRect() : null;
      return {
        overflowY: style.overflowY,
        scrollHeight: thread.scrollHeight,
        clientHeight: thread.clientHeight,
        scrollTop: thread.scrollTop,
        overflowDelta: thread.scrollHeight - thread.clientHeight,
        docHorizontalOverflow: document.documentElement.scrollWidth - document.documentElement.clientWidth,
        threadHorizontalOverflow: thread.scrollWidth - thread.clientWidth,
        coordinationLogCount: document.querySelectorAll('.bot-coordination-log').length,
        coordinationFactsCount: document.querySelectorAll('.bot-task-coordination-facts').length,
        touchBarText,
        statusText,
        userBubbles,
        scrollBtnVisibleAtTop: Boolean(scrollBtn),
        scrollBtnAboveComposer: scrollBtnRect ? scrollBtnRect.bottom <= composerRect.top + 1 : false,
        threadBottom: Math.round(threadRect.bottom),
        composerTop: Math.round(composerRect.top),
      };
    });

    assert.equal(topMetrics.overflowY, 'auto');
    assert.ok(topMetrics.scrollHeight > topMetrics.clientHeight + 300, JSON.stringify(topMetrics));
    assert.ok(topMetrics.scrollHeight > 2000, JSON.stringify(topMetrics));
    assert.equal(topMetrics.coordinationLogCount, 0);
    assert.equal(topMetrics.coordinationFactsCount, 0);
    assert.equal(topMetrics.statusText, '仍在执行，暂无新输出');
    assert.equal(topMetrics.touchBarText.includes('推进中断'), false);
    assert.equal(topMetrics.docHorizontalOverflow, 0);
    assert.equal(topMetrics.threadHorizontalOverflow, 0);
    assert.equal(topMetrics.scrollBtnVisibleAtTop, true);
    assert.equal(topMetrics.scrollBtnAboveComposer, true);
    for (const bubble of topMetrics.userBubbles) {
      assert.equal(bubble.includes('Authoritative specification:'), false, bubble);
      assert.equal(bubble.includes('Continue in this same run and worktree'), false, bubble);
      assert.equal(bubble.includes('eventId:'), false, bubble);
      assert.equal(bubble.includes('.peer-agent'), false, bubble);
    }

    let topScreenshot = null;
    if (theme === 'obsidian') {
      topScreenshot = path.join(output, 'item-385-task-scroll-top-obsidian.png');
      await page.screenshot({ path: topScreenshot, animations: 'disabled' });
    }

    // 2. Real mouse wheel scrolling over .chat-thread (top -> mid -> bottom).
    const threadBox = await page.locator('.chat-thread').boundingBox();
    assert.ok(threadBox && threadBox.height > 200);
    await page.mouse.move(threadBox.x + threadBox.width / 2, threadBox.y + threadBox.height / 2);
    await page.mouse.wheel(0, 620);
    await page.waitForTimeout(120);
    const wheelMidScrollTop = await page.locator('.chat-thread').evaluate((el) => el.scrollTop);
    assert.ok(wheelMidScrollTop > 100, `Expected mouse.wheel to scroll .chat-thread, got scrollTop=${wheelMidScrollTop}`);

    // Continue wheel scrolling down to bottom, then ensure exact bottom clamp.
    for (let i = 0; i < 6; i++) {
      await page.mouse.wheel(0, 900);
      await page.waitForTimeout(45);
    }
    const wheelBottomScrollTop = await page.locator('.chat-thread').evaluate((el) => el.scrollTop);
    assert.ok(wheelBottomScrollTop > wheelMidScrollTop, `wheelBottom=${wheelBottomScrollTop} mid=${wheelMidScrollTop}`);

    await page.locator('.chat-thread').evaluate((el) => {
      el.scrollTop = el.scrollHeight;
      el.dispatchEvent(new Event('scroll'));
    });
    await page.waitForTimeout(80);

    const bottomMetrics = await page.evaluate(() => {
      const thread = document.querySelector('.chat-thread');
      const composer = document.querySelector('.bot-composer-shell');
      const messages = [...document.querySelectorAll('.chat-msg')];
      const lastMsg = messages.at(-1);
      const threadRect = thread.getBoundingClientRect();
      const composerRect = composer.getBoundingClientRect();
      const lastRect = lastMsg.getBoundingClientRect();
      const remainingToBottom = thread.scrollHeight - thread.scrollTop - thread.clientHeight;
      return {
        scrollTop: Math.round(thread.scrollTop),
        scrollHeight: thread.scrollHeight,
        clientHeight: thread.clientHeight,
        remainingToBottom,
        lastMessageBottom: Math.round(lastRect.bottom),
        threadBottom: Math.round(threadRect.bottom),
        composerTop: Math.round(composerRect.top),
        gapAboveComposer: Math.round(composerRect.top - lastRect.bottom),
        lastMessageAboveComposer: lastRect.bottom <= composerRect.top + 1 && lastRect.bottom <= threadRect.bottom + 1,
        scrollBtnCountAtBottom: document.querySelectorAll('.chat-scroll-bottom-btn').length,
      };
    });

    assert.ok(bottomMetrics.remainingToBottom <= 2, JSON.stringify(bottomMetrics));
    assert.equal(bottomMetrics.lastMessageAboveComposer, true, JSON.stringify(bottomMetrics));
    assert.ok(bottomMetrics.gapAboveComposer >= 8, JSON.stringify(bottomMetrics));
    assert.equal(bottomMetrics.scrollBtnCountAtBottom, 0);

    // 3. Neutral zero-blue focus ring check on interactive composer controls.
    const focusCheck = await page.evaluate(() => {
      const textarea = document.querySelector('.bot-task-followup-form textarea');
      const frame = document.querySelector('.bot-task-composer-frame');
      textarea.focus();
      const frameBorder = getComputedStyle(frame).borderColor;
      const focusToken = getComputedStyle(document.documentElement).getPropertyValue('--ui-focus-color').trim();
      const stopBtn = document.querySelector('.bot-tb-chip');
      stopBtn?.focus();
      const stopOutline = stopBtn ? getComputedStyle(stopBtn).outlineColor : '';
      textarea.blur();
      stopBtn?.blur();
      return { frameBorder, focusToken, stopOutline };
    });
    assert.equal(isBlueColor(focusCheck.frameBorder), false, JSON.stringify(focusCheck));
    assert.equal(isBlueColor(focusCheck.stopOutline), false, JSON.stringify(focusCheck));

    const bottomScreenshot = path.join(output, `item-385-task-scroll-bottom-${theme}.png`);
    await page.screenshot({ path: bottomScreenshot, animations: 'disabled' });

    themes[theme] = {
      ...windowState,
      topMetrics,
      wheelMidScrollTop: Math.round(wheelMidScrollTop),
      wheelBottomScrollTop: Math.round(wheelBottomScrollTop),
      bottomMetrics,
      focusCheck,
      screenshots: {
        ...(topScreenshot ? { top: topScreenshot } : {}),
        bottom: bottomScreenshot,
      },
    };
  }

  assert.deepEqual(pageErrors, []);
  assert.deepEqual(consoleErrors, []);

  const reportPath = path.join(output, 'item-385-visual-report.json');
  await writeFile(reportPath, JSON.stringify({
    candidateHead: execFileSync('git', ['rev-parse', 'HEAD'], { cwd: desktop, encoding: 'utf8' }).trim(),
    candidateTree: execFileSync('git', ['rev-parse', 'HEAD^{tree}'], { cwd: desktop, encoding: 'utf8' }).trim(),
    windowVisible: false,
    windowFocused: false,
    pageErrors,
    consoleErrors,
    themes,
  }, null, 2) + '\n');
  console.log(`Item #385 hidden Electron scroll verification passed. Report: ${reportPath}`);
} finally {
  await app?.close();
  await rm(temporary, { force: true, recursive: true });
}
