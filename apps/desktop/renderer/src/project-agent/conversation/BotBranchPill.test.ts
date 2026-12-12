import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { setImmediate } from 'node:timers/promises';
import { runInNewContext } from 'node:vm';
import type { ReactElement, ReactNode } from 'react';
import * as jsxRuntime from 'react/jsx-runtime';
import ts from 'typescript';
import { createI18n } from '@peer-agent/i18n';
import type { BotGitBaselineCandidate, BotGitRepository, BotGitSetBaseRequest } from '@peer-agent/protocol';
import * as baseline from './worktreeBaseline.ts';

type PillProps = {
  children?: ReactNode;
  className?: string;
  role?: string;
  title?: string;
  'aria-expanded'?: boolean;
  'aria-label'?: string;
  onClick?: () => void;
  onChange?: (event: { target: { value: string } }) => void;
};
type PillElement = ReactElement<PillProps> & { type?: unknown };
const repo = (patch: Partial<BotGitRepository> = {}): BotGitRepository => ({
  repoKey: '.', name: 'Peer-Agent', branch: 'PeerAgent/dev/0.1.0', unborn: false, detached: false, headShort: '15f4a144',
  upstream: 'origin/PeerAgent/dev/0.1.0', defaultRef: 'origin/main', compareRef: 'origin/PeerAgent/dev/0.1.0',
  ahead: 1436, behind: 5, changedCount: 11, stagedCount: 0, unstagedCount: 11, untrackedCount: 0, clean: false,
  ...patch,
});
const candidates: BotGitBaselineCandidate[] = [
  { name: 'origin/main', kind: 'remote', committerDate: 1 },
  { name: 'origin/PeerAgent/dev/0.1.0', kind: 'remote', committerDate: 3 },
  { name: '0.0.15', kind: 'local', committerDate: 9 },
];
function children(node: ReactNode): PillElement[] {
  if (Array.isArray(node)) return node.flatMap(children);
  if (!node || typeof node !== 'object' || !('props' in node)) return [];
  const element = node as PillElement;
  const nested = typeof element.type === 'function'
    ? (element.type as (props: PillProps) => ReactNode)(element.props)
    : element.props.children;
  return [element, ...children(nested)];
}
function click(element: PillElement | undefined) {
  const handler = element?.props.onClick;
  if (!handler) throw new Error('missing click handler');
  handler();
}
function change(element: PillElement | undefined, value: string) {
  const handler = element?.props.onChange;
  if (!handler) throw new Error('missing change handler');
  handler({ target: { value } });
}
function textOf(node: ReactNode): string {
  if (typeof node === 'string' || typeof node === 'number') return String(node);
  if (Array.isArray(node)) return node.map(textOf).join('');
  if (node && typeof node === 'object' && 'props' in node) return textOf((node as PillElement).props.children);
  return '';
}

const compiled = ts.transpileModule(readFileSync(new URL('./BotBranchPill.tsx', import.meta.url), 'utf8'), {
  compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX },
}).outputText;

function mount(mode: 'single' | 'multi' | 'none', sessions: readonly unknown[] = []) {
  const state: unknown[] = [];
  let cursor = 0;
  let dismiss: () => void;
  const saves: BotGitSetBaseRequest[] = [];
  const opened: string[] = [];
  const switches: unknown[] = [];
  const repos = mode === 'single' ? [repo()] : mode === 'multi'
    ? [repo({ repoKey: 'Peer-Agent' }), repo({ repoKey: 'Peer-Knowledge', name: 'Peer-Knowledge', branch: 'main', defaultRef: 'origin/main' })]
    : [];
  const modules = {
    react: {
      memo: (fn: unknown) => fn, useId: () => 'git-popover', useRef: (value: unknown) => ({ current: value }),
      useEffect() {}, useLayoutEffect() {},
      useState(initial: unknown) {
        const index = cursor++;
        if (!(index in state)) state[index] = typeof initial === 'function' ? (initial as () => unknown)() : initial;
        return [state[index], (next: unknown) => { state[index] = typeof next === 'function' ? next(state[index]) : next; }];
      },
    },
    'react/jsx-runtime': jsxRuntime,
    'react-dom': { createPortal: (node: ReactNode) => node },
    '../../app/hooks/useInteractionLayer': { useInteractionLayer(open: boolean, options: { onClose: () => void }) {
      if (open) dismiss = options.onClose;
    } },
    '../../clientApi': { clientApi: {
      async projectAgentGitSetDefaultBase(input: BotGitSetBaseRequest) {
        saves.push(input);
        return { ok: true, baseRef: input.baseRef };
      },
      async projectAgentGitSwitchBranch(input: unknown) { switches.push(input); return { ok: true, branch: 'main' }; },
      async projectAgentGitCreateBranch(input: unknown) { switches.push(input); return { ok: true, branch: 'new' }; },
    } },
    '../../ui/icons': { PeerIcon: () => null },
    '../state/botGitRefresh': { BOT_GIT_REFRESH: 'bot-git-refresh', refreshBotGit() {} },
    '../state/useBotSwitchView': { useBotSwitchSlot: () => null },
    './worktreeBaseline': baseline,
    '../styles/bot-branch-pill.css': {},
  };
  const exports = {} as { BotBranchPill: (props: { workspaceId: string; i18n: ReturnType<typeof createI18n>; onOpenTask?: (id: string) => void }) => ReactNode };
  runInNewContext(compiled, { exports, document: { body: {} }, require(id: keyof typeof modules) { return modules[id]; } });
  state[0] = mode === 'none' ? { ok: true, mode, repos } : {
    ok: true, mode, repos,
    defaultBases: { '.': 'origin/PeerAgent/dev/0.1.0', 'Peer-Agent': 'origin/PeerAgent/dev/0.1.0', 'Peer-Knowledge': 'origin/main' },
  };
  state[6] = sessions;
  state[5] = { ok: true, current: 'main', defaultRef: 'origin/main', localBranches: ['0.0.15'], remoteBranches: ['origin/main', 'origin/PeerAgent/dev/0.1.0'], candidates };
  const render = () => {
    cursor = 0;
    return children(exports.BotBranchPill({
      workspaceId: 'bot', i18n: createI18n('zh-CN'), onOpenTask: id => opened.push(id),
    }));
  };
  return { render, saves, opened, switches, dismiss: () => dismiss() };
}

