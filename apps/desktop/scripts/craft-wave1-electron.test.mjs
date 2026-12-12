import assert from 'node:assert/strict';
import test from 'node:test';
import { openCraftFixture } from './craft-electron-fixture.mjs';

function installFixtureApi() {
  const off = () => () => {};
  window.peerAgent = {
    onProjectAgentChanged: off, onProjectAgentConversationChanged: off,
    projectAgentListApprovals: async ({ directTurn }) => {
      if (directTurn) return { ok: true, directCards: [] };
      if (window.failApprovalRead) throw Error('fixture unavailable');
      return { ok: true, approvals: [{ approvalId: 'request', sessionId: 'desktop-tests', state: 'open',
        summary: '请批准在本地运行桌面端回归测试，核对窗口是否静默启动，并保留命令输出供验收。' }] };
    },
    projectAgentDecideApproval: async () => { throw Error('decision receipt unavailable'); },
    projectAgentReadEvidence: async ({ evidenceRefs }) => evidenceRefs
      ? { ok: true, items: evidenceRefs.map(evidenceRef => ({ evidenceRef, toolName: 'bash' })) }
      : { ok: true, kind: 'command', availability: 'available', deliveryStatus: 'available', source: { toolName: 'bash' },
        summary: JSON.stringify({ stdout: '✓ 窗口启动检查通过\n✓ 默认启动保持静默', stderr: '窗口退出超时，等待关闭回执。' }) },
    projectAgentReadAccessPolicy: async () => ({ ok: true, policy: { workspaceId: 'desktop', revision: 1, accessLevel: 'ask_before_local' } }),
    projectMatter: async () => ({ ok: true, needsYou: [{ title: '复核桌面端静默启动' }] }),
  };
}

