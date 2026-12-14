import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import ts from 'typescript';
import { createI18n } from '@peer-agent/i18n';
import * as protocol from '@peer-agent/protocol';
import type { HandoffCardResult, InputDraftTaskRef } from '@peer-agent/protocol';
import type { BotChatCard } from '../state/botConversationState.ts';

type Element = { type: unknown; props: Record<string, unknown> };
const jsx = {
  Fragment: 'fragment',
  jsx: (type: unknown, props: Record<string, unknown>): Element => ({ type, props }),
  jsxs: (type: unknown, props: Record<string, unknown>): Element => ({ type, props }),
};

let hookIndex = 0;
let stateSlots: unknown[] = [];
let refSlots: Array<{ current: unknown }> = [];
let actResponse: HandoffCardResult = { ok: true, handled: true, status: 'delivered' };
const actCalls: unknown[] = [];

const output: {
  HandoffCardView?: (props: Record<string, unknown>) => Element | null;
  buildLeadBotConflictPrompt?: (data: NonNullable<BotChatCard['handoff']>, i18n: ReturnType<typeof createI18n>, taskBranchFallback?: string) => string;
} = {};

const modules: Record<string, unknown> = {
  react: {
    useContext: () => null,
    useState: (initial: unknown) => {
      const idx = hookIndex++;
      if (!(idx in stateSlots)) stateSlots[idx] = initial;
      const setState = (next: unknown) => {
        stateSlots[idx] = typeof next === 'function' ? (next as (prev: unknown) => unknown)(stateSlots[idx]) : next;
      };
      return [stateSlots[idx], setState];
    },
    useRef: (initial: unknown) => {
      const idx = hookIndex++;
      if (!refSlots[idx]) refSlots[idx] = { current: initial };
      return refSlots[idx];
    },
  },
  'react/jsx-runtime': jsx,
  '../../app/components/OverflowMenu': { OverflowMenu: 'overflow-menu' },
  './HandoffReceiptScope': { HandoffReceiptContext: {} },
  '@peer-agent/protocol': protocol,
  '../../clientApi': {
    clientApi: {
      projectAgentActHandoffCard: async (payload: unknown) => {
        actCalls.push(payload);
        return actResponse;
      },
      openBrowserExternal: async () => ({ ok: true }),
    },
  },
};

runInNewContext(ts.transpileModule(readFileSync(new URL('./HandoffCardView.tsx', import.meta.url), 'utf8'), {
  compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX },
}).outputText, {
  exports: output,
  crypto: globalThis.crypto,
  require(id: string) {
    if (id in modules) return modules[id];
    throw new Error(`Unexpected require: ${id}`);
  },
});

function resetHooks() {
  hookIndex = 0;
  stateSlots = [];
  refSlots = [];
  actCalls.length = 0;
}

function renderCard(props: Record<string, unknown>): Element | null {
  hookIndex = 0;
  assert.ok(output.HandoffCardView);
  return output.HandoffCardView(props);
}

function collectNodes(node: unknown, predicate: (el: Element) => boolean, out: Element[] = []): Element[] {
  if (Array.isArray(node)) {
    for (const child of node) collectNodes(child, predicate, out);
    return out;
  }
  if (!node || typeof node !== 'object' || !('type' in node)) return out;
  const el = node as Element;
  if (predicate(el)) out.push(el);
  collectNodes(el.props?.children, predicate, out);
  return out;
}

function textContent(node: unknown): string {
  if (typeof node === 'string' || typeof node === 'number') return String(node);
  if (Array.isArray(node)) return node.map(textContent).join('');
  if (!node || typeof node !== 'object' || !('props' in node)) return '';
  return textContent((node as Element).props?.children);
}