const button = (view: ReturnType<typeof mount>) => view.render().find(element => element.props.className === 'bot-branch-trigger')!;
const chipText = (view: ReturnType<typeof mount>, className: string) => textOf(children(button(view)).find(element => element.props.className === className));

test('idle chips name the short baseline or the repository count and never the dirty main checkout', () => {
  const single = mount('single');
  assert.equal(chipText(single, 'bot-branch-ref'), 'PeerAgent/dev/0.1.0');
  assert.equal(chipText(single, 'bot-branch-count'), '');
  assert.equal(single.render().some(element => element.props.className === 'bot-branch-dot is-live'), false);
  const multi = mount('multi');
  assert.equal(chipText(multi, 'bot-branch-ref'), '2 个仓库');
  assert.equal(chipText(multi, 'bot-branch-count'), '2');
  assert.equal(multi.render().some(element => String(element.props.className).includes('bot-branch-dot')), false);
  assert.deepEqual(mount('none').render(), []);
});

test('an active managed worktree opens its task and the popover cannot switch the main checkout', async () => {
  const view = mount('single', [{
    sessionId: 'task-1', status: 'running', report: { changedFiles: [{ path: 'a' }, { path: 'b' }] },
    deliveryBinding: { effectiveIsolation: 'worktree', worktreePath: '/wt/task', repoRoot: '/repo', repoKey: '.', taskBranch: 'feat/plan-b', baseRef: 'origin/PeerAgent/dev/0.1.0' },
  }]);
  assert.equal(chipText(view, 'bot-branch-ref'), '1 个工作树');
  assert.equal(chipText(view, 'bot-branch-count'), '1');
  assert.equal(button(view).props['aria-expanded'], false);
  click(button(view));
  const dialog = () => view.render().find(element => element.props.role === 'dialog');
  assert.equal(button(view).props['aria-expanded'], true);
  const body = textOf(dialog());
  assert.match(body, /正在运行的工作树/);
  assert.match(body, /默认起点基线/);
  assert.match(body, /不改动主工作区当前分支/);
  assert.match(body, /平台托管隔离/);
  assert.doesNotMatch(body, /ADR 144/);
  assert.doesNotMatch(body, /新分支名|新建并切换|本地分支/);
  click(view.render().find(element => element.props.className === 'bot-worktree-row'));
  assert.deepEqual(view.opened, ['task-1']);
  assert.equal(button(view).props['aria-expanded'], false);
  assert.deepEqual(view.switches, []);
  click(button(view));
  click(view.render().find(element => element.props.className === 'bot-baseline-row'));
  const choices = () => view.render().filter(element => String(element.props.className).includes('bot-baseline-option'));
  assert.deepEqual(choices().map(element => element.props.title), ['origin/main', 'origin/PeerAgent/dev/0.1.0']);
  change(view.render().find(element => element.props['aria-label'] === '筛选远端或主要基线…'), '0.0.15');
  assert.deepEqual(choices().map(element => element.props.title), ['0.0.15']);
  click(choices()[0]);
  await setImmediate();
  assert.deepEqual(JSON.parse(JSON.stringify(view.saves)), [{ workspaceId: 'bot', repoKey: '.', baseRef: '0.0.15' }]);
  assert.deepEqual(view.switches, []);
  assert.equal(view.render().find(element => element.props.className === 'bot-baseline-row')?.props['aria-expanded'], false);
  view.dismiss();
});

test('active worktree status stays on one line and the footer does not name an ADR', () => {
  const css = readFileSync(new URL('../styles/bot-branch-pill.css', import.meta.url), 'utf8');
  const side = css.match(/\.bot-worktree-side\s*\{([^}]+)\}/)?.[1] ?? '';
  assert.match(side, /display:\s*inline-flex/);
  assert.match(side, /align-items:\s*center/);
  assert.match(side, /flex-shrink:\s*0/);
  assert.match(side, /gap:\s*4px/);
  assert.match(side, /white-space:\s*nowrap/);
  assert.match(css, /\.bot-worktree-copy\s*\{[^}]*min-width:\s*0/);
  const zh = createI18n('zh-CN');
  const en = createI18n('en-US');
  assert.equal(zh.t('projectAgent.git.footAdr'), '平台托管隔离');
  assert.equal(en.t('projectAgent.git.footAdr'), 'Managed isolation');
  assert.doesNotMatch(`${zh.t('projectAgent.git.footAdr')}\n${en.t('projectAgent.git.footAdr')}`, /ADR\s*144/);
});
