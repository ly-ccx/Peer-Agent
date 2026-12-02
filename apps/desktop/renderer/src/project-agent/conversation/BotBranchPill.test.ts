import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { setImmediate } from 'node:timers/promises';
import { runInNewContext } from 'node:vm';
import type { ReactElement, ReactNode } from 'react';
import * as jsxRuntime from 'react/jsx-runtime';
import ts from 'typescript';
import { createI18n } from '@peer-agent/i18n';
import type { BotGitBranches, BotGitCreateRequest, BotGitMutation, BotGitRepository, BotGitSwitchRequest } from '@peer-agent/protocol';

type Element = ReactElement<{ children?: ReactNode; [key: string]: any }>;
const onlyRepo: BotGitRepository = {
  repoKey: '.', name: 'Peer-Agent', branch: 'PeerAgent/dev/0.1.0', unborn: false, detached: false, headShort: '15f4a144',
  upstream: 'origin/PeerAgent/dev/0.1.0', defaultRef: 'origin/main', compareRef: 'origin/PeerAgent/dev/0.1.0',
  ahead: 0, behind: 12, changedCount: 1, stagedCount: 0, unstagedCount: 1, untrackedCount: 0, clean: false,
};
function children(node: ReactNode): Element[] {
  if (Array.isArray(node)) return node.flatMap(children);
  if (!node || typeof node !== 'object' || !('props' in node)) return [];
  const element = node as Element;
  return [element, ...children(element.props.children)];
}

const compiled = ts.transpileModule(readFileSync(new URL('./BotBranchPill.tsx', import.meta.url), 'utf8'), {
  compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX },
}).outputText;

function mount(mode: 'single' | 'multi' | 'none') {
  const state: unknown[] = [];
  const branches: BotGitBranches = {
    ok: true, current: onlyRepo.branch, defaultRef: 'origin/main',
    localBranches: ['feat/target', 'PeerAgent/dev/0.1.0'], remoteBranches: ['origin/main'],
  };
  const actionState: unknown[] = [branches];
  let currentState = state;
  let cursor = 0;
  const switches: BotGitSwitchRequest[] = [];
  const creates: BotGitCreateRequest[] = [];
  let dismiss: () => void;
  const response = mode === 'single' ? [onlyRepo] : mode === 'multi'
    ? [{ ...onlyRepo, repoKey: 'Peer-Agent' }, { ...onlyRepo, repoKey: 'Peer-Knowledge', name: 'Peer-Knowledge', branch: 'main' }]
    : [];
  const modules = {
    react: {
      memo: (fn: unknown) => fn, useId: () => 'git-popover', useRef: (value: unknown) => ({ current: value }),
      useEffect() {}, useLayoutEffect() {},
      useState(initial: unknown) {
        const index = cursor++;
        const values = currentState;
        if (!(index in values)) values[index] = initial;
        return [values[index], (next: unknown) => { values[index] = typeof next === 'function' ? next(values[index]) : next; }];
      },
    },
    'react/jsx-runtime': jsxRuntime,
    'react-dom': { createPortal: (node: ReactNode) => node },
    '../../app/hooks/useInteractionLayer': { useInteractionLayer(open: boolean, options: { onClose: () => void }) {
      if (open) dismiss = options.onClose;
    } },
    '../../clientApi': { clientApi: {
      async projectAgentGitSwitchBranch(input: BotGitSwitchRequest): Promise<BotGitMutation> {
        switches.push(input);
        return { ok: false, code: 'worktree_conflict' };
      },
      async projectAgentGitCreateBranch(input: BotGitCreateRequest): Promise<BotGitMutation> {
        creates.push(input);
        return { ok: true, branch: input.name };
      },
    } },
    '../../ui/icons': { PeerIcon: () => null },
    '../state/botGitRefresh': {},
    '../state/useBotSwitchView': { useBotSwitchSlot: () => null },
    './BotWorkGitSection': { gitBranchLabel: (repo: BotGitRepository) => repo.branch, gitChangeLabel: () => '' },
    '../styles/bot-branch-pill.css': {},
  };
  const exports = {} as { BotBranchPill: (props: { workspaceId: string; i18n: ReturnType<typeof createI18n> }) => ReactNode };
  runInNewContext(compiled, { exports, document: { body: {} }, require(id: keyof typeof modules) { return modules[id]; } });
  state[0] = { ok: true, mode, repos: response };
  state[1] = true;
  const render = () => {
    cursor = 0;
    currentState = state;
    return children(exports.BotBranchPill({ workspaceId: 'bot', i18n: createI18n('zh-CN') }));
  };
  const renderActions = () => {
    const actions = render().find(element => typeof element.type === 'function' && element.props.mutate)!;
    assert.equal(typeof actions.type, 'function');
    currentState = actionState;
    cursor = 0;
    const component = actions.type as (props: Element['props']) => ReactNode;
    return children(component({ ...actions.props, mutate: (action: () => Promise<BotGitMutation>) => action() }));
  };
  return { render, renderActions, switches, creates, dismiss: () => dismiss() };
}

