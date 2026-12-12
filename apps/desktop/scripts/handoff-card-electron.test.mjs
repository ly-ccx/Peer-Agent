import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import path from 'node:path';
import test from 'node:test';
import { openCraftFixture } from './craft-electron-fixture.mjs';

const fixture = `
import React from 'react';
import { createRoot } from 'react-dom/client';
import { createI18n } from '@peer-agent/i18n';
import { CardView } from './renderer/src/project-agent/conversation/CardView.tsx';
import { readBotCards } from './renderer/src/project-agent/state/botConversationState.ts';
import './renderer/src/styles.css';
import './renderer/src/project-agent/styles/bot-conversation.css';
const params = new URLSearchParams(location.search);
document.documentElement.dataset.theme = params.get('theme') ?? 'light';
const i18n = createI18n(params.get('lang') ?? 'zh-CN');
createRoot(document.getElementById('root')).render(
  <main style={{background:'var(--paper-base)',height:'100vh',display:'grid',placeItems:'center'}}>
    <div className="bot-system bot-system-handoff" style={{width:'min(800px, 100vw - 520px)'}}>
      <CardView cards={readBotCards(window.cards)} i18n={i18n} workspaceId="fixture" onOpenWork={() => {}} />
    </div>
  </main>
);
`;

function install() {
  const conflict = new URLSearchParams(location.search).get('view') === 'conflict';
  window.actions = [];
  window.inputs = [];
  window.cards = [12, 11].map(number => {
    const sessionId = 'task-' + number;
    const questionId = 'handoff-' + number;
    const data = {
      matterNumber: number,
      title: number === 12 ? '工作面板：修复任务书行 hover 样式与关闭按钮遮挡问题' : '回复详情：无子筛选分类时隐藏孤立的「全部」筛选行',
      targetBranch: 'PeerAgent/settings-connection-strip-text-row-only',
      baseRef: 'origin/PeerAgent/rc-55-train', baseDiverged: true,
      actions: ['merge_now', 'defer'],
    };
    if (!conflict) {
      data.stoppedReason = 'target_workspace_dirty';
      data.actions = ['recheck_target', 'defer'];
      if (number === 12) data.dirtySummary = { modifiedCount: 8, untrackedCount: 3, unfinishedGitOp: null };
      else data.targetBranch += '-preserve-connection-state-across-workspace-and-configuration-changes';
    } else if (number === 12) {
      data.stoppedReason = 'merge_conflict';
      data.actions = ['resolve_conflict_in_task', 'handle_manually', 'discard_changes'];
      data.conflictFiles = ['apps/desktop/renderer/src/project-agent/conversation/BotWorkSessionRow.tsx',
        'apps/desktop/renderer/src/project-agent/styles/bot-work-panel.css',
        'crates/peer-project-agent/src/cards.rs', 'packages/i18n/src/index.ts',
        'packages/protocol/src/goal.ts', 'packages/protocol/src/task-overview.ts'];
      data.conflictFilesTotal = data.conflictFiles.length;
    }
    return { kind: 'question', cardId: 'card:question:' + sessionId + ':' + questionId,
      refs: { sessionId, questionId }, resolvedState: 'open', handoff: data, actions: [] };
  });
  window.peerAgent = {
    projectAgentSubmitInput: input => { window.inputs.push(input); throw Error('chat input'); },
    projectAgentActHandoffCard: async input => {
      window.actions.push(input);
      return new Promise(resolve => { window.finish = () => resolve({ ok: true, handled: true }); });
    },
    projectAgentReadConversation: async () => ({ ok: true, cards: window.cards }),
  };
}

