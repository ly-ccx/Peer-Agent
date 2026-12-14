import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import path from 'node:path';
import test from 'node:test';
import { openCraftFixture } from './craft-electron-fixture.mjs';

const fixture = `
import React from 'react';
import { createRoot } from 'react-dom/client';
import { createI18n } from '@peer-agent/i18n';
import { HandoffReceiptScope } from './renderer/src/project-agent/conversation/HandoffReceiptScope.tsx';
import { CardView } from './renderer/src/project-agent/conversation/CardView.tsx';
import { readBotCards } from './renderer/src/project-agent/state/botConversationState.ts';
import './renderer/src/styles.css';
import './renderer/src/project-agent/styles/bot-conversation.css';
const params = new URLSearchParams(location.search);
document.documentElement.dataset.theme = params.get('theme') ?? 'light';
const i18n = createI18n(params.get('lang') ?? 'zh-CN');
function Conversation() {
  const [cards, setCards] = React.useState(() => readBotCards(window.cards));
  const [scope, setScope] = React.useState({ id: 0 });
  const showComposer = ['receipt', 'history'].includes(params.get('view'));
  window.reread = () => setCards(readBotCards(window.cards));
  window.nextMessage = () => setScope({ id: 1 });
  return (
  <main style={{background:'var(--paper-base)',height:'100vh',display:'grid',placeItems:'center'}}>
    <div className="bot-system bot-system-handoff" style={{width:'min(800px, 100vw - 520px)'}}>
      {showComposer && <p style={{color:'var(--graphite-base)', marginBottom:24}}>
        {scope.id ? '继续检查下一个任务。' : '任务分支已推送。'}
      </p>}
      <HandoffReceiptScope scope={scope} i18n={i18n} onOpenWork={session => window.opened = session}>
        <CardView cards={cards} i18n={i18n} workspaceId="fixture" onOpenWork={() => {}}
          onCiteToBot={(ref, prefillText) => { window.cited = { ref, prefillText }; }} />
      </HandoffReceiptScope>
      {showComposer && <div className="bot-composer" style={{margin:'18px 0'}}>
        <textarea aria-label="输入消息" placeholder="发送消息" readOnly />
      </div>}
    </div>
  </main>);
}
createRoot(document.getElementById('root')).render(<Conversation />);
`;

