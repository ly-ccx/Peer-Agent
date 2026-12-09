import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import path from 'node:path';
import test from 'node:test';
import { openCraftFixture } from './craft-electron-fixture.mjs';

const outputDir = '/Users/yinliang/.gemini/antigravity-cli/brain/71d2dce5-5321-4860-b86b-b7cf7bbdfbf8/scratch/item-286-header-alignment';

function installApi() {
  window.peerAgent = new Proxy({}, {
    get(_target, prop) {
      if (typeof prop === 'string' && prop.startsWith('on')) return () => () => {};
      return async () => ({ ok: true });
    },
  });
}

const fixture = `
import { createRoot } from 'react-dom/client';
import './renderer/src/styles.css';
import './renderer/src/project-agent/styles/bot-list.css';
import './renderer/src/project-agent/styles/bot-drawer.css';
import './renderer/src/project-agent/styles/bot-settings.css';
import './renderer/src/project-agent/styles/bot-work-panel.css';
import './renderer/src/project-agent/styles/bot-matter.css';
import './renderer/src/project-agent/styles/bot-reply-trace.css';
import './renderer/src/project-agent/styles/persistent-workspace.css';
import './renderer/src/workbench/resource-workspace.css';
import './renderer/src/workbench/document-reading.css';
import './renderer/src/workbench/resource-native-window.css';

function MainHead() {
  return <header className="bot-main-head">
    <button type="button" className="bot-main-identity">
      <span className="bot-avatar" />
      <span className="bot-main-title">Peer</span>
    </button>
  </header>;
}

function Shell({ children, drawer, collapsed }) {
  return <div className={collapsed ? 'bot-shell is-sidebar-collapsed' : 'bot-shell'}>
    {collapsed ? <div className="bot-collapsed-chrome-bar" /> : <aside className="bot-column" aria-label="机器人" />}
    <section className="bot-main">
      <div className="bot-main-thread">
        <MainHead />
        <div className="bot-main-stage-convo">{children}</div>
      </div>
    </section>
    {drawer}
  </div>;
}

function ReplyResource() {
  return <div className="bot-resource-layout" data-resource-open="true">
    <div className="bot-resource-primary"><Shell /></div>
    <div className="bot-resource-pane">
      <section className="resource-workspace" style={{ width: 440 }}>
        <header className="resource-workspace-header">
          <div className="resource-detail-heading"><span>回复详情</span></div>
          <span className="resource-workspace-divider" />
          <div className="resource-workspace-controls">
            <button type="button" className="ui-button" aria-label="收起工作区">×</button>
          </div>
        </header>
        <div className="bot-detail-content" />
      </section>
    </div>
  </div>;
}

function SettingsDrawer() {
  return <Shell drawer={<div className="bot-drawer-dock-frame is-open">
    <aside className="bot-drawer-dock is-open" aria-label="机器人设置">
      <div className="bot-drawer-body">
        <div className="bot-drawer-chrome bot-drawer-chrome--bar">
          <div className="bot-drawer-bar">
            <div className="bot-drawer-tabs bot-drawer-segments" role="tablist" style={{ '--segment-count': 4, '--segment-index': 0 }}>
              <span className="bot-segment-thumb" />
              {['通用', '能力', '记忆', '权限'].map((label, index) => <button key={label} type="button" role="tab" aria-selected={index === 0}>{label}</button>)}
            </div>
            <button type="button" className="ui-button bot-drawer-close" aria-label="关闭">×</button>
          </div>
        </div>
        <div className="bot-detail-content" />
      </div>
    </aside>
  </div>} />;
}

function ReplyDrawer() {
  return <Shell drawer={<div className="bot-drawer-dock-frame is-open">
    <aside className="bot-drawer-dock is-open" aria-label="回复详情">
      <div className="bot-drawer-body">
        <div className="bot-drawer-chrome">
          <header className="bot-drawer-head">
            <p>回复详情</p>
            <button type="button" className="ui-button bot-drawer-close" aria-label="关闭">×</button>
          </header>
        </div>
        <div className="bot-detail-content">
          <header className="bot-trace-header"><strong>Peer</strong></header>
        </div>
      </div>
    </aside>
  </div>} />;
}

function WorkPanel() {
  return <Shell>
    <div className="bot-main-body bot-work-layout" data-work-panel-open="true" data-work-panel-wide="true">
      <div className="bot-work-primary" />
      <aside className="bot-work-panel" data-motion-open="true" data-work-panel-wide="true" aria-label="工作现场">
        <header className="bot-work-panel-head">
          <div className="bot-work-panel-heading"><h2>工作现场</h2></div>
          <div className="bot-work-panel-head-actions">
            <button type="button">历史</button>
            <button type="button" className="matter-icon-button" aria-label="关闭">×</button>
          </div>
        </header>
      </aside>
    </div>
  </Shell>;
}

function ResourceTabs() {
  return <div className="bot-resource-layout" data-resource-open="true">
    <div className="bot-resource-primary"><Shell /></div>
    <div className="bot-resource-pane">
      <section className="resource-workspace" style={{ width: 440 }}>
        <header className="resource-workspace-header">
          <div className="resource-tab-strip"><div className="resource-tabs">
            <button type="button" className="resource-tab resource-tab--active">README.md</button>
            <button type="button" className="resource-tab">浏览器</button>
          </div></div>
          <span className="resource-workspace-divider" />
          <div className="resource-workspace-controls">
            <button type="button" className="ui-button" aria-label="收起工作区">×</button>
          </div>
        </header>
        <header className="resource-document-header"><span className="resource-document-name">README.md</span></header>
      </section>
    </div>
  </div>;
}

function GroupMatter() {
  return <div className="bot-shell">
    <aside className="bot-column" aria-label="机器人" />
    <section className="bot-main">
      <div className="ws-thread">
        <header className="ws-group-top">
          <div className="ws-group-heading"><b>发布小组</b><button type="button">3 位成员</button></div>
          <button type="button">编辑群聊</button>
        </header>
      </div>
    </section>
    <aside className="ws-matter">
      <header className="ws-actions matter-ledger-bar"><nav><span>任务书 #12</span></nav></header>
    </aside>
  </div>;
}

function CollapsedReply() {
  return <div className="bot-resource-layout" data-resource-open="true">
    <div className="bot-resource-primary"><Shell collapsed /></div>
    <div className="bot-resource-pane">
      <section className="resource-workspace" style={{ width: 440 }}>
        <header className="resource-workspace-header">
          <div className="resource-detail-heading"><span>回复详情</span></div>
          <span className="resource-workspace-divider" />
          <div className="resource-workspace-controls">
            <button type="button" className="ui-button" aria-label="收起工作区">×</button>
          </div>
        </header>
      </section>
    </div>
  </div>;
}

function CollapsedSettings() {
  return <Shell collapsed drawer={<div className="bot-drawer-dock-frame is-open">
    <div className="bot-drawer-resizer" />
    <aside className="bot-drawer-dock is-open" aria-label="机器人设置">
      <div className="bot-drawer-body">
        <div className="bot-drawer-chrome bot-drawer-chrome--bar">
          <div className="bot-drawer-bar">
            <div className="bot-drawer-tabs bot-drawer-segments" role="tablist" style={{ '--segment-count': 4, '--segment-index': 0 }}>
              <span className="bot-segment-thumb" />
              {['通用', '能力', '记忆', '权限'].map((label, index) => <button key={label} type="button" role="tab" aria-selected={index === 0}>{label}</button>)}
            </div>
            <button type="button" className="ui-button bot-drawer-close" aria-label="关闭">×</button>
          </div>
        </div>
        <div className="bot-detail-content" />
      </div>
    </aside>
  </div>} />;
}

const views = { reply: ReplyResource, settings: SettingsDrawer, 'reply-drawer': ReplyDrawer, work: WorkPanel, resource: ResourceTabs, group: GroupMatter, 'collapsed-reply': CollapsedReply, 'collapsed-settings': CollapsedSettings };

function Fixture() {
  const params = new URLSearchParams(location.search);
  const root = document.documentElement;
  root.dataset.theme = params.get('theme') === 'dark' ? 'dark' : 'light';
  root.dataset.vibrancy = 'true';
  root.dataset.os = 'darwin';
  root.style.height = '100%';
  document.body.style.margin = '0';
  document.body.style.height = '100%';
  const host = document.getElementById('root');
  if (host) host.style.height = '100%';
  const View = views[params.get('view')] ?? ReplyResource;
  return <View />;
}
createRoot(document.getElementById('root')).render(<Fixture />);
`;

