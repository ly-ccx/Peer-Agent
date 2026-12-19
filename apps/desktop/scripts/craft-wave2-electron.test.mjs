import assert from 'node:assert/strict';
import test from 'node:test';
import { openCraftFixture } from './craft-electron-fixture.mjs';

function installFixtureApi() {
  const off = () => () => {};
  const botNames = ['阿蓝', '小禾', '桃子'];
  const bots = botNames.map((displayName, i) => ({
    workspaceId: 'bot-' + i,
    profile: {
      displayName,
      avatar: { kind: 'generated', seed: displayName, color: ['blue', 'green', 'pink'][i] },
    },
  }));
  const group = {
    ok: true,
    meta: {
      id: 'editors',
      title: '编辑部',
      memberBotIds: bots.map((b) => b.workspaceId),
      coordinatorBotId: 'bot-0',
    },
    effectiveMembers: bots.map((b) => ({ botId: b.workspaceId, name: b.profile.displayName })),
  };
  const server = {
    id: 'docs',
    displayName: '项目文档',
    enabled: true,
    serverUrl: 'https://docs.example.test/mcp?token=fixture-credential',
    transport: 'streamable_http',
    health: { status: 'ok' },
    manifestUpdatedAt: '2026-12-04T01:00:00Z',
    toolsCount: 3,
    tools: [
      { name: 'search_documents', description: '按关键词搜索项目文档，返回匹配的标题与摘要。' },
      { name: 'read_document', description: '打开指定文档并读取正文。' },
      { name: 'list_revisions', visible: false },
    ],
  };
  const routines = ['整理每日摘要', '检查待审文档', '同步项目进度'].map((name, i) => ({
    id: String(i),
    name,
    enabled: i !== 2,
    targetId: 'bot-' + i,
    revision: 1,
    trigger: {
      kind: 'cron',
      expression: ['0 9 * * *', '30 9 * * 1-5', '*/30 * * * *'][i],
      timezone: 'Asia/Shanghai',
    },
    lastRunStatus: ['succeeded', 'running', undefined][i],
  }));
  const doc = { id: 'brief', title: '项目进度画布', pinned: true, format: 'html_canvas', revision: 1 };
  window.wave2 = { bots, group };
  window.peerAgent = {
    onLlmOAuthPending: off,
    onLlmOAuthAuthorized: off,
    onLlmOAuthRefreshed: off,
    llmListChannels: async () => [],
    llmListProviderGroups: async () => [],
    getSettings: async () => ({}),
    llmFetchModels: async () => ({
      success: true,
      source: 'remote',
      models: [{ id: 'editor-model', contextWindow: 65536, supportsVision: true }],
    }),
    llmAddProvider: async (value) => {
      window.savedModel = value;
      return value;
    },
    mcpListInstalled: async () => (window.removedServer ? [] : [server]),
    mcpListCredentials: async () => [],
    projectAgentList: async () => ({ ok: true, items: bots }),
    mcpConnectAndRegister: async () => ({ state: 'failed', view: { id: 'failed-probe' } }),
    mcpSetToolVisibility: async ({ toolName, visible }) => {
      server.tools.find((t) => t.name === toolName).visible = visible;
    },
    mcpUninstall: async ({ serverId }) => {
      window.removedServer = serverId;
    },
    mcpRefreshManifest: async ({ serverId }) => ({
      view: { id: serverId },
      manifest: { health: { status: 'ok' }, tools: [], prompts: [], resources: [] },
    }),
    mcpUpsertServer: async (patch) => {
      Object.assign(server, patch);
      return server;
    },
    onProjectAgentRoutineChanged: off,
    onProjectAgentPageUpdated: off,
    projectAgentWorkspaceRequest: async (method, args) => {
      if (method === 'routine.list') return { ok: true, items: routines };
      if (method === 'routine.toggle') {
        routines.find((r) => r.id === args.routineId).enabled = args.enabled;
        return { ok: true };
      }
      if (method === 'page.list') return { ok: true, items: [doc] };
      if (method === 'page.get') return { ok: true, version: doc, content: '<article>fixture source</article>' };
      if (method === 'group.chat.get') return group;
      if (method === 'group.chat.create') {
        window.createdGroup = args;
        return group;
      }
      if (method === 'group.chat.window') return { ok:true, nextBeforeCursor:null, events:[
        {eventId:'intro', messageId:'intro', type:'user_input', authorKind:'user', at:'2026-12-04T01:00:00Z', payload:{text:'请一起整理本周发布说明。'}},
        {eventId:'reply', messageId:'reply', type:'bot_message', authorKind:'bot', authorBotId:'bot-0', at:'2026-12-04T01:01:00Z', payload:{text:'初稿已整理好，等你确认标题后就可以定稿。'}},
      ]};
      return { ok: true, items: [] };
    },
    preparePageCanvas: async () => ({ ok: false, code: 'CANVAS_UNAVAILABLE' }),
  };
}