function measure() {
  const rgb = color => color.match(/[\d.]+/g).map(Number);
  const lum = channels => channels.slice(0, 3).reduce((sum, value, i) => {
    const v = value / 255;
    return sum + [0.2126, 0.7152, 0.0722][i] * (v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4);
  }, 0);
  const background = element => {
    const color = rgb(getComputedStyle(element).backgroundColor);
    if (color.length === 3) return color;
    const under = element.parentElement ? background(element.parentElement) : [255, 255, 255];
    return under.map((x, i) => x * (1 - color[3]) + color[i] * color[3]);
  };
  const nodes = [...document.querySelectorAll('.bot-handoff *')];
  const ratios = nodes.filter(node => [...node.childNodes].some(n => n.nodeType === 3 && n.textContent.trim())).map(node => {
    const a = lum(rgb(getComputedStyle(node).color)), b = lum(background(node));
    return Number(((Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05)).toFixed(3));
  });
  const buttons = [...document.querySelectorAll('.bot-handoff button')];
  const focus = buttons.map(button => {
    button.focus();
    const color = rgb(getComputedStyle(button).outlineColor);
    button.blur();
    return color[2] - color[0] > 25;
  });
  const [first, second] = [...document.querySelectorAll('.bot-handoff')].map(node => node.getBoundingClientRect());
  return { width: innerWidth, cardWidth: first.width, gap: second.top - first.bottom, minContrast: Math.min(...ratios), ratios,
    minButtonHeight: Math.min(...buttons.map(button => button.getBoundingClientRect().height)),
    overflow: Math.max(document.documentElement.scrollWidth - innerWidth,
      ...nodes.filter(node => node.clientWidth && node.tagName !== 'STRONG').map(node => node.scrollWidth - node.clientWidth)),
    blueFocusRings: focus.filter(Boolean).length };
}

test('isolated handoff cards use only structured actions in both Frost themes', async t => {
  process.env.PEER_ELECTRON_SHOW_WINDOW = '0';
  const { page, app, open, capture } = await openCraftFixture(t, fixture, install, { focusable: false, useContentSize: true, width: 1440, height: 800 });
  const metrics = [];
  for (const [theme, name] of [['light', 'paper'], ['dark', 'obsidian']]) {
    for (const width of [1440, 1040]) {
      await app.evaluate(({ BrowserWindow }, width) => BrowserWindow.getAllWindows()[0].setContentSize(width, 800), width);
      for (const view of ['dirty', 'conflict', 'confirm']) {
        await open(view === 'dirty' ? 'dirty' : 'conflict', theme);
        const cards = page.locator('.bot-handoff');
        await cards.first().waitFor();
        assert.equal(await cards.count(), 2);
        if (view === 'confirm') {
          await page.locator('[data-action=discard_changes]').click();
          assert.equal(await page.evaluate(() => window.actions.length), 0);
          await page.getByText('确认放弃未合回改动？').waitFor();
        }
        if (view === 'dirty') {
          assert.equal(await page.locator('[data-action=resolve_conflict_in_task]').count(), 0);
          await page.getByText(/8 处修改、3 个未跟踪文件/).waitFor();
        } else {
          assert.equal(await page.locator('.bot-handoff-files code').count(), 5);
          await page.getByText('+1 个文件').waitFor();
        }
        const row = { theme: name, view, ...await page.evaluate(measure) };
        await capture(name + '-' + width + '-' + view + '.png');
        const action = view === 'confirm' ? 'confirm' : view === 'dirty' ? 'recheck_target' : 'resolve_conflict_in_task';
        await page.locator('[data-action=' + action + ']').first().click();
        assert.equal(await cards.first().getAttribute('aria-busy'), 'true');
        assert.equal(await cards.last().getAttribute('aria-busy'), 'false');
        const [request] = await page.evaluate(() => window.actions);
        assert.equal(request.action, view === 'confirm' ? 'discard_changes' : action);
        assert.equal(request.confirmDiscard === true, view === 'confirm');
        await page.evaluate(() => window.finish());
        Object.assign(row, await app.evaluate(({ BrowserWindow }) => {
          const win = BrowserWindow.getAllWindows()[0];
          return { windowVisible: win.isVisible(), windowFocused: win.isFocused() };
        }), await page.evaluate(() => ({ chatInputs: window.inputs.length, chatBubbles: document.querySelectorAll('.bot-user').length })));
        metrics.push(row);
        assert.equal(row.width, width);
        assert.equal(row.gap, 10);
        assert.ok(row.minButtonHeight >= 30 && row.minContrast >= 4.5, JSON.stringify(row));
        assert.equal(row.overflow + row.blueFocusRings + row.chatInputs + row.chatBubbles, 0);
        assert.equal(row.windowVisible || row.windowFocused, false);
      }
    }
  }
  if (process.env.PEER_CRAFT_SCREENSHOTS) {
    await mkdir(process.env.PEER_CRAFT_SCREENSHOTS, { recursive: true });
    await writeFile(path.join(process.env.PEER_CRAFT_SCREENSHOTS, 'metrics.json'), JSON.stringify(metrics, null, 2));
  }
});
