import assert from 'node:assert/strict';
import { mkdir } from 'node:fs/promises';
import path from 'node:path';
import test from 'node:test';
import { openCraftFixture } from './craft-electron-fixture.mjs';

const output = '/Users/yinliang/.gemini/antigravity-cli/brain/71d2dce5-5321-4860-b86b-b7cf7bbdfbf8/scratch/item-262-unified-capsule';
const directoryOutput = path.resolve(output, '..', 'item-277-capsule-dir-spacing');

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
const lockedMain = shot === 'locked';
const singleEngine = shot === 'engines-single';
localStorage.setItem('peer.unified-runtime.recent-engines', JSON.stringify(singleEngine ? ['engine-00'] : ['engine-03', 'engine-02', 'engine-04']));
const engines = Array.from({ length: singleEngine ? 1 : 28 }, (_, index) => {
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
const groups = lockedMain
  ? [{ id: 'minimax', label: 'MiniMax', models: [
      { id: 'm4', label: 'MiniMax M4' },
      ...Array.from({ length: 12 }, (_, index) => ({ id: 'mm-' + index, label: 'MiniMax 候选 ' + (index + 1) })),
    ] }]
  : [
      { id: 'openai', label: 'OpenAI', models: [{ id: 'gpt-a', label: 'RC Bot model A' }, { id: 'gpt-b', label: 'RC Bot model B' }] },
      { id: 'defaults', label: '默认与档位', models: [{ id: 'inherit', label: '跟随全局' }] },
    ];
function Fixture() {
  const locked = shot === 'engines' || lockedMain;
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
                selectedModelId={lockedMain ? 'm4' : 'gpt-a'} modelLabel={lockedMain ? 'MiniMax M4' : 'RC Bot model A'} externalDefault={false}
                engineName={lockedMain ? 'MiniMax' : 'Peer Core'} kind="peer" effort={lockedMain ? 'max' : 'default'}
                effortLevels={lockedMain ? ['low', 'medium', 'high', 'xhigh', 'max'] : ['low', 'default', 'high', 'xhigh']}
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

function measureEngineDirectory(pane) {
  const back = pane.querySelector('.unified-runtime-back');
  const segment = pane.querySelector('.unified-runtime-seg');
  const search = pane.querySelector('.unified-runtime-dir-search');
  const list = pane.querySelector('.unified-runtime-scroll');
  const headings = [...list.querySelectorAll('.unified-runtime-heading')];
  const listRect = list.getBoundingClientRect();
  const searchRect = search.getBoundingClientRect();
  const segmentRect = segment.getBoundingClientRect();
  const canvas = document.createElement('canvas');
  canvas.width = canvas.height = 1;
  const ctx = canvas.getContext('2d', { willReadFrequently: true });
  const luminance = () => [...ctx.getImageData(0, 0, 1, 1).data].slice(0, 3)
    .map(channel => channel / 255)
    .map(channel => channel <= 0.04045 ? channel / 12.92 : ((channel + 0.055) / 1.055) ** 2.4)
    .reduce((sum, channel, index) => sum + channel * [0.2126, 0.7152, 0.0722][index], 0);
  const paint = color => {
    ctx.fillStyle = color;
    ctx.fillRect(0, 0, 1, 1);
  };
  const contrast = heading => {
    const layers = [];
    for (let node = heading; node; node = node.parentElement) {
      layers.push(getComputedStyle(node).backgroundColor);
    }
    paint('white');
    layers.reverse().forEach(paint);
    const background = luminance();
    paint(getComputedStyle(heading).color);
    const text = luminance();
    return (Math.max(text, background) + 0.05) / (Math.min(text, background) + 0.05);
  };
  return {
    backToSegment: segmentRect.top - back.getBoundingClientRect().bottom,
    segmentToSearch: searchRect.top - segmentRect.bottom,
    searchToHeading: headings.length ? headings[0].getBoundingClientRect().top - searchRect.bottom : null,
    headings: headings.map(heading => {
      const rect = heading.getBoundingClientRect();
      return {
        label: heading.textContent,
        contrast: contrast(heading),
        fullyVisible: rect.top >= listRect.top && rect.bottom <= listRect.bottom,
      };
    }),
    engineCount: list.querySelectorAll('[role="option"]').length,
  };
}

test('hidden unfocused Electron captures the unified capsule in both themes', { timeout: 240_000 }, async t => {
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
      await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    });
  };

  await mkdir(directoryOutput, { recursive: true });
  const captureDirectory = async (view, theme, fileName) => {
    await open(view, theme);
    await page.locator('.unified-runtime-trigger').click();
    await page.getByRole('button', { name: /切换（/ }).click();
    await page.getByRole('button', { name: '选择执行引擎', exact: true }).waitFor();
    await settle();
    await page.locator('.unified-runtime-stage').evaluate(async stage => {
      const animations = stage.getAnimations({ subtree: true });
      await Promise.all(animations.map(animation => animation.finished.catch(() => {})));
    });
    await page.mouse.move(8, 8);
    assert.deepEqual(await blur(), { visible: false, focused: false });
    const pane = page.locator('.unified-runtime-pane-engines');
    const probe = await pane.evaluate(measureEngineDirectory);
    console.log(fileName + ' ' + JSON.stringify(probe));
    await page.screenshot({ path: path.join(directoryOutput, fileName) });
    return probe;
  };

  await t.test('the sole recent engine does not leave an empty All engines heading', async () => {
    const probe = await captureDirectory('engines-single', 'dark', '03-engine-dir-single-obsidian.png');
    assert.equal(probe.engineCount, 1);
    assert.deepEqual(probe.headings.map(heading => heading.label), ['最近使用']);
  });

  for (const [theme, fileName] of [['dark', '01-engine-dir-obsidian.png'], ['light', '02-engine-dir-paper.png']]) {
    await t.test(`${theme} engine directory separates the controls and keeps headings legible`, async () => {
      const probe = await captureDirectory('engines', theme, fileName);
      const detail = JSON.stringify(probe);
      assert.ok(probe.segmentToSearch >= 7.5 && probe.segmentToSearch <= 10, detail);
      assert.ok(probe.backToSegment >= 5.5, detail);
      assert.ok(probe.searchToHeading >= 4, detail);
      assert.deepEqual(probe.headings.map(heading => heading.label), ['最近使用', '全部执行引擎']);
      for (const heading of probe.headings) {
        assert.ok(heading.contrast >= 4.5, detail);
        assert.equal(heading.fullyVisible, true, detail);
      }
    });
  }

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

  const lockedOutput = '/Users/yinliang/.gemini/antigravity-cli/brain/71d2dce5-5321-4860-b86b-b7cf7bbdfbf8/scratch/item-270-capsule-locked-polish';
  await mkdir(lockedOutput, { recursive: true });
  const probeLocked = async (themeName, fileName) => {
    await open('locked', themeName);
    await page.locator('.unified-runtime-trigger').click();
    await page.locator('.unified-runtime-pop[data-surface-state="open"][data-view="main"]').waitFor();
    await page.getByRole('option', { name: /交接上下文到其他引擎/ }).waitFor();
    await page.waitForFunction(() => Number(getComputedStyle(document.querySelector('.unified-runtime-pop')).opacity) > 0.98);
    await page.waitForTimeout(280);
    await settle();
    await page.mouse.move(8, 8);
    const state = await blur();
    const probe = await page.evaluate(() => {
      const glyph = /[▾▸‹›×✓↑🔒→↔>]|[\u{1F300}-\u{1FAFF}]/u;
      const pop = document.querySelector('.unified-runtime-pop[data-surface-state="open"]');
      const scroll = document.querySelector('.unified-runtime-pane-main .unified-runtime-scroll');
      const effort = document.querySelector('.unified-runtime-effort');
      const actions = [...document.querySelectorAll('.unified-runtime-pane-main .unified-runtime-action')];
      const link = document.querySelector('.unified-runtime-pane-main .unified-runtime-link');
      const popBox = pop.getBoundingClientRect();
      const linkBox = link.getBoundingClientRect();
      const scrollStyle = getComputedStyle(scroll);
      const linkStyle = getComputedStyle(link);
      const rows = actions.map(action => {
        const label = action.querySelector('.pa-dropdown-item-label');
        const hint = action.querySelector('.pa-dropdown-item-hint');
        const labelBox = label.getBoundingClientRect();
        const hintBox = hint ? hint.getBoundingClientRect() : null;
        const style = getComputedStyle(action);
        const texts = [];
        const walker = document.createTreeWalker(action, NodeFilter.SHOW_TEXT);
        let textNode;
        while ((textNode = walker.nextNode())) {
          const value = (textNode.textContent || '').trim();
          if (value) texts.push(value);
        }
        return {
          fontSize: getComputedStyle(label).fontSize,
          hintDelta: hintBox ? Math.abs((labelBox.top + labelBox.height / 2) - (hintBox.top + hintBox.height / 2)) : null,
          borderTopWidth: style.borderTopWidth,
          backgroundColor: style.backgroundColor,
          boxShadow: style.boxShadow,
          svg: action.querySelectorAll('svg').length,
          glyphs: texts.filter(value => glyph.test(value)),
        };
      });
      return {
        locked: document.querySelector('.unified-runtime-anchor')?.classList.contains('bot-locked-runtime') === true,
        labels: actions.map(action => action.querySelector('.pa-dropdown-item-label').textContent),
        link: (link.textContent || '').replace(/\s+/g, ' ').trim(),
        effort: [...document.querySelectorAll('.unified-runtime-effort button')].map(button => button.textContent),
        models: document.querySelectorAll('.unified-runtime-model').length,
        scrollable: scroll.scrollHeight > scroll.clientHeight + 1,
        scrollOverflowY: scrollStyle.overflowY,
        scrollPosition: scrollStyle.position,
        scrollPaddingBottom: scrollStyle.paddingBottom,
        effortGap: effort.getBoundingClientRect().top - scroll.getBoundingClientRect().bottom,
        rows,
        linkBorderTopWidth: linkStyle.borderTopWidth,
        linkBackground: linkStyle.backgroundColor,
        linkBoxShadow: linkStyle.boxShadow,
        linkFits: linkBox.top >= popBox.top - 1 && linkBox.bottom <= popBox.bottom + 1 && linkBox.bottom <= window.innerHeight + 1,
        pop: { height: popBox.height, scrollHeight: pop.scrollHeight, clientHeight: pop.clientHeight, top: popBox.top, bottom: popBox.bottom },
      };
    });
    console.log(themeName + ' locked capsule ' + JSON.stringify(probe));
    assert.deepEqual(state, { visible: false, focused: false });
    assert.equal(probe.locked, true, JSON.stringify(probe));
    assert.ok(probe.models >= 8, JSON.stringify(probe));
    assert.equal(probe.scrollable, true, JSON.stringify(probe));
    assert.equal(probe.scrollOverflowY, 'auto', JSON.stringify(probe));
    assert.equal(probe.scrollPosition, 'relative', JSON.stringify(probe));
    assert.equal(probe.effort.length, 5, JSON.stringify(probe.effort));
    assert.ok(probe.effortGap >= 4, JSON.stringify(probe));
    assert.deepEqual(probe.labels, ['交接上下文到其他引擎…', '使用其他引擎新开空白对话…']);
    assert.match(probe.link, /管理执行引擎与模型/);
    assert.equal(probe.rows.length, 2);
    for (const row of probe.rows) {
      assert.ok(row.fontSize === '12.5px' || parseFloat(row.fontSize) <= 13, JSON.stringify(row));
      assert.ok(row.hintDelta !== null && row.hintDelta <= 1, JSON.stringify(row));
      assert.equal(row.borderTopWidth, '0px', JSON.stringify(row));
      assert.equal(row.backgroundColor, 'rgba(0, 0, 0, 0)', JSON.stringify(row));
      assert.equal(row.boxShadow, 'none', JSON.stringify(row));
      assert.ok(row.svg >= 1, JSON.stringify(row));
      assert.deepEqual(row.glyphs, [], JSON.stringify(row));
    }
    assert.equal(probe.linkBorderTopWidth, '0px', JSON.stringify(probe));
    assert.equal(probe.linkBackground, 'rgba(0, 0, 0, 0)', JSON.stringify(probe));
    assert.equal(probe.linkBoxShadow, 'none', JSON.stringify(probe));
    assert.equal(probe.linkFits, true, JSON.stringify(probe.pop));
    await page.screenshot({ path: path.join(lockedOutput, fileName) });
    return probe;
  };
  await probeLocked('light', '01-locked-popover-paper.png');
  await probeLocked('dark', '02-locked-popover-obsidian.png');
  assert.deepEqual(pageErrors, []);
  assert.deepEqual(consoleErrors, []);
  console.log(JSON.stringify({ pageErrors, consoleErrors }));
});