test('single chip projects branch, divergence and dirty state and exposes popover dismissal', () => {
  const view = mount('single');
  const button = () => view.render().find(element => element.props.className === 'bot-branch-trigger')!;
  assert.equal(button().props.title, onlyRepo.branch);
  assert.ok(view.render().some(element => element.props.className === 'bot-branch-dot'));
  assert.equal(button().props['aria-expanded'], false);
  button().props.onClick();
  assert.equal(button().props['aria-expanded'], true);
  assert.ok(view.render().some(element => element.props.role === 'dialog'));
  view.dismiss();
  assert.equal(button().props['aria-expanded'], false);
});

test('multi chip names both repositories and selects actions by repo key, and non-Git is absent', () => {
  const view = mount('multi');
  const button = view.render().find(element => element.props.className === 'bot-branch-trigger')!;
  assert.match(button.props.title, /Peer-Agent: PeerAgent\/dev\/0\.1\.0 · Peer-Knowledge: main/);
  button.props.onClick();
  const repo = view.render().find(element => element.type === 'button' && element.key === 'Peer-Knowledge');
  assert.equal(repo?.props['aria-pressed'], false);
  repo?.props.onClick();
  assert.equal(view.render().find(element => element.key === 'Peer-Knowledge' && element.type === 'button')?.props['aria-pressed'], true);
  assert.equal(view.render().find(element => typeof element.type === 'function' && element.props.mutate)?.props.repo.repoKey, 'Peer-Knowledge');
  assert.deepEqual(mount('none').render(), []);
});

test('branch actions send scoped refs, surface conflicts and require an explicitly selected baseline', async () => {
  const view = mount('single');
  view.render().find(element => element.props.className === 'bot-branch-trigger')!.props.onClick();
  const current = () => view.renderActions().find(element => element.props['aria-current'] === 'true')!;
  const create = () => view.renderActions().find(element => element.type === 'button' && element.props.className === 'ui-button is-compact')!;
  const named = () => view.renderActions().find(element => element.props['aria-label'] === '新分支名')!;
  assert.equal(current().props.title, onlyRepo.branch);
  assert.equal(current().props.disabled, true);
  named().props.onChange({ target: { value: 'feat/new' } });
  assert.equal(create().props.disabled, true);

  const search = view.renderActions().find(element => element.props['aria-label'] === '搜索分支')!;
  search.props.onChange({ target: { value: 'feat/target' } });
  assert.equal(view.renderActions().filter(element => element.props.className === 'bot-branch-choice').length, 1);
  view.renderActions().find(element => element.props.title === 'feat/target')!.props.onClick();
  await setImmediate();
  assert.deepEqual(JSON.parse(JSON.stringify(view.switches)), [{ workspaceId: 'bot', repoKey: '.', branch: 'refs/heads/feat/target' }]);
  assert.match(String(view.renderActions().find(element => element.props.role === 'alert')?.props.children), /现有改动与目标分支冲突/);

  view.renderActions().find(element => element.type === 'select')!.props.onChange({ target: { value: 'refs/remotes/origin/main' } });
  assert.equal(create().props.disabled, false);
  create().props.onClick();
  await setImmediate();
  assert.deepEqual(JSON.parse(JSON.stringify(view.creates)), [{ workspaceId: 'bot', repoKey: '.', name: 'feat/new', startPoint: 'refs/remotes/origin/main' }]);
  assert.equal(view.renderActions().find(element => element.props.role === 'status')!.props.children, '已切换到 feat/new');
});