const fixture = `
import React, { useState } from 'react';
import { createRoot } from 'react-dom/client';
import { createI18n } from '@peer-agent/i18n';
import { MatterDetailView } from './renderer/src/project-agent/matter/MatterDetailView.tsx';
import { MatterReadOnlyRun } from './renderer/src/project-agent/matter/MatterReadOnlyRun.tsx';
import { TaskWorkspaceView } from './renderer/src/project-agent/task-workspace/TaskWorkspaceView.tsx';
import { BotList } from './renderer/src/project-agent/BotList.tsx';
import { readDrawerSession } from './renderer/src/project-agent/state/drawerState.ts';
import './renderer/src/styles.css';
import './renderer/src/project-agent/styles/bot-list.css';
import './renderer/src/project-agent/styles/bot-matter.css';
import './renderer/src/project-agent/styles/bot-drawer.css';
import './renderer/src/project-agent/styles/bot-conversation.css';
import './renderer/src/project-agent/styles/persistent-workspace.css';
const params = new URLSearchParams(location.search), mode = params.get('view');
document.documentElement.dataset.theme = params.get('theme') || 'light';
document.documentElement.lang = 'zh-CN';
const i18n = createI18n('zh-CN'), noop = () => {}, at = '2026-12-04T05:00:00Z';
const profile = { displayName: '桌面端项目', avatar: {kind:'generated', seed:'desktop', color:'blue'} };
const bot = { workspaceId: 'desktop', profile, state:{ needsYou:1, running:1, unread:1 }, preview:'静默启动验收',
  lastActiveAt:at, activeSessions:[{ sessionId:'desktop-tests', title:'复核静默启动', status:'running', updatedAt:at }] };
const directory = { chats:{data:[]}, teams:[], states:new Map([['bot:desktop',{state:'needs_you',pendingApprovalCount:1,activeRunCount:1,activeMatterCount:1}]]) };
localStorage.setItem('peer.desktop.sidebar.pins.v1', JSON.stringify(['bot:desktop']));
const session = readDrawerSession({ sessionId:'desktop-tests', title:'复核静默启动', status:'waiting_user', modelLabel:'项目模型', modelEffort:'中',
  report:{ taskBrief:'检查桌面端回归结果。', summary:'本轮回归已留下命令记录，等待确认。' } });
session.evidenceRefs = ['cmd:desktop-tests'];
const matter = { matterId:'release', number:12, title:'复核桌面端静默启动', goal:'确认打开任务、预览文件和运行测试时，桌面窗口保持静默。',
  origin:{kind:'bot_chat'}, status:'waiting', needsYou:true, briefRevision:3, constraints:[],
  doneMeans:[{id:'unit',text:'桌面单元测试全部通过',status:'met'},{id:'window',text:'本地运行端到端测试时没有可见窗口弹出',status:'open'}],
  deliveryHistory:[], deliverables:[{ deliverableId:'report',kind:'file',label:'静默启动回归报告.md',sourceRef:{evidenceRef:'cmd:desktop-tests'},validity:'available' }],
  needsYouDecision:{requestId:'r',context:'单元测试已通过，窗口关闭仍需复核。',question:'是否继续进行端到端复核？', options:[{id:'review',label:'继续复核',recommended:true}]} };
const latestRun = {sessionId:'desktop-tests',followUpEpoch:2,state:'waiting',role:'worker'};
const earlierRun = {...latestRun,followUpEpoch:1,state:'accepted'};
const read = { value:{matter,activities:[],runs:[latestRun, earlierRun],nextRunOffset:null,nextActivitySeq:null},
  messages:[], reload:noop };
function Fixture() {
  const [tab,setTab] = useState('coordination'), [expanded,setExpanded] = useState(false);
  const [taskId, setTaskId] = useState(session.sessionId);
  const [historyRun, setHistoryRun] = useState(null);
  React.useEffect(() => {
    const select = event => setTaskId(event.detail);
    window.addEventListener('fixture-select-task', select);
    return () => window.removeEventListener('fixture-select-task', select);
  }, []);
  const active = { ...session, sessionId: taskId };
  return <div style={{height:'100vh',display:'flex',color:'var(--graphite-base)',background:'var(--paper-base)'}}>
    {mode !== 'task' && <aside style={{width:280,display:'flex',flexDirection:'column',background:'var(--paper-sheet)',borderRight:'1px solid var(--graphite-hairline)'}}>
      <h3 style={{padding:'0 16px'}}>项目机器人</h3><BotList roster={{directory,catalog:[bot],groupId:null,onGroup:noop,onCreateGroup:noop}}
      items={[bot]} openedId="desktop" highlightedId="desktop" expandedBots={{desktop:expanded}} onToggleExpand={()=>setExpanded(!expanded)}
      onOpenTask={noop} onOpen={noop} onHighlight={noop} onAttention={noop} i18n={i18n} /></aside>}
    <div style={{minWidth:0,flex:1,display:'flex',flexDirection:'column'}}>
      <header className="bot-main-head"><strong>{mode === 'task' ? '复核静默启动' : '任务手册'}</strong></header>
      {mode === 'task' ? <TaskWorkspaceView workspaceId="desktop" workspacePath="/fixture" profile={profile} sessionId={taskId}
        session={active} title={session.title} titleId="task-title" taskReport={{detail:active,state:'ready',refresh:noop}} models={[]}
        context={null} inspectorId="scope" inspectorTab={tab} onOpenInspectorTab={setTab} onCloseInspector={()=>setTab(null)} inspectorTriggerRef={{current:null}}
        i18n={i18n} isZh onBackToBot={noop} onTaskConversation={noop} onOpenTask={noop} onCiteToBot={noop} onRefreshSessions={async()=>{}} /> :
      historyRun ? <MatterReadOnlyRun workspaceId="desktop" sessionId={historyRun.sessionId} run={historyRun} i18n={i18n} isZh onEvidence={noop} /> :
      <MatterDetailView hidden={false} workspaceId="desktop" matterId="release" read={read} workIndex={{byId:new Map([[session.sessionId,{...session,followUpEpoch:2, modelLabel:'桌面端测试', modelEffort:''}]])}}
        i18n={i18n} isZh onRun={setHistoryRun} onEvidence={noop} />}</div></div>;
}
createRoot(document.getElementById('root')).render(<Fixture />);
`;