function align(name, left, right) {
  assert.ok(left && right, `${name} headers must exist`);
  assert.ok(Math.abs(left.top - right.top) <= 0.5, `${name} top Δ ${left.top - right.top}`);
  assert.ok(Math.abs(left.bottom - right.bottom) <= 0.5, `${name} bottom Δ ${left.bottom - right.bottom}`);
  assert.ok(Math.abs(left.height - right.height) <= 0.5, `${name} height Δ ${left.height - right.height}`);
  assert.ok(Math.abs(left.height - 48) <= 0.5, `${name} height ${left.height}`);
}

test('shell card headers align at 48px in hidden Electron', { timeout: 240_000 }, async t => {
  delete process.env.CI;
  process.env.PEER_ELECTRON_SHOW_WINDOW = '0';
  const pageErrors = [];
  const consoleErrors = [];
  const { page, open } = await openCraftFixture(t, fixture, installApi, { width: 1440, height: 900 });
  page.on('pageerror', error => pageErrors.push(error.message));
  page.on('console', message => { if (message.type() === 'error') consoleErrors.push(message.text()); });
  await mkdir(outputDir, { recursive: true });

  const measure = (left, right) => page.evaluate(({ left, right }) => {
    const box = selector => {
      const node = document.querySelector(selector);
      if (!node) return null;
      const rect = node.getBoundingClientRect();
      return { top: rect.top, bottom: rect.bottom, height: rect.height };
    };
    return { left: box(left), right: box(right) };
  }, { left, right });
  const settle = () => page.evaluate(() => Promise.all(
    document.getAnimations().map(animation => animation.finished.catch(() => undefined)),
  ).then(() => new Promise(resolve => {
    requestAnimationFrame(() => requestAnimationFrame(resolve));
  })));
  const shot = async name => {
    const file = path.join(outputDir, name);
    await page.screenshot({ path: file, animations: 'disabled' });
    return file;
  };
  const record = async (id, theme, file, left, right) => {
    await open(id, theme);
    await settle();
    const boxes = await measure(left, right);
    const screenshot = await shot(file);
    return { id, theme, file: screenshot, ...boxes,
      topDelta: boxes.left && boxes.right ? boxes.left.top - boxes.right.top : null,
      bottomDelta: boxes.left && boxes.right ? boxes.left.bottom - boxes.right.bottom : null,
      heightDelta: boxes.left && boxes.right ? boxes.left.height - boxes.right.height : null };
  };

  const readBoxes = selectors => page.evaluate(selectors => {
    const read = selector => {
      const node = document.querySelector(selector);
      if (!node) return null;
      const rect = node.getBoundingClientRect();
      return { top: rect.top, right: rect.right, bottom: rect.bottom, left: rect.left, height: rect.height, width: rect.width };
    };
    return Object.fromEntries(Object.entries(selectors).map(([key, selector]) => [key, read(selector)]));
  }, selectors);

  const rows = [
    await record('reply', 'light', '01-main-vs-reply-details-paper.png', '.bot-main-head', '.resource-workspace-header'),
    await record('reply', 'dark', '02-main-vs-reply-details-obsidian.png', '.bot-main-head', '.resource-workspace-header'),
    await record('settings', 'light', '03-main-vs-bot-settings-paper.png', '.bot-main-head', '.bot-drawer-chrome'),
  ];
  const workRow = await record('work', 'dark', '04-main-vs-work-panel-obsidian.png', '.bot-main-head', '.bot-work-panel-head');
  const workVisibility = await readBoxes({
    layout: '.bot-work-layout',
    head: '.bot-work-panel-head',
    main: '.bot-main-head',
    title: '.bot-work-panel-head h2',
  });
  rows.push(
    workRow,
    await record('resource', 'light', '05-main-vs-resource-workbench-paper.png', '.bot-main-head', '.resource-workspace-header'),
  );
  const extras = [
    await record('reply-drawer', 'light', '06-main-vs-reply-drawer-paper.png', '.bot-main-head', '.bot-drawer-chrome'),
  ];
  const groupRow = await record('group', 'light', '07-group-vs-matter-paper.png', '.ws-group-top', '.ws-matter > header');
  const groupCards = await readBoxes({ main: '.bot-main', matter: '.ws-matter' });
  extras.push(groupRow);
  const collapsed = [
    await record('collapsed-reply', 'light', '08-collapsed-main-vs-reply-paper.png', '.bot-main-head', '.resource-workspace-header'),
  ];
  const collapsedReplyCards = await readBoxes({ main: '.bot-main', card: '.resource-workspace' });
  const collapsedSettings = await record('collapsed-settings', 'light', '08-collapsed-main-vs-settings-paper.png', '.bot-main-head', '.bot-drawer-chrome');
  const collapsedSettingsCards = await readBoxes({ main: '.bot-main', card: '.bot-drawer-dock' });
  collapsed.push(collapsedSettings);
  await open('resource', 'light');
  const documentHeader = await page.evaluate(() => {
    const node = document.querySelector('.resource-document-header');
    return node ? node.getBoundingClientRect().height : null;
  });
  const report = { rows, extras, collapsed, workVisibility, groupCards, collapsedReplyCards, collapsedSettingsCards, documentHeader, pageErrors, consoleErrors };
  await writeFile(path.join(outputDir, 'measurements.json'), JSON.stringify(report, null, 2));

  assert.deepEqual(pageErrors, []);
  assert.deepEqual(consoleErrors, []);
  for (const row of [...rows, ...extras, ...collapsed]) {
    if (row.id === 'work') continue;
    align(`${row.file}`, row.left, row.right);
  }
  assert.ok(workVisibility.head && workVisibility.main && workVisibility.layout && workVisibility.title, 'work panel header must exist');
  assert.ok(Math.abs(workVisibility.head.height - 48) <= 0.5, `work head ${workVisibility.head.height}`);
  assert.ok(Math.abs(workVisibility.head.height - workVisibility.main.height) <= 0.5, 'work head height must match the main head');
  assert.ok(workVisibility.head.top >= workVisibility.layout.top - 0.5, 'work head is clipped above its layout');
  assert.ok(workVisibility.title.height > 0, '工作现场 title is clipped');
  for (const edge of ['top', 'right', 'bottom', 'left']) {
    const titleEdge = workVisibility.title[edge];
    const layoutStart = edge === 'right' || edge === 'bottom' ? workVisibility.layout[edge] + 0.5 : workVisibility.layout[edge] - 0.5;
    if (edge === 'right' || edge === 'bottom') assert.ok(titleEdge <= layoutStart, `title ${edge} escapes the layout`);
    else assert.ok(titleEdge >= layoutStart, `title ${edge} escapes the layout`);
  }
  const groupGap = groupCards.matter.left - groupCards.main.right;
  assert.ok(Math.abs(groupCards.main.bottom - groupCards.matter.bottom) <= 0.5, `matter bottom Δ ${groupCards.main.bottom - groupCards.matter.bottom}`);
  assert.ok(Math.abs(groupCards.main.top - groupCards.matter.top) <= 0.5, `matter top Δ ${groupCards.main.top - groupCards.matter.top}`);
  assert.ok(Math.abs(groupGap - 10) <= 0.5, `matter glass gap ${groupGap}`);
  for (const [name, cards] of [['collapsed reply', collapsedReplyCards], ['collapsed settings', collapsedSettingsCards]]) {
    assert.ok(Math.abs(cards.main.top - cards.card.top) <= 0.5, `${name} card top Δ ${cards.main.top - cards.card.top}`);
    assert.ok(Math.abs(cards.main.bottom - cards.card.bottom) <= 0.5, `${name} card bottom Δ ${cards.main.bottom - cards.card.bottom}`);
  }
  assert.ok(documentHeader !== null && Math.abs(documentHeader - 48) <= 0.5, `document header ${documentHeader}`);
});