const fixture = `
import React, {useState} from 'react';
import {createRoot} from 'react-dom/client';
import {createI18n} from '@peer-agent/i18n';
import { I18nContext } from './renderer/src/app/I18nContext.ts';
import {ConfirmProvider} from './renderer/src/app/components/ConfirmProvider.tsx';
import {LlmSettingsPanel} from './renderer/src/app/components/LlmSettingsPanel.tsx';
import {McpSettingsPanel} from './renderer/src/app/components/McpSettingsPanel.tsx';
import {GroupThread} from './renderer/src/project-agent/workspace/GroupThread.tsx';
import {GroupEditor} from './renderer/src/project-agent/workspace/GroupEditor.tsx';
import {WorkspaceWorkDirectory} from './renderer/src/project-agent/workspace/WorkspaceWorkDirectory.tsx';
import './renderer/src/styles.css';
import './renderer/src/project-agent/styles/bot-list.css';
import './renderer/src/project-agent/styles/persistent-workspace.css';
import './renderer/src/capabilities/capability-workbench.css';
import './renderer/src/automations/automations.css';
const params = new URLSearchParams(location.search), view=params.get('view'), i18n=createI18n(params.get('lang')), noop=()=>{};
document.documentElement.lang=i18n.locale;
document.documentElement.dataset.theme=params.get('theme')||'light';
const {bots,group}=window.wave2;
function Fixture(){
  const [editing,setEditing]=useState(false);
  return <ConfirmProvider><main style={{height:'100vh',display:view==='group'?'flex':'block',flexDirection:'column',color:'var(--graphite-base)',background:'var(--paper-base)',padding:24,boxSizing:'border-box'}}>
    {view==='model'?<LlmSettingsPanel i18n={i18n}/>:view==='mcp'?<McpSettingsPanel/>:view==='create'?<GroupEditor bots={bots} zh onSaved={noop} onClose={noop}/>:view==='group'?<>
    <GroupThread bots={bots} group={group} directory={{states:new Map([['bot:bot-0',{state:'needs_you'}]]),chats:{data:[group],refresh:noop}}} i18n={i18n} onEdit={()=>setEditing(true)} onMatter={noop}/>
    {editing&&<GroupEditor group={group} bots={bots} zh onSaved={noop} onClose={()=>setEditing(false)}/>}</>:
    <WorkspaceWorkDirectory view={view==='pages'?'pages':'routines'} i18n={i18n} onBack={noop} onMatter={noop} onWatch={noop}
      targetName={id=>bots.find(b=>b.workspaceId===id).profile.displayName} renderSchedules={noop} sidebarControl={null}/>}
  </main></ConfirmProvider>;
}
createRoot(document.getElementById('root')).render(<I18nContext.Provider value={i18n}><Fixture/></I18nContext.Provider>);
`;