test('conflict card prioritizes conflict presentation, lists conflicting files, and offers one-click ask-lead-bot on delivered matters', () => {
  resetHooks();
  const i18n = createI18n('zh-CN');
  const cited: Array<{ ref: InputDraftTaskRef; prefillText?: string }> = [];
  const card: BotChatCard = {
    cardId: 'card:question:sess-41:handoff_conflict-abc',
    kind: 'question',
    content: 'conflict',
    resolvedState: 'open',
    refs: { sessionId: 'sess-41', questionId: 'handoff_conflict-abc' },
    handoff: {
      matterNumber: 41,
      title: '优化合回冲突体验',
      status: 'stopped',
      stoppedReason: 'merge_conflict',
      branchMismatch: true,
      deliveryMode: 'isolated_base_worktree',
      expectedBaseBranch: 'PeerAgent/rc-55-train',
      targetBranch: 'PeerAgent/rc-55-train',
      taskBranch: 'PeerAgent/task/Bot-abc123',
      conflictFiles: ['TaskWorkspaceView.test.ts', 'packages/protocol/src/handoff-card.ts'],
      conflictFilesTotal: 2,
      actions: ['handle_manually', 'discard_changes', 'publish_branch_for_pr', 'mark_already_landed'],
    },
  };

  const props = {
    card,
    workspaceId: 'ws-1',
    i18n,
    disabled: false,
    onCiteToBot: (ref: InputDraftTaskRef, prefillText?: string) => {
      cited.push({ ref, prefillText });
    },
    refresh: async () => {},
  };

  const tree = renderCard(props);
  assert.ok(tree);
  assert.equal(tree.props['data-status'], 'conflict');
  const text = textContent(tree);
  assert.match(text, /存在合并冲突/);
  assert.match(text, /合入 PeerAgent\/rc-55-train 时以下文件存在合并冲突/);
  assert.match(text, /TaskWorkspaceView\.test\.ts/);
  assert.match(text, /packages\/protocol\/src\/handoff-card\.ts/);
  assert.doesNotMatch(text, /暂时无法合回/);

  const filesContainer = collectNodes(tree, el => el.props?.className === 'bot-handoff-files');
  assert.equal(filesContainer.length, 1);
  const fileCodes = collectNodes(filesContainer[0], el => el.type === 'code');
  assert.deepEqual(fileCodes.map(textContent), ['TaskWorkspaceView.test.ts', 'packages/protocol/src/handoff-card.ts']);

  const buttons = collectNodes(tree, el => el.type === 'button');
  assert.equal(buttons[0].props['data-action'], 'ask_lead_bot');
  assert.equal(textContent(buttons[0]), '让主 Bot 解冲突并合回');

  // Click primary CTA -> drafts structured conflict request via onCiteToBot and renders calm status notice.
  (buttons[0].props.onClick as () => void)();
  assert.equal(cited.length, 1);
  assert.equal(cited[0].ref.sessionId, 'sess-41');
  assert.equal(cited[0].ref.title, '#41 优化合回冲突体验');
  assert.match(cited[0].prefillText ?? '', /#41 优化合回冲突体验/);
  assert.match(cited[0].prefillText ?? '', /PeerAgent\/task\/Bot-abc123/);
  assert.match(cited[0].prefillText ?? '', /PeerAgent\/rc-55-train/);
  assert.match(cited[0].prefillText ?? '', /TaskWorkspaceView\.test\.ts/);

  const afterClick = renderCard(props);
  const notices = collectNodes(afterClick, el => el.props?.role === 'status');
  assert.equal(notices.length, 1);
  assert.match(textContent(notices[0]), /已将解冲突合回请求填入下方输入框/);
  assert.equal(collectNodes(afterClick, el => el.props?.role === 'alert').length, 0);

  // Verify English copy for both CTA and prompt.
  const enI18n = createI18n('en-US');
  resetHooks();
  const enTree = renderCard({ ...props, i18n: enI18n });
  const enButtons = collectNodes(enTree, el => el.type === 'button');
  assert.equal(textContent(enButtons[0]), 'Ask lead bot to resolve & merge');
  assert.match(textContent(enTree), /Merging into PeerAgent\/rc-55-train hit conflicts/);
  assert.ok(output.buildLeadBotConflictPrompt);
  const enPrompt = output.buildLeadBotConflictPrompt(card.handoff!, enI18n);
  assert.match(enPrompt, /PeerAgent\/task\/Bot-abc123/);
  assert.match(enPrompt, /PeerAgent\/rc-55-train/);
  assert.match(enPrompt, /TaskWorkspaceView\.test\.ts/);
});

test('changed and stale action rejections refresh the card and render gentle status notices instead of harsh unknown alerts', async () => {
  const i18n = createI18n('zh-CN');
  for (const [reason, expectedPattern] of [
    ['HANDOFF_TARGET_MISMATCH', /目标或基线分支已有新提交，已为你刷新最新状态/],
    ['STALE_HANDOFF_CARD', /任务合回状态已更新，已为你刷新最新操作/],
    ['HANDOFF_ACTION_NOT_ALLOWED', /任务合回状态已更新，已为你刷新最新操作/],
  ] as const) {
    resetHooks();
    let refreshed = 0;
    actResponse = { ok: false, handled: false, status: 'rejected', reason };
    const card: BotChatCard = {
      cardId: 'card:question:sess-2:handoff-1',
      kind: 'question',
      content: 'ready',
      resolvedState: 'open',
      refs: { sessionId: 'sess-2', questionId: 'handoff-1' },
      handoff: {
        title: 'Task 2',
        status: 'stopped',
        stoppedReason: 'target_branch_mismatch',
        branchMismatch: true,
        expectedBaseBranch: 'PeerAgent/rc-55-train',
        canMergeToBaseBranch: true,
        targetBranch: 'feature/other',
        targetTip: 'old-tip',
        actions: ['merge_to_base_branch', 'recheck_target'],
      },
    };
    const props = {
      card,
      workspaceId: 'ws-1',
      i18n,
      disabled: false,
      refresh: async () => { refreshed += 1; },
    };
    const initial = renderCard(props);
    const mergeBtn = collectNodes(initial, el => el.props?.['data-action'] === 'merge_to_base_branch')[0];
    assert.ok(mergeBtn);
    (mergeBtn.props.onClick as () => void)();
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(refreshed, 1);

    const updated = renderCard(props);
    const notices = collectNodes(updated, el => el.props?.role === 'status');
    assert.equal(notices.length, 1, reason);
    assert.match(textContent(notices[0]), expectedPattern);
    assert.equal(collectNodes(updated, el => el.props?.role === 'alert').length, 0, `${reason} should not show alert`);
  }
});

test('non-refreshable backend errors show specific human-readable copy and never fall back to generic unknown text', async () => {
  const i18n = createI18n('zh-CN');
  for (const [reason, expectedPattern] of [
    ['MATTER_NOT_ACTIVE', /该任务书已交付收口，请交由主 Bot 协助解冲突并合回/],
    ['HANDOFF_RECONCILIATION_REQUIRED', /上一笔合回操作正在核对结果/],
    ['execution_stop_unconfirmed', /任务仍在收尾中/],
    ['worktree_identity_mismatch', /任务工作树或分支状态已变化/],
    ['cleanup_failed', /任务工作树清理未完成/],
  ] as const) {
    resetHooks();
    actResponse = { ok: false, handled: false, status: 'rejected', reason };
    const card: BotChatCard = {
      cardId: 'card:question:sess-3:handoff-3',
      kind: 'question',
      content: 'conflict',
      resolvedState: 'open',
      refs: { sessionId: 'sess-3', questionId: 'handoff-3' },
      handoff: {
        title: 'Task 3',
        status: 'stopped',
        stoppedReason: 'merge_conflict',
        targetBranch: 'PeerAgent/rc-55-train',
        actions: ['resolve_conflict_in_task', 'handle_manually'],
      },
    };
    const props = { card, workspaceId: 'ws-1', i18n, disabled: false, refresh: async () => {} };
    const initial = renderCard(props);
    const btn = collectNodes(initial, el => el.props?.['data-action'] === 'resolve_conflict_in_task')[0];
    (btn.props.onClick as () => void)();
    await new Promise(resolve => setImmediate(resolve));

    const updated = renderCard(props);
    const alerts = collectNodes(updated, el => el.props?.role === 'alert');
    assert.equal(alerts.length, 1, reason);
    const alertText = textContent(alerts[0]);
    assert.match(alertText, expectedPattern, `${reason}: ${alertText}`);
    assert.doesNotMatch(alertText, /暂时无法合回/);
  }
});