function install() {
  const view = new URLSearchParams(location.search).get('view');
  const conflict = view === 'conflict' || view === 'conflict-delivered';
  window.actions = [];
  window.inputs = [];
  window.cited = null;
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
      data.taskBranch = 'PeerAgent/task/settings-hover-12';
      data.deliveryMode = view === 'conflict-delivered' ? 'isolated_base_worktree' : 'main_checkout';
      data.expectedBaseBranch = 'PeerAgent/rc-55-train';
      data.actions = view === 'conflict-delivered'
        ? ['handle_manually', 'discard_changes', 'publish_branch_for_pr', 'mark_already_landed']
        : ['resolve_conflict_in_task', 'handle_manually', 'discard_changes'];
      data.conflictFiles = ['apps/desktop/renderer/src/project-agent/conversation/BotWorkSessionRow.tsx',
        'apps/desktop/renderer/src/project-agent/styles/bot-work-panel.css',
        'crates/peer-project-agent/src/cards.rs', 'packages/i18n/src/index.ts',
        'packages/protocol/src/goal.ts', 'packages/protocol/src/task-overview.ts'];
      data.conflictFilesTotal = data.conflictFiles.length;
    }
    const base = 'PeerAgent/rc-55-train';
    const published = ['published', 'receipt', 'history'].includes(view);
    if (view === 'already-landed') {
      Object.assign(data, { status: 'already_landed', stoppedReason: 'already_landed',
        expectedBaseBranch: base, alreadyLandedOn: { ref: data.baseRef, matchKind: 'patch_equivalent' }, actions: ['mark_already_landed'] });
    }
    if (view === 'branch-mismatch-dirty') {
      Object.assign(data, { status: 'stopped', stoppedReason: number === 12 ? 'target_branch_mismatch' : 'base_branch_checked_out_dirty',
        branchMismatch: true, expectedBaseBranch: base, canMergeToBaseBranch: number === 12,
        actions: ['merge_to_base_branch', 'publish_branch_for_pr', 'recheck_target', 'mark_already_landed', 'defer', 'discard_changes'] });
    }
    if (view === 'same-branch-dirty') Object.assign(data, { targetBranch: base, baseDiverged: false,
      actions: ['recheck_target', 'publish_branch_for_pr', 'defer', 'mark_already_landed'] });
    if (published) {
      delete data.stoppedReason;
      Object.assign(data, view === 'published' || view === 'receipt' && number === 12 ? { status: 'published_branch', publishedBranch: 'PeerAgent/task/settings-hover-12',
        compareUrl: 'https://github.com/example/checkout/compare/main...task?expand=1', actions: ['mark_already_landed'] }
        : { status: 'closed_external', worktreeCleaned: true, landedRef: data.baseRef, actions: [] });
    }
    return { kind: 'question', cardId: 'card:question:' + sessionId + ':' + questionId,
      refs: { sessionId, questionId }, resolvedState: published ? 'resolved' : 'open', handoff: data, actions: [] };
  });
  window.peerAgent = {
    projectAgentSubmitInput: input => { window.inputs.push(input); throw Error('chat input'); },
    projectAgentActHandoffCard: async input => {
      window.actions.push(input);
      return new Promise(resolve => { window.finish = () => {
        if (view !== 'receipt') return resolve({ ok: true, handled: true });
        window.cards = window.cards.filter(card => card.cardId !== input.cardId);
        window.reread();
        resolve({ ok: true, handled: true, status: 'closed_external',
          landedRef: 'origin/PeerAgent/rc-55-train', worktreeCleaned: input.cleanupWorktree });
      }; });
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
  const ratios = nodes.filter(node => node.matches('.bot-handoff-close') || [...node.childNodes].some(n => n.nodeType === 3 && n.textContent.trim())).map(node => {
    const a = lum(rgb(getComputedStyle(node).color)), b = lum(background(node));
    return Number(((Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05)).toFixed(3));
  });
  const buttons = [...document.querySelectorAll('.bot-handoff button')];
  const focus = buttons.map(button => {
    const color = rgb(getComputedStyle(button).outlineColor);

    return color[2] - color[0] > 25;
  });
  const [first, second] = [...document.querySelectorAll('.bot-handoff')].map(node => node.getBoundingClientRect());
  const dots = [...document.querySelectorAll('.bot-handoff header > span')].map(dot => rgb(getComputedStyle(dot).backgroundColor));
  return { dots, rules: nodes.filter(node => {
      const style = getComputedStyle(node);
      return parseFloat(style.borderTopWidth) || parseFloat(style.borderBottomWidth);
    }).length, hr: document.querySelectorAll('.bot-handoff hr').length,
    rawCodes: /target_workspace_dirty|target_branch_mismatch|merge_conflict|base_branch_checked_out_dirty|HANDOFF_TARGET_MISMATCH|STALE_HANDOFF_CARD|MATTER_NOT_ACTIVE|target_tip_changed/.test(document.body.innerText),
    width: innerWidth, cardWidth: first.width, gap: second ? second.top - first.bottom : null, minContrast: Math.min(...ratios), ratios,
    minButtonHeight: Math.min(...buttons.map(button => button.offsetHeight)),
    overflow: Math.max(document.documentElement.scrollWidth - innerWidth,
      ...nodes.filter(node => node.clientWidth && node.tagName !== 'STRONG' && !node.matches('[data-status=closed_external] code')).map(node => node.scrollWidth - node.clientWidth)),
    blueFocusRings: focus.filter(Boolean).length };
}

test('isolated handoff cards use only structured actions in both Frost themes', async t => {
  process.env.PEER_ELECTRON_SHOW_WINDOW = '0';
  const { page, app, open, capture } = await openCraftFixture(t, fixture, install, { focusable: false, useContentSize: true, width: 1440, height: 800 });
  const metrics = [];
  for (const [theme, name] of [['light', 'paper'], ['dark', 'obsidian']]) {
    for (const width of [1440, 1040, 864]) {
      await app.evaluate(({ BrowserWindow }, width) => BrowserWindow.getAllWindows()[0].setContentSize(width, 800), width);
      const receipt = page.locator('[data-status=closed_external]');
      const close = receipt.getByRole('button', { name: '关闭' });
      const inspect = () => app.evaluate(({ BrowserWindow }) => {
        const win = BrowserWindow.getAllWindows()[0];
        return { windowVisible: win.isVisible(), windowFocused: win.isFocused() };
      });
      const empty = async view => {
        await page.locator('.bot-handoff').waitFor({ state: 'detached' });
        const flags = await inspect();
        assert.equal(flags.windowVisible || flags.windowFocused, false);
        const count = await page.locator('.bot-handoff').count();
        assert.equal(count, 0);
        metrics.push({ theme: name, width, view, count, ...flags });
        await capture(name + '-' + width + '-' + view + '.png');
      };
      for (const dismiss of ['close', 'message']) {
        await open('receipt', theme);
        await page.locator('[data-action=mark_already_landed]').click();
        assert.equal(await receipt.count(), 0);
        await page.evaluate(() => window.finish());
        await close.waitFor();
        assert.equal(await page.locator('.bot-handoff').count(), 1);
        assert.match(await receipt.innerText(), /工作树已清理/);
        const normal = await close.evaluate(button => {
          const css = getComputedStyle(button);
          return { fill: css.backgroundColor, outline: css.outlineStyle, border: css.borderWidth };
        });
        assert.deepEqual(normal, { fill: 'rgba(0, 0, 0, 0)', outline: 'none', border: '0px' });
        await capture(name + '-' + width + '-receipt.png');
        await receipt.getByText('查看任务').click();
        assert.equal(await page.evaluate(() => window.opened), 'task-12');
        await page.keyboard.press('Tab');
        const geometry = await close.evaluate(button => {
          const css = getComputedStyle(button);
          return { svg: button.querySelectorAll('svg').length, text: button.textContent, border: parseFloat(css.borderWidth),
            focus: button.matches(':focus-visible'), ring: css.outlineColor, ringWidth: parseFloat(css.outlineWidth),
            lineHeight: button.parentElement.offsetHeight };
        });
        const row = { theme: name, view: 'receipt-' + dismiss, normal, ...await page.evaluate(measure), ...geometry, ...await inspect() };
        metrics.push(row);
        assert.equal(row.windowVisible || row.windowFocused, false);
        assert.ok(row.svg === 1 && !row.text && row.border === 0 && row.lineHeight === 32, JSON.stringify(row));
        assert.ok(row.focus && row.ringWidth === 1 && row.blueFocusRings === 0, JSON.stringify(row));
        assert.ok(row.minContrast >= 4.5 && row.rules + row.hr + row.overflow === 0, JSON.stringify(row));
        assert.ok(row.dots.every(([r,g,b]) => g > r && g > b));
        await capture(name + '-' + width + '-receipt-' + dismiss + '.png');
        if (dismiss === 'close') await close.click();
        else await page.evaluate(() => window.nextMessage());
        await empty('after-' + dismiss);
        await page.evaluate(() => window.reread());
        await empty('reread-' + dismiss);
      }
      await open('history', theme);
      await page.locator('.bot-system').waitFor({ state: 'attached' });
      await empty('reopened');
      for (const view of ['same-branch-dirty', 'branch-mismatch-dirty', 'already-landed', 'published', 'conflict', 'conflict-delivered', 'confirm']) {
        await open(view === 'confirm' ? 'conflict' : view, theme);
        const cards = page.locator('.bot-handoff');
        await cards.first().waitFor();
        assert.equal(await cards.count(), 2);
        if (view === 'confirm') {
          await page.locator('[data-action=discard_changes]').click();
          assert.equal(await page.evaluate(() => window.actions.length), 0);
          await page.getByText('确认放弃未合回改动？').waitFor();
        }
        if (view === 'same-branch-dirty') {
          assert.equal(await page.locator('[data-action=resolve_conflict_in_task]').count(), 0);
          await page.getByText(/8 处修改、3 个未跟踪文件/).waitFor();
        } else if (view === 'conflict' || view === 'conflict-delivered' || view === 'confirm') {
          assert.equal(await page.locator('.bot-handoff-files code').count(), 5);
          await page.getByText('+1 个文件').waitFor();
        }
        if (view === 'conflict-delivered') {
          assert.equal(await page.locator('[data-action=resolve_conflict_in_task]').count(), 0);
          await page.locator('[data-action=ask_lead_bot]').click();
          await page.locator('.bot-handoff-notice[role=status]').waitFor();
          const cited = await page.evaluate(() => window.cited);
          assert.equal(cited?.ref?.sessionId, 'task-12');
          assert.match(cited?.prefillText ?? '', /PeerAgent\/task\/settings-hover-12/);
          assert.match(cited?.prefillText ?? '', /PeerAgent\/rc-55-train/);
          assert.match(cited?.prefillText ?? '', /BotWorkSessionRow\.tsx/);
        }
        if (view === 'branch-mismatch-dirty') {
          await capture(name + "-" + width + "-" + view + "-collapsed.png");
          await cards.first().locator('.pa-overflow-trigger').click();
          await cards.first().getByRole('menu').waitFor();
          assert.equal(await cards.first().getByRole('menuitem').count(), 5);
          assert.equal(await cards.last().locator('[data-action=merge_to_base_branch]').count(), 0);
        }
        const row = { theme: name, view, ...await page.evaluate(measure) };
        await capture(name + '-' + width + '-' + view + '.png');
        if (view === 'branch-mismatch-dirty') {
          await page.keyboard.press('Escape');
          await cards.first().getByRole('menu').waitFor({ state: 'hidden' });
        }
        if (view === 'branch-mismatch-dirty') {
          const push = cards.last().locator('[data-action=publish_branch_for_pr]');
          await push.click();
          assert.equal(await page.evaluate(() => window.actions[0].action), 'publish_branch_for_pr');
          await page.evaluate(() => { window.finish(); window.actions.length = 0; });
        }
        if (view === 'already-landed') {
          await cards.last().getByText('仅结清卡片').click();
          assert.equal(await page.evaluate(() => window.actions[0].cleanupWorktree), false);
          await page.evaluate(() => { window.finish(); window.actions.length = 0; });
        }
        const action = { confirm: 'confirm', 'same-branch-dirty': 'recheck_target',
          'already-landed': 'mark_already_landed', 'published': 'mark_already_landed',
          'branch-mismatch-dirty': 'merge_to_base_branch', conflict: 'resolve_conflict_in_task',
          'conflict-delivered': 'handle_manually' }[view];
        await page.locator('[data-action=' + action + ']').first().click();
        assert.equal(await cards.first().getAttribute('aria-busy'), 'true');
        assert.equal(await cards.last().getAttribute('aria-busy'), 'false');
        const [request] = await page.evaluate(() => window.actions);
        assert.equal(request.action, view === 'confirm' ? 'discard_changes' : action);
        if (action === 'mark_already_landed') assert.equal(request.cleanupWorktree, true);
        assert.equal(request.confirmDiscard === true, view === 'confirm');
        await page.evaluate(() => window.finish());
        Object.assign(row, await app.evaluate(({ BrowserWindow }) => {
          const win = BrowserWindow.getAllWindows()[0];
          return { windowVisible: win.isVisible(), windowFocused: win.isFocused() };
        }), await page.evaluate(() => ({ chatInputs: window.inputs.length, chatBubbles: document.querySelectorAll('.bot-user').length })));
        metrics.push(row);
        assert.equal(row.width, width);
        assert.equal(row.rules + row.hr, 0, JSON.stringify(row));
        assert.equal(row.rawCodes, false);
        assert.equal(row.dots.length, 2);
        assert.ok(row.dots.every(([r,,b]) => b <= r + 45), JSON.stringify(row));
        assert.ok(row.dots.every(([r,g,b]) => b < Math.max(r,g) || Math.max(r,g,b) - Math.min(r,g,b) <= 20), JSON.stringify(row));
        assert.equal(row.gap, 10);
        assert.ok(row.minButtonHeight >= 32 && row.minContrast >= 4.5, JSON.stringify(row));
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