test(
  'Wave 2 secondary workbenches preserve drafts, focus, tool visibility and document fallback',
  { timeout: 120_000 },
  async (t) => {
    const { page, open, capture } = await openCraftFixture(t, fixture, installFixtureApi, {
      width: 920,
      height: 650,
    });
    async function captureSurface(name, surface) {
      await page.evaluate(() => document.fonts.ready);
      const clipped = await surface.evaluate(root => {
        const bounds = root.getBoundingClientRect();
        if (root.scrollWidth > root.clientWidth + 1) return 'horizontal overflow';
        for (const el of root.querySelectorAll('button,input,textarea')) {
          if (!el.checkVisibility()) continue;
          const rect = el.getBoundingClientRect();
          if (rect.width && (rect.left < Math.max(0, bounds.left) - 1 || rect.right > Math.min(innerWidth, bounds.right) + 1 ||
              rect.top < -1 || rect.bottom > innerHeight + 1)) return el.textContent || el.getAttribute('aria-label') || el.tagName;
        }
        return null;
      });
      assert.equal(clipped, null, name + ' clipped ' + clipped);
      await capture(name);
    }
    const errors = [];
    page.on('pageerror', (e) => {
      errors.push(e.message);
      t.diagnostic(e.message);
    });
    const button = (name, scope = page) => scope.getByRole('button', { name, exact: true });
    const dialog = (name) => page.getByRole('dialog', { name });
    for (const theme of ['light', 'dark']) {
      await open('model', theme);
      await button('添加提供商').first().click();
      await button('手动添加模型').click();
      const modal = dialog('添加模型连接');
      await modal.locator('[data-field="apiKey"]').fill('fixture-example-key');
      await modal.locator('[data-field="model"]').fill('editor-model');
      const advanced = modal.locator('[data-field="advanced"]');
      await advanced.focus();
      await page.keyboard.press('Tab');
      assert.equal(await button('测试连接').evaluate((el) => el === document.activeElement), true);
      await advanced.click();
      await modal.getByText('Base URL', { exact: true }).waitFor();
      await advanced.click();
      assert.equal(await modal.getByText('Base URL', { exact: true }).count(), 0);
      await modal.locator('[data-field="model"]').fill('missing-model');
      await button('测试连接').click();
      await modal.getByRole('alert').waitFor();
      assert.equal(await modal.locator('[data-field="model"]').getAttribute('aria-invalid'), 'true');
      assert.equal(await modal.locator('[data-field="apiKey"]').inputValue(), 'fixture-example-key');
      await modal.locator('[data-field="model"]').fill('editor-model');
      await button('测试连接').click();
      await modal
        .getByRole('status')
        .getByText(/65,536/)
        .waitFor();
      await page.waitForFunction(() => document.fonts.status === 'loaded');
      await captureSurface('model-add-2layer-' + theme + '.png', modal);
      await button('保存模型').click();
      await page.waitForFunction(() => window.savedModel?.contextWindow === 65536);
      await open('mcp', theme);
      await page.locator('.mcp-card').click();
      const detail = dialog(/MCP 详情/);
      const tool = detail.getByRole('switch', { name: /search_documents/ });
      await tool.waitFor();
      assert.equal(await detail.locator('details').first().getAttribute('open'), null);
      await captureSurface('mcp-detail-' + theme + '.png', detail);
      await tool.click();
      await page.waitForFunction(
        () => document.querySelector('[aria-label*="search_documents"]').getAttribute('aria-checked') === 'false',
      );
      await button('更多连接操作', detail).click();
      await page.getByRole('menuitem', { name: '编辑连接' }).click();
      const editor = dialog('编辑连接');
      assert.equal(await editor.getByLabel('服务地址').inputValue(), 'https://docs.example.test/mcp');
      await editor.getByLabel('名称').fill('产品文档');
      await button('保存连接', editor).click();
      await detail.getByRole('heading', { name: '产品文档' }).waitFor();
      await button('更多连接操作', detail).click();
      await page.getByRole('menuitem', { name: '移除连接' }).click();
      await page
        .getByText(/移除「产品文档」后/)
        .first()
        .waitFor();
      await button('移除连接', dialog('移除连接')).click();
      await page.waitForFunction(() => window.removedServer === 'docs');
    }
    await open('mcp', 'light', 'en-US');
    await button('Add connection').click();
    await dialog('Add connection').getByLabel('Name', { exact: true }).waitFor();
    await button('Cancel').click();
    await page.locator('.mcp-card').click();
    const englishDetail = dialog(/MCP details/);
    await button('More connection actions', englishDetail).click();
    await page.getByRole('menuitem', { name: 'Edit connection' }).click();
    assert.equal(await dialog('Edit connection').getByLabel('Service address').inputValue(), 'https://docs.example.test/mcp');
    await open('mcp');
    await button('添加连接').click();
    const add = dialog('添加连接');
    const address = add.locator('input').nth(1);
    await add.getByLabel('名称').fill('我的连接');
    await address.fill('https://offline.example.test/mcp');
    await button('连接', add).click();
    await add.getByText(/未能连接服务/).waitFor();
    assert.equal(await address.inputValue(), 'https://offline.example.test/mcp');
    await address.fill('https://working.example.test/mcp');
    await button('连接', add).click();
    await add.waitFor({ state: 'detached' });
    await open('routines');
    await page.getByText(/每个工作日 09:30/).waitFor();
    await page.getByText(/每 30 分钟/).waitFor();
    await captureSurface('routines-frost-list-light.png',page.locator('.ws-work-directory'));
    const enabled = page.getByRole('switch', { name: '启用 整理每日摘要' });
    await enabled.click();
    await page.waitForFunction(
      () => document.querySelector('[aria-label="启用 整理每日摘要"]').getAttribute('aria-checked') === 'false',
    );
    await open('pages');
    await button('项目进度画布').click();
    await page.getByText('预览暂不可用', { exact: true }).waitFor();
    assert.equal(await page.locator('pre').count(), 0);
    await button('重试').click();
    await page.getByText('预览暂不可用', { exact: true }).waitFor();
    await button('查看源码').click();
    assert.match(await page.locator('pre').innerText(), /fixture source/);
    await open('group');
    const composer = page.getByRole('textbox', { name: '编辑部' });
    await composer.fill('保留后文');
    await composer.press('Home');
    await page.keyboard.insertText('@');
    await page.getByRole('option').first().click();
    assert.equal(await composer.inputValue(), '@阿蓝 保留后文');
    await composer.fill('');
    await page.getByText(/阿蓝 · 等待审批或确认/).waitFor();
    await captureSurface('group-header-light.png',page.locator('.ws-thread'));
    await button('编辑群聊').click();
    await dialog('编辑群聊').getByRole('checkbox', { name: '阿蓝' }).waitFor();
    await captureSurface('group-header-editor-light.png',dialog('编辑群聊'));
    await page.keyboard.press('Escape');
    await dialog('编辑群聊').waitFor({ state: 'detached' });
    assert.equal(await button('编辑群聊').evaluate((el) => el === document.activeElement), true);
    await open('create');
    const create = dialog('新建群聊');
    await create.getByLabel('群名').fill('新项目');
    await create.getByRole('checkbox', { name: '阿蓝' }).check();
    assert.equal(await button('保存', create).isDisabled(), true);
    await create.getByRole('checkbox', { name: '小禾' }).check();
    await button('设为协调者', create).click();
    await button('保存', create).click();
    await page.waitForFunction(() => window.createdGroup?.coordinatorBotId === 'bot-1');
    assert.deepEqual(errors, []);
  },
);