test('Wave 1 matter, pinned navigation and task decisions in Electron', { timeout: 90_000 }, async t => {
  const { page, open, capture } = await openCraftFixture(t, fixture, installFixtureApi, { width: 1240, height: 820 });
  const errors = [];
  page.on('pageerror', e => errors.push(e.message));
  for (const theme of ['light', 'dark']) {
    await open('matter', theme);
    const ledger = page.locator('details.matter-ledger-links');
    const summary = ledger.locator(':scope > summary');
    await summary.getByText('执行信息与外链', { exact: true }).waitFor();
    assert.equal(await ledger.getAttribute('open'), null);
    await summary.click();
    assert.equal(await ledger.evaluate(node => node.open), true);
    await ledger.locator('[data-matter-run="desktop-tests:2"]').waitFor();
    const attempts = ledger.locator('.matter-run-attempts');
    assert.equal(await attempts.getAttribute('open'), null);
    const earlier = attempts.locator('[data-matter-run="desktop-tests:1"]');
    assert.equal(await earlier.isVisible(), false);
    assert.ok(!(await page.locator('.matter-detail').innerText()).includes('briefRevision'));
    assert.ok(await page.locator('.matter-detail-body').evaluate(el => el.scrollWidth <= el.clientWidth));
    await capture('matter-detail-' + theme + '.png');
    await attempts.locator('summary').click();
    await earlier.click();
    await page.getByText('第 2 轮续办', { exact: true }).waitFor();
    await page.getByText('只读历史', { exact: true }).waitFor();
    const technical = page.locator('.matter-technical');
    assert.equal(await technical.getAttribute('open'), null);
    await technical.locator('summary').click();
    assert.match(await technical.locator('pre').innerText(), /"followUpEpoch": 1/);
  }
  await open('matter', 'light');
  const pin = page.locator('.ws-pin');
  await pin.getByRole('button', { name: /展开子任务/ }).click();
  await page.locator('.ws-pins + .pin-tray .bot-sidebar-tasks').waitFor();
  await pin.click({ button: 'right' });
  const menu = page.getByRole('menu');
  await menu.waitFor();
  await page.mouse.move(1150, 700);
  await page.keyboard.press('ArrowDown');
  assert.equal(await menu.evaluate(el => el.contains(document.activeElement)), true);
  await capture('sidebar-pinned-menu-light.png');
  await page.keyboard.press('Escape');
  await menu.waitFor({ state: 'detached' });
  await open('task');
  await page.getByRole('button', { name: '批准计划' }).waitFor();
  await page.locator('.bot-evidence-list button').click();
  await page.getByText('错误输出', { exact: true }).waitFor();
  assert.equal(await page.locator('.bot-command-output').count(), 2);
  await capture('task-decision-evidence-light.png');
  await page.getByRole('button', { name: '批准计划' }).click();
  await page.getByRole('alert').filter({ hasText: '审批状态待确认' }).waitFor();
  await page.evaluate(() => { window.failApprovalRead = true; });
  await page.getByRole('button', { name: '重试' }).click();
  assert.equal(await page.getByRole('button', { name: '批准计划' }).isDisabled(), true);
  await page.evaluate(() => { window.failApprovalRead = false; });
  await page.getByRole('button', { name: '重试' }).click();
  await page.waitForFunction(() => !document.querySelector('.bot-task-decision .is-primary').disabled);
  const followUp = page.locator('.bot-task-workspace textarea');
  await followUp.fill('第一项任务的草稿');
  const selectTask = id => page.evaluate(id => window.dispatchEvent(new CustomEvent('fixture-select-task', { detail: id })), id);
  await selectTask('another-task');
  assert.equal(await followUp.inputValue(), '');
  await followUp.fill('另一项任务的草稿');
  await selectTask('desktop-tests');
  assert.equal(await followUp.inputValue(), '第一项任务的草稿');
  assert.deepEqual(errors, []);
});
