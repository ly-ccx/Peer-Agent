import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import type { ReactElement, ReactNode } from 'react';
import * as jsxRuntime from 'react/jsx-runtime';
import ts from 'typescript';
import { createI18n } from '@peer-agent/i18n';
import type { BotGitRepository } from '@peer-agent/protocol';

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
  let cursor = 0;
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
        if (!(index in state)) state[index] = initial;
        return [state[index], (next: unknown) => { state[index] = typeof next === 'function' ? next(state[index]) : next; }];
      },
    },
    'react/jsx-runtime': jsxRuntime,
    'react-dom': { createPortal: (node: ReactNode) => node },
    '../../app/hooks/useInteractionLayer': { useInteractionLayer(open: boolean, options: { onClose: () => void }) {
      if (open) dismiss = options.onClose;
    } },
    '../../clientApi': { clientApi: {} },
    '../../ui/icons': { PeerIcon: () => null },
    '../state/botGitRefresh': {},
    './BotWorkGitSection': { gitBranchLabel: (repo: BotGitRepository) => repo.branch, gitChangeLabel: () => '' },
    '../styles/bot-branch-pill.css': {},
  };
  const exports = {} as { BotBranchPill: (props: { workspaceId: string; i18n: ReturnType<typeof createI18n> }) => ReactNode };
  runInNewContext(compiled, { exports, document: { body: {} }, require(id: keyof typeof modules) { return modules[id]; } });
  state[0] = { ok: true, mode, repos: response };
  const render = () => {
    cursor = 0;
    return children(exports.BotBranchPill({ workspaceId: 'bot', i18n: createI18n('zh-CN') }));
  };
  return { render, dismiss: () => dismiss() };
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
