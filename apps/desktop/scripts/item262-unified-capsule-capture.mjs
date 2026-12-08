import assert from 'node:assert/strict';
import { mkdir } from 'node:fs/promises';
import path from 'node:path';
import test from 'node:test';
import { openCraftFixture } from './craft-electron-fixture.mjs';

const output = '/Users/yinliang/.gemini/antigravity-cli/brain/71d2dce5-5321-4860-b86b-b7cf7bbdfbf8/scratch/item-262-unified-capsule';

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
const shot = params.get('view') || 'closed';
localStorage.setItem('peer.unified-runtime.recent-engines', JSON.stringify(['engine-03', 'engine-02', 'engine-04']));
const engines = Array.from({ length: 28 }, (_, index) => {
  const id = String(index).padStart(2, '0');
  const ready = index === 0 || index % 5 !== 0;
  return {
    id: index === 0 ? 'engine-00' : 'engine-' + id,
    name: index === 0 ? 'Peer Core' : '实例 ' + id,
    subtitle: index === 0 ? '内置协议' : ready ? 'ACP · stdio · v1.' + index : '尚未检测',
    kind: index === 0 ? 'peer' : 'acp',
    ready,
    selectable: ready,
    modelCount: 2,
    models: [
      { id: ':runtime-default', label: '引擎默认模型', defaultModel: true },
      { id: 'gpt-' + id, label: 'gpt-' + id },
    ],
    searchText: 'alias-' + id + ' openai',
  };
});
const groups = [
  { id: 'openai', label: 'OpenAI', models: [{ id: 'gpt-a', label: 'RC Bot model A' }, { id: 'gpt-b', label: 'RC Bot model B' }] },
  { id: 'defaults', label: '默认与档位', models: [{ id: 'inherit', label: '跟随全局' }] },
];
function Fixture() {
  const locked = shot === 'engines';
  return <div className="bot-shell" data-bot-shell="open">
    <aside className="bot-column" />
    <main className="bot-main">
      <div className="bot-main-body bot-work-layout" data-work-panel-open="true" data-work-panel-wide="true">
        <div className="bot-work-primary">
          <div className="bot-convo">
            <div className="bot-thread" />
            <BotComposer i18n={i18n} botName="Peer" ready
              draft={{ text: '', quote: null, attachments: [] }} quote=""
              onDraftChange={() => {}} onQuoteRemove={() => {}} onSend={() => {}}
              modelControls={<div className="bot-model-toolbar"><UnifiedRuntimeModelCapsule
                engines={engines} currentEngineId="engine-00" modelGroups={groups}
                selectedModelId="gpt-a" modelLabel="RC Bot model A" externalDefault={false}
                engineName="Peer Core" kind="peer" effort="default"
                effortLevels={['low', 'default', 'high', 'xhigh']}
                onEffortChange={() => undefined}
                locked={locked} history={false} allowHandoff={locked} globalBot={false}
                selectionEnabled zh onCommit={() => undefined} /></div>} />
          </div>
        </div>
        <aside className="bot-work-panel" data-motion-open="true" />
      </div>
    </main>
  </div>;
}
createRoot(document.getElementById('root')).render(<Fixture />);
`;

function measure(mode) {
  const glyph = /[▾▸‹›×✓↑🔒→↔]|[\u{1F300}-\u{1FAFF}]/u;
  const found = [];
  const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
  let text;
  while ((text = walker.nextNode())) {
    const value = text.textContent || '';
    if (glyph.test(value)) found.push(value.trim());
  }
  const trigger = document.querySelector('.unified-runtime-trigger');
  const composer = document.querySelector('.bot-composer');
  const triggerBox = trigger.getBoundingClientRect();
  const composerBox = composer.getBoundingClientRect();
  const send = document.querySelector('.bot-composer button[type="submit"]').getBoundingClientRect();
  const chevron = trigger.querySelector('.unified-runtime-chevron');
  const chevronBox = chevron ? chevron.getBoundingClientRect() : null;
  const name = document.querySelector('.unified-runtime-engine-name');
  const hint = document.querySelector('.unified-runtime-engine .pa-dropdown-item-hint');
  const pop = document.querySelector('.unified-runtime-pop[data-surface-state="open"]');
  const popBox = pop ? pop.getBoundingClientRect() : null;
  const duration = (selector) => {
    const node = document.querySelector(selector);
    if (!node) return 0;
    return Math.max(...getComputedStyle(node).transitionDuration.split(',').map(part => {
      const amount = parseFloat(part);
      return part.includes('ms') ? amount : amount * 1000;
    }));
  };
  return {
    glyphs: found,
    triggers: document.querySelectorAll('.unified-runtime-trigger').length,
    oldControls: document.querySelectorAll('.bot-composer-runtime-picker, .bot-model-picker').length,
    height: triggerBox.height,
    nowrap: getComputedStyle(trigger).whiteSpace,
    singleLine: trigger.scrollHeight <= trigger.clientHeight + 1,
    composerWidth: composerBox.width,
    inside: triggerBox.left >= composerBox.left - 1 && triggerBox.right <= send.left + 1 && triggerBox.bottom <= composerBox.bottom + 1,
    gap: send.left - triggerBox.right,
    triggerWidth: triggerBox.width,
    chevronInside: Boolean(chevronBox && chevronBox.width >= 11 && chevronBox.height >= 11
      && chevronBox.top >= triggerBox.top - 1 && chevronBox.bottom <= triggerBox.bottom + 1
      && chevronBox.right <= triggerBox.right + 1),
    hintAligned: name && hint ? Math.abs(name.getBoundingClientRect().left - hint.getBoundingClientRect().left) <= 1 : null,
    motion: Math.max(duration('.unified-runtime-chevron'), duration('.unified-runtime-stage'), duration('.unified-runtime-pop')),
    pop: popBox ? {
      width: popBox.width,
      left: popBox.left,
      right: popBox.right,
      top: popBox.top,
      bottom: popBox.bottom,
      view: pop.getAttribute('data-view'),
      viewport: window.innerWidth,
    } : null,
    engines: document.querySelectorAll('.unified-runtime-pop[data-view="engines"] [role="option"]').length,
    card: Boolean(document.querySelector('.unified-runtime-collapse.is-open')),
    searchHit: Boolean(document.querySelector('.unified-runtime-hit')),
    mode,
  };
}

test('hidden unfocused Electron captures the unified capsule in both themes', { timeout: 240_000 }, async t => {
  process.env.PEER_ELECTRON_SHOW_WINDOW = '0';
  await mkdir(output, { recursive: true });
  const { app, page, open } = await openCraftFixture(t, fixture, installFixtureApi, { width: 1100, height: 780 });
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  const blur = () => app.evaluate(({ BrowserWindow }) => {
    const win = BrowserWindow.getAllWindows()[0];
    win.blur();
    return { visible: win.isVisible(), focused: win.isFocused() };
  });
  const settle = async () => {
    await page.evaluate(async () => {
      await document.fonts.ready;
      await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    });
  };

  await open('closed', 'light');
  await page.locator('.unified-runtime-trigger').waitFor();
  await settle();
  let windowState = await blur();
  let metrics = await page.evaluate(measure, 'closed');
  assert.deepEqual(windowState, { visible: false, focused: false });
  assert.deepEqual(metrics.glyphs, []);
  assert.equal(metrics.triggers, 1);
  assert.equal(metrics.oldControls, 0);
  assert.ok(metrics.height >= 29 && metrics.height <= 31, JSON.stringify(metrics));
  assert.equal(metrics.nowrap, 'nowrap');
  assert.equal(metrics.singleLine, true);
  assert.ok(metrics.composerWidth < 520, JSON.stringify(metrics));
  assert.equal(metrics.inside, true, JSON.stringify(metrics));
  assert.ok(metrics.gap >= 0 && metrics.gap <= 14, JSON.stringify(metrics));
  assert.ok(metrics.triggerWidth < 260, JSON.stringify(metrics));
  assert.equal(metrics.chevronInside, true, JSON.stringify(metrics));
  assert.ok(metrics.motion > 0, JSON.stringify(metrics));
  await page.screenshot({ path: path.join(output, '01-narrow-closed-paper.png') });

  await open('closed', 'dark');
  await page.locator('.unified-runtime-trigger').waitFor();
  await settle();
  windowState = await blur();
  metrics = await page.evaluate(measure, 'closed-dark');
  assert.deepEqual(windowState, { visible: false, focused: false });
  assert.equal(metrics.triggers, 1);
  assert.equal(metrics.oldControls, 0);
  assert.ok(metrics.height >= 29 && metrics.height <= 31, JSON.stringify(metrics));
  assert.equal(metrics.inside, true, JSON.stringify(metrics));
  await page.screenshot({ path: path.join(output, '02-narrow-closed-obsidian.png') });

  await open('main', 'light');
  await page.locator('.unified-runtime-trigger').click();
  await page.locator('.unified-runtime-pop[data-surface-state="open"][data-view="main"]').waitFor();
  await page.waitForFunction(() => Number(getComputedStyle(document.querySelector('.unified-runtime-pop')).opacity) > 0.98);
  await page.waitForTimeout(260);
  await settle();
  windowState = await blur();
  metrics = await page.evaluate(measure, 'main');
  assert.deepEqual(windowState, { visible: false, focused: false });
  assert.equal(metrics.pop.view, 'main');
  assert.ok(metrics.pop.width <= 338.5 && metrics.pop.width <= metrics.pop.viewport - 32, JSON.stringify(metrics.pop));
  assert.ok(metrics.pop.left >= -1 && metrics.pop.right <= metrics.pop.viewport + 1 && metrics.pop.top >= -1, JSON.stringify(metrics.pop));
  assert.ok(metrics.motion > 0, JSON.stringify(metrics));
  assert.equal(metrics.hintAligned, true, JSON.stringify(metrics));
  assert.equal(metrics.chevronInside, true, JSON.stringify(metrics));
  assert.deepEqual(metrics.glyphs, []);
  await page.screenshot({ path: path.join(output, '03-popover-main-paper.png') });

  await open('main', 'dark');
  await page.locator('.unified-runtime-trigger').click();
  await page.locator('.unified-runtime-pop[data-surface-state="open"]').waitFor();
  await page.waitForFunction(() => Number(getComputedStyle(document.querySelector('.unified-runtime-pop')).opacity) > 0.98);
  await page.waitForTimeout(260);
  await settle();
  await blur();
  await page.screenshot({ path: path.join(output, '04-popover-main-obsidian.png') });

  await open('engines', 'light');
  await page.locator('.unified-runtime-trigger').click();
  await page.getByRole('button', { name: /切换（/ }).click();
  await page.getByRole('button', { name: '选择执行引擎', exact: true }).waitFor();
  await page.getByRole('option', { name: /^实例 02/ }).click();
  await page.locator('.unified-runtime-collapse.is-open').waitFor();
  await page.getByRole('button', { name: '带上下文交接', exact: true }).waitFor();
  await page.waitForTimeout(400);
  const cardFit = await page.evaluate(() => {
    const inner = document.querySelector('.unified-runtime-collapse-inner');
    const card = document.querySelector('.unified-runtime-card');
    const pop = document.querySelector('.unified-runtime-pop');
    const button = [...document.querySelectorAll('button')].find(node => node.textContent === '带上下文交接');
    const popBox = pop.getBoundingClientRect();
    const buttonBox = button.getBoundingClientRect();
    return {
      inner: inner.getBoundingClientRect().height,
      card: card.getBoundingClientRect().height,
      pop: popBox.height,
      popScroll: pop.scrollHeight,
      popMax: getComputedStyle(pop).maxHeight,
      stage: document.querySelector('.unified-runtime-stage').getBoundingClientRect().height,
      buttonTop: buttonBox.top,
      buttonBottom: buttonBox.bottom,
      popBottom: popBox.bottom,
      fits: buttonBox.top >= popBox.top - 1 && buttonBox.bottom <= popBox.bottom + 1,
    };
  });
  assert.equal(cardFit.fits, true, JSON.stringify(cardFit));
  await settle();
  windowState = await blur();
  metrics = await page.evaluate(measure, 'engines');
  assert.deepEqual(windowState, { visible: false, focused: false });
  assert.ok(metrics.engines >= 25, JSON.stringify(metrics));
  assert.equal(metrics.card, true);
  assert.equal(metrics.pop.view, 'engines');
  assert.ok(metrics.pop.right <= metrics.pop.viewport + 1, JSON.stringify(metrics.pop));
  assert.deepEqual(metrics.glyphs, []);
  await page.screenshot({ path: path.join(output, '05-popover-engines-dir-paper.png') });

  await open('search', 'light');
  await page.locator('.unified-runtime-trigger').click();
  await page.getByRole('combobox', { name: '搜索执行引擎或模型' }).fill('gpt-12');
  await page.getByRole('option', { name: /gpt-12/ }).waitFor();
  await page.waitForTimeout(260);
  await settle();
  metrics = await page.evaluate(measure, 'search');
  assert.equal(metrics.searchHit, true);
  assert.deepEqual(metrics.glyphs, []);
  assert.ok(metrics.pop.right <= metrics.pop.viewport + 1, JSON.stringify(metrics.pop));
  await page.screenshot({ path: path.join(output, '06-popover-omni-search-paper.png') });
  assert.deepEqual(errors, []);
});
