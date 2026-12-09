import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import path from 'node:path';
import test from 'node:test';
import { openCraftFixture } from './craft-electron-fixture.mjs';

const output = '/Users/yinliang/.gemini/antigravity-cli/brain/71d2dce5-5321-4860-b86b-b7cf7bbdfbf8/scratch/item-282-global-peer-multi-engine';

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
import { BotComposer } from './renderer/src/project-agent/conversation/BotComposer.tsx';
import { UnifiedRuntimeModelCapsule } from './renderer/src/project-agent/conversation/UnifiedRuntimeModelCapsule.tsx';
import './renderer/src/styles.css';
import './renderer/src/project-agent/styles/bot-list.css';
import './renderer/src/project-agent/styles/bot-conversation.css';
import './renderer/src/project-agent/styles/bot-work-panel.css';
import './renderer/src/project-agent/styles/bot-model-controls.css';

const params = new URLSearchParams(location.search);
document.documentElement.dataset.theme = params.get('theme') || 'light';
document.documentElement.lang = 'zh-CN';
document.body.style.margin = '0';
document.body.style.height = '100%';
const i18n = createI18n('zh-CN');
const engines = [
  {
    id: 'peer-builtin', manifestId: 'peer', name: 'Peer Core', subtitle: '内置协议',
    kind: 'peer', ready: true, selectable: true, modelCount: 1,
    models: [{ id: 'inherit', label: '跟随全局' }], searchText: 'peer core',
  },
  {
    id: 'codex-default', manifestId: 'codex', name: 'Codex', subtitle: 'stdio · v1',
    kind: 'codex', ready: true, selectable: true, modelCount: 1,
    models: [{ id: ':runtime-default', label: '引擎默认模型', defaultModel: true }], searchText: 'codex',
  },
  {
    id: 'claude-code-default', manifestId: 'claude-code', name: 'Claude Code',
    subtitle: 'stdio · 此引擎不支持 MCP，仅可对话与读写沙箱文件',
    kind: 'claude_code', ready: true, selectable: true, modelCount: 1,
    models: [{ id: ':runtime-default', label: '引擎默认模型', defaultModel: true }], searchText: 'claude',
  },
];
const groups = [{ id: 'runtime', label: 'Claude Code', models: [{ id: ':runtime-default', label: '引擎默认模型' }] }];
function Fixture() {
  return <div className="bot-shell" data-bot-shell="open">
    <aside className="bot-column" />
    <main className="bot-main">
      <div className="bot-main-body bot-work-layout" data-work-panel-open="true">
        <div className="bot-work-primary">
          <div className="bot-convo">
            <div className="bot-thread" />
            <BotComposer i18n={i18n} botName="Peer" ready
              draft={{ text: '', quote: null, attachments: [] }} quote=""
              onDraftChange={() => {}} onQuoteRemove={() => {}} onSend={() => {}}
              modelControls={<div className="bot-model-toolbar"><UnifiedRuntimeModelCapsule
                engines={engines} currentEngineId="claude-code-default" modelGroups={groups}
                selectedModelId=":runtime-default" modelLabel="引擎默认模型" externalDefault
                engineName="Claude Code" kind="claude_code" effort="default" effortLevels={['default']}
                locked history={false} allowHandoff selectionEnabled zh
                onCommit={() => undefined} /></div>} />
          </div>
        </div>
      </div>
    </main>
  </div>;
}
createRoot(document.getElementById('root')).render(<Fixture />);
`;

function readMain() {
  const pop = document.querySelector('.unified-runtime-pop[data-view="main"]');
  const text = pop ? pop.innerText : '';
  const switchLabel = [...document.querySelectorAll('button')].map(node => node.innerText).find(label => label.includes('切换（')) ?? '';
  return {
    view: pop ? pop.getAttribute('data-view') : null,
    switchLabel,
    hasHandoffAction: text.includes('交接上下文到其他引擎'),
    hasBlankAction: text.includes('使用其他引擎新开空白对话'),
    hasMcpHint: text.includes('此引擎不支持 MCP'),
    locked: text.includes('本对话已绑定'),
  };
}

function readDirectory() {
  const pane = document.querySelector('.unified-runtime-pane-engines');
  const text = pane ? pane.innerText : '';
  const names = [...pane.querySelectorAll('[role="option"]')].map(node => node.innerText);
  return {
    engineCount: names.length,
    names,
    hasPeer: text.includes('Peer Core'),
    hasCodex: text.includes('Codex'),
    hasClaude: text.includes('Claude Code'),
    hasMcpHint: text.includes('此引擎不支持 MCP'),
  };
}

test('hidden unfocused Electron captures global Peer engine equality', { timeout: 180_000 }, async t => {
  process.env.PEER_ELECTRON_SHOW_WINDOW = '0';
  await mkdir(output, { recursive: true });
  const { app, page, open } = await openCraftFixture(t, fixture, installFixtureApi, { width: 1100, height: 780 });
  const pageErrors = [];
  const consoleErrors = [];
  page.on('pageerror', error => pageErrors.push(error.message));
  page.on('console', message => {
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
      await Promise.all(document.getAnimations().map(animation => {
        const iterations = animation.effect?.getComputedTiming?.().iterations;
        if (iterations === Infinity) return Promise.resolve();
        return animation.finished.catch(() => undefined);
      }));
      await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    });
  };
  const openMain = async theme => {
    await open('main', theme);
    await page.locator('.unified-runtime-trigger').click();
    await page.locator('.unified-runtime-pop[data-view="main"]').waitFor();
    await page.waitForFunction(() => Number(getComputedStyle(document.querySelector('.unified-runtime-pop')).opacity) > 0.98);
    await settle();
    await page.mouse.move(8, 8);
    assert.deepEqual(await blur(), { visible: false, focused: false });
    return page.evaluate(readMain);
  };

  const paper = await openMain('light');
  await page.screenshot({ path: path.join(output, '01-global-peer-capsule-paper.png') });
  const obsidian = await openMain('dark');
  await page.screenshot({ path: path.join(output, '02-global-peer-capsule-obsidian.png') });
  await page.getByRole('button', { name: /切换（/ }).click();
  await page.getByRole('button', { name: '选择执行引擎', exact: true }).waitFor();
  await settle();
  await blur();
  const directory = await page.evaluate(readDirectory);
  await page.screenshot({ path: path.join(output, '03-global-peer-engine-dir-obsidian.png') });

  const dom = { paper, obsidian, directory, pageErrors, consoleErrors };
  await writeFile(path.join(output, 'dom.json'), JSON.stringify(dom, null, 2));
  assert.equal(paper.hasHandoffAction, true);
  assert.equal(paper.hasBlankAction, true);
  assert.match(paper.switchLabel, /切换（[2-9]\d*）/);
  assert.equal(obsidian.hasHandoffAction, true);
  assert.equal(obsidian.hasBlankAction, true);
  assert.ok(directory.engineCount >= 2, JSON.stringify(directory));
  assert.equal(directory.hasPeer, true);
  assert.equal(directory.hasCodex, true);
  assert.equal(directory.hasClaude, true);
  assert.deepEqual(pageErrors, []);
  assert.deepEqual(consoleErrors, []);
});
