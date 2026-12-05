import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import type { ReactElement, ReactNode } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import * as jsxRuntime from 'react/jsx-runtime';
import ts from 'typescript';
import { createI18n } from '@peer-agent/i18n';
import type { BotGitRepository } from '@peer-agent/protocol';
import type { WorkPanelGitStatus } from '../gitStatusTypes';
import * as resourceState from '../../ui/resources/resourceState.ts';
import * as workPanelState from '../state/botWorkPanelState.ts';
import { indexBotWork } from '../state/botWorkState.ts';
import { readDrawerSession } from '../state/drawerState.ts';

function load<T>(file: string, imports: Record<string, unknown> = {}, globals: Record<string, unknown> = {}): T {
  const exports = {};
  runInNewContext(ts.transpileModule(readFileSync(new URL(file, import.meta.url), 'utf8'), {
    compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX },
  }).outputText, { ...globals, exports, require(id: string) {
    if (id === 'react/jsx-runtime') return jsxRuntime;
    assert.ok(Object.hasOwn(imports, id), `Unexpected ${id} in ${file}`);
    return imports[id];
  } });
  return exports as T;
}

type Status = Extract<WorkPanelGitStatus, { kind: 'status' }>;
const i18n = createI18n('zh-CN');
const status: Status = { kind: 'status', isGitRepo: true, repoRoot: '/repo', branch: 'feature/docs',
  headShort: '1234abcd', unborn: false, detached: false, clean: false, filtersDisabled: false, changedCount: 4,
  stagedCount: 1, unstagedCount: 2, untrackedCount: 1, truncated: true, totalEntries: 4, observedAt: '2026-01-01T00:00:00Z',
  entries: [{ path: 'nested/new.txt', index: '?', worktree: '?', conflicted: false, openPath: 'new.txt' },
    { path: 'nested/gone.txt', index: '.', worktree: 'D', conflicted: false }] };
const icons = { PeerIcon: ({ name }: { name: string }) => jsxRuntime.jsx('svg', { 'data-icon': name }) };
const view = load<typeof import('./BotWorkGitSection')>('./BotWorkGitSection.tsx', { '../../ui/icons': icons });
const noop = () => {};
const repo = { ...status, repoKey: 'Peer-Agent', name: 'Peer-Agent', upstream: null, defaultRef: null,
  compareRef: null, ahead: null, behind: 2 } satisfies BotGitRepository;

type Node = ReactElement<{ children?: ReactNode; [key: string]: unknown }>;
function elements(node: ReactNode): Node[] {
  if (Array.isArray(node)) return node.flatMap(elements);
  if (node === null || typeof node !== 'object' || !('props' in node)) return [];
  const element = node as Node;
  return [element, ...elements(element.props.children)];
}

test('branch, detached and unborn summaries and porcelain labels are localized', () => {
  assert.equal(view.gitBranchLabel(status, i18n), 'feature/docs');
  assert.equal(view.gitBranchLabel({ ...status, detached: true, branch: null }, i18n), '当前未处于分支上 · 1234abcd');
  assert.equal(view.gitBranchLabel({ ...status, unborn: true }, i18n), 'feature/docs（尚无提交）');
  assert.equal(view.gitChangeLabel(status, i18n), '4 处改动');
  assert.equal(view.gitChangeLabel({ ...status, changedCount: 0, clean: true }, i18n), '干净');
  assert.equal(view.gitChangeLabel({ ...status, changedCount: 0, clean: null }, i18n), '状态未确认');
  assert.equal(view.gitEntryLabel(status.entries[0]!, i18n).label, '未跟踪');
  assert.equal(view.gitEntryLabel(status.entries[1]!, i18n).label, '暂存区 / 工作目录：.D');
  assert.equal(view.gitEntryLabel({ ...status.entries[1]!, index: 'U', worktree: 'U', conflicted: true }, i18n).label, '冲突');
});

test('Git is collapsed by default; refresh is outside details and only live paths have open actions', () => {
  let refreshes = 0, stopped = 0;
  const opened: unknown[] = [];
  const props = { status, loading: false, error: false, i18n, reload: () => { refreshes++; }, onOpen: (...args: unknown[]) => { opened.push(args); } };
  const section = view.BotWorkGitSection(props);
  const html = renderToStaticMarkup(section);
  assert.match(html, /<details><summary>/);
  assert.match(html, /<summary><svg data-icon="chevronDown"/);
  assert.match(html, /feature\/docs/);
  assert.match(html, /已暂存 1 · 未暂存 2 · 未跟踪 1/);
  assert.match(html, /仅显示前 2 项（共 4 项）/);
  const all = elements(section);
  const disclosure = all.find(node => node.type === 'details')!;
  const refresh = all.find(node => node.props['aria-label'] === '刷新 Git 状态')!;
  assert.ok(!elements(disclosure).includes(refresh));
  assert.match(renderToStaticMarkup(refresh), /<svg data-icon="repeat"/);
  (refresh.props.onClick as (event: unknown) => void)({ stopPropagation: () => { stopped++; } });
  assert.deepEqual([refreshes, stopped], [1, 1]);
  const links = elements(disclosure).filter(node => node.type === 'button');
  for (const link of links) (link.props.onClick as () => void)();
  assert.deepEqual(opened, [['new.txt', 'file'], ['.', 'directory']]);
  assert.match(html, /nested\/gone\.txt/);
  assert.equal(view.BotWorkGitSection({ ...props, status: undefined }), null);
  assert.match(renderToStaticMarkup(view.BotWorkGitSection({ ...props, error: true, loading: true })), /disabled=""/);
});

test('multiple repositories use the compact disclosure and refresh independently', () => {
  let refreshes = 0;
  const repos = [repo, { ...repo, repoKey: 'Peer-Knowledge', name: 'Peer-Knowledge', branch: 'main', changedCount: 0, clean: true }];
  const section = view.BotWorkGitSection({ repos, loading: false, error: false, i18n, reload: () => { refreshes++; } });
  const html = renderToStaticMarkup(section);
  assert.match(html, /<summary><svg data-icon="chevronDown"/);
  assert.match(html, /2 个仓库/);
  assert.match(html, /Peer-Agent.*feature\/docs.*4 处改动.*落后 2 个提交/);
  assert.match(html, /Peer-Knowledge.*main.*干净/);
  const all = elements(section);
  const disclosure = all.find(node => node.type === 'details')!;
  const refresh = all.find(node => node.props['aria-label'] === '刷新 Git 状态')!;
  assert.ok(!elements(disclosure).includes(refresh));
  (refresh.props.onClick as (event: unknown) => void)({ stopPropagation: noop });
  assert.equal(refreshes, 1);
});

const actions = { onOpenTask: noop, onOpenBlocker: noop, onOpenCard: noop, onOpenGrant: noop, onOpenObjective: noop };

function loadPanel(overrides: Record<string, unknown> = {}) {
  let current: { status?: Status; repos?: readonly BotGitRepository[] } = { status };
  const opened: unknown[][] = [];
  const react = { useId: () => 'board', useLayoutEffect: noop, useEffect: noop, useMemo: (read: () => unknown) => read(),
    useRef: (value: unknown) => ({ current: value }), useState: (value: unknown) => [typeof value === 'function' ? value() : value, noop] };
  const panel = load<typeof import('./BotWorkPanel')>('./BotWorkPanel.tsx', {
    '../state/useBotSwitchView': { useBotSwitchSlot: () => null },
    react, 'react-dom': { createPortal: (node: unknown) => node }, '../../clientApi': {}, '../../ui/resources/useResourceState': {}, './InlineInteractiveReplies': {},
    '../matter/MatterPrimitives': { MatterBadge: 'badge' }, '../matter/MatterWorkList': {}, '../matter/matterState': { useMatterList: () => ({ value: null }) },
    '../../app/components/MotionDetails': { MotionDetails: 'details' }, '../../ui/icons': icons, '../../chat/state/compositionGuard': {}, '../../app/components/interactionLayers': {},
    '../../app/hooks/useInteractionLayer': { useInteractionLayer: noop },
    '../../app/state/visualMotion': {},
    '../../workbench/ResourceWorkspaceContext': { useResourceWorkspace: () => ({ owner: { workspaceId: 'bot', path: '/repo/nested' }, ready: true, openReference: (...args: unknown[]) => opened.push(args) }) },
    '../state/botWorkPanelState': workPanelState, '../state/useBotWorkPanelData': { useBotWorkPanelData: () => ({ items: [] }) },
    '../state/useBotWorkPanelObjectives': { useBotWorkPanelObjectives: () => ({ items: [] }) },
    '../state/useBotWorkPanelGitStatus': { useBotWorkPanelGitStatus: () => ({ ...current, loading: false, error: false, reload: noop }) },
    './BotWorkGitSection': view, './BotWorkSessionRow': { BotWorkSessionRow: ({ session }: { session: { sessionId: string } }) =>
      jsxRuntime.jsx('button', { 'data-session-id': session.sessionId }) }, './BotWorkMaterials': {}, '../styles/bot-work-panel.css': {},
    ...overrides,
  }, { document: { body: {} } });
  const props = { workspaceId: 'bot', workIndex: { byId: new Map(), byAnchor: new Map(), available: true }, rows: [], messages: [], recovering: false,
    headerTarget: null, i18n, selectedMatterId: null, onOpenMatter: noop, onOpenAutomations: noop, onRefreshWork: async () => {},
    obligationGrants: [], children: null, ...actions } satisfies Parameters<typeof panel.BotWorkPanel>[0];
  return { ...panel, props, opened, showRepositories: () => { current = { repos: [repo] }; }, clearGit: () => { current = {}; } };
}

test('BotWorkPanel nests Git inside outputs and retains scoped resource and history navigation', () => {
  const { BotWorkPanel, props, opened, showRepositories, clearGit } = loadPanel();
  const all = elements(BotWorkPanel(props));
  const head = all.find(node => node.props.className === 'bot-work-panel-head');
  assert.ok(head);
  const headerButtons = elements(head).filter(node => node.type === 'button');
  assert.deepEqual(headerButtons.map(node => node.props['aria-label']), [undefined, i18n.t('projectAgent.workPanel.close')]);
  const folds = all.filter(node => node.type === 'details');
  assert.equal(folds.length, 2);
  const git = elements(folds[0]).find(node => node.type === view.BotWorkGitSection)!;
  (git.props.onOpen as (path: string, kind: string) => void)('report.md#L7', 'file');
  assert.deepEqual(JSON.parse(JSON.stringify(opened)), [[{ workspaceId: 'bot', path: 'report.md#L7', kind: 'file' }, { literalPath: true }]]);
  const [historyButton] = headerButtons;
  assert.ok(historyButton);
  assert.equal(historyButton.props.className, 'bot-work-panel-history');
  const historyIcon = elements(historyButton).find(node => node.type === icons.PeerIcon);
  assert.ok(historyIcon);
  assert.equal(historyIcon.props.name, 'historyLog');
  assert.equal(historyIcon.props.size, 13.5);
  assert.match(renderToStaticMarkup(historyButton), /<\/svg>历史<\/button>/);
  showRepositories();
  const outputs = elements(BotWorkPanel(props)).find(node => node.type === 'details')!;
  assert.deepEqual(elements(outputs).find(node => node.type === view.BotWorkGitSection)?.props.repos, [repo]);
  clearGit();
  assert.ok(!elements(BotWorkPanel(props)).some(node => node.type === view.BotWorkGitSection));
});

test('work list shows three closed rows and expands to expose the remaining four', () => {
  let expanded = false;
  const { MatterWorkList } = load<typeof import('../matter/MatterWorkList')>('../matter/MatterWorkList.tsx', {
    react: { useId: () => 'closed-rows', useEffect: noop,
      useState: (value: boolean | (() => number)) => typeof value === 'function' ? [value(), noop]
        : value ? [true, noop] : [expanded, (next: (previous: boolean) => boolean) => { expanded = next(expanded); }] },
    '../../ui/icons': icons,
    '../../app/components/Overlay': {},
    '../conversation/BotWorkSessionRow': { BotWorkSessionRow: ({ row }: { row: { sessionId: string } }) =>
      jsxRuntime.jsx('button', { 'data-session-id': row.sessionId }) },
    '../state/botWorkPanelState': workPanelState,
  });
  const groups = workPanelState.workPanelGroups(null, indexBotWork(
    Array.from({ length: 7 }, (_, i) => readDrawerSession({ sessionId: `done-${i}`, status: 'accepted',
      endedAt: `2026-11-26T0${i}:00:00Z` })!), true));
  const render = () => MatterWorkList({ groups, active: false, loading: false, selectedId: null, unread: new Set(), i18n, more: {}, onOpen: noop });
  const ids = () => [...renderToStaticMarkup(render()).matchAll(/data-session-id="([^"]+)"/g)].map(match => match[1]);
  const section = elements(render()).find(node => node.props.lane === 'closed')!;
  const group = () => (section.type as (props: Node['props']) => Node)(section.props);
  const toggle = () => elements(group()).find(node => node.props.className === 'bot-work-panel-more')!;
  assert.deepEqual(ids(), ['done-6', 'done-5', 'done-4']);
  assert.equal(toggle().props.children, '再显示 4 项');
  (toggle().props.onClick as () => void)();
  assert.equal(ids().length, 7);
  assert.equal(toggle().props.children, '收起多余项');
  (toggle().props.onClick as () => void)();
  assert.equal(ids().length, 3);
});

test('automation disclosure reads only when active, filters the workspace, and separates data, empty and retry states', async () => {
  const path = '/repo/nested';
  const fixture = (workspacePath: string, status: string, name: string) => ({ definition: { workspacePath, status, name, automationId: name } });
  let entries = [fixture(path, 'active', 'Daily report'), fixture('/other', 'active', 'Unrelated'), fixture(path, 'archived', 'Archived')];
  let expanded: boolean | undefined, enabled = false, loaded = false, error = false;
  let value: typeof entries | undefined, retries = 0;
  const opened: Array<string | undefined> = [];
  let read: () => Promise<typeof entries> = async () => [];
  const { BotWorkPanel, props } = loadPanel({
    react: { useId: () => 'panel', useLayoutEffect: noop, useEffect: noop, useMemo: (get: () => unknown) => get(),
      useRef: (initial: unknown) => ({ current: initial }), useState: (initial: unknown) => [initial === undefined ? expanded : initial,
        (next: boolean) => { expanded = next; }] },
    '../../clientApi': { clientApi: { automationsList: async (args: { workspacePath: string }) => {
      assert.equal(args.workspacePath, path); return entries;
    } } },
    '../../ui/resources/useResourceState': { useResourceRead: (key: string, load: typeof read, active: boolean) => {
      assert.equal(key, path); read = load; enabled = active;
      return { value, loaded, error, reload: () => { retries++; } };
    } },
  });
  const view = (active: boolean) => {
    // Render the actual child via the element produced by the parent; fake only state and IPC boundaries.
    const panel = BotWorkPanel({ ...props, onOpenAutomations: (_trigger: object, automationId?: string) => { opened.push(automationId); } });
    const section = elements(panel).find(node => node.props.workspacePath === path && 'active' in node.props)!;
    const component = section.type as (props: Record<string, unknown>) => ReactElement;
    return component({ ...section.props, active });
  };
  const html = () => renderToStaticMarkup(view(true));
  const fold = view(true) as Node;
  assert.equal(fold.type, 'details');
  assert.equal(fold.props.open, false);
  assert.equal(enabled, true);
  view(false); assert.equal(enabled, false);
  assert.match(html(), /role="status"/); assert.equal(enabled, true);
  value = await read(); loaded = true;
  assert.match(html(), /Daily report/);
  assert.doesNotMatch(html(), /Unrelated|Archived/);
  const automation = elements(view(true)).find(node => node.props.title === 'Daily report')!;
  (automation.props.onClick as (event: { currentTarget: object }) => void)({ currentTarget: {} });
  assert.equal(opened[0], 'Daily report');
  entries = []; value = await read();
  assert.ok(html().includes(i18n.t('projectAgent.workPanel.automationEmpty')));
  error = true;
  assert.ok(html().includes(i18n.t('resources.readFailed')));
  assert.ok(!html().includes(i18n.t('projectAgent.workPanel.automationEmpty')));
  const errorChild = elements(view(true)).find(node => node.props.message === i18n.t('resources.readFailed'))!;
  (errorChild.props.retry as () => void)();
  const panel = BotWorkPanel({ ...props, onOpenAutomations: (_trigger: object, automationId?: string) => { opened.push(automationId); } });
  const openButton = elements(panel).find(node => node.type === 'button'
    && Array.isArray(node.props.children) && node.props.children.includes(i18n.t('projectAgent.workPanel.automationsAndWatches')))!;
  (openButton.props.onClick as (event: { currentTarget: object }) => void)({ currentTarget: {} });
  assert.equal(retries, 1);
  assert.deepEqual(opened, ['Daily report', undefined]);
});

test('automation disclosure revalidates missed changes after either close and scopes late responses to their reader', async () => {
  type Cleanup = (() => void) | undefined;
  type Automation = { definition: { automationId: string; name: string; workspacePath: string; status: string } };
  const fields: unknown[] = [];
  const effects: (() => void)[] = [];
  let cursor = 0;
  const same = (before: readonly unknown[], after: readonly unknown[]) =>
    before.length === after.length && before.every((value, index) => Object.is(value, after[index]));
  // Commit the production effect callbacks after each render, with dependency tracking and cleanup.
  const react = {
    useState<T>(initial: T) {
      const index = cursor++;
      if (!(index in fields)) fields[index] = initial;
      return [fields[index], (value: T) => { fields[index] = value; }];
    },
    useMemo<T>(get: () => T, deps: readonly unknown[]) {
      const index = cursor++;
      const entry = fields[index] as { deps: readonly unknown[]; value: T } | undefined;
      if (entry && same(entry.deps, deps)) return entry.value;
      const value = get();
      fields[index] = { deps, value };
      return value;
    },
    useEffect(effect: () => Cleanup, deps: readonly unknown[]) {
      const index = cursor++;
      const entry = fields[index] as { deps: readonly unknown[]; cleanup: Cleanup } | undefined;
      if (entry && same(entry.deps, deps)) return;
      effects.push(() => { entry?.cleanup?.(); fields[index] = { deps, cleanup: effect() }; });
    },
    useSyncExternalStore<T>(_subscribe: unknown, read: () => T) { return read(); },
  };
  const subscriptions = new Set<() => void>();
  const requests: { path: string; resolve: (items: Automation[]) => void }[] = [];
  const clientApi = {
    automationsList: ({ workspacePath }: { workspacePath: string }) =>
      new Promise<Automation[]>(resolve => requests.push({ path: workspacePath, resolve })),
    onAutomationsChanged(callback: () => void) {
      subscriptions.add(callback);
      return () => { subscriptions.delete(callback); };
    },
  };
  const hooks = load<typeof import('../../ui/resources/useResourceState')>('../../ui/resources/useResourceState.ts', {
    react, './resourceState': resourceState,
  });
  const { BotWorkPanel, props } = loadPanel({
    react: { ...react, useId: () => 'panel', useLayoutEffect: noop, useRef: (current: unknown) => ({ current }) },
    '../../clientApi': { clientApi }, '../../ui/resources/useResourceState': hooks,
  });
  const child = elements(BotWorkPanel(props)).find(node => node.props.workspacePath === '/repo/nested' && 'active' in node.props)!;
  const component = child.type as (props: Record<string, unknown>) => ReactElement;
  fields.length = 0;
  effects.length = 0;
  const firstPath = '/repo/nested', nextPath = '/repo/other';
  const item = (name: string, status = 'active', workspacePath = firstPath): Automation =>
    ({ definition: { automationId: name, name, status, workspacePath } });
  const render = (active = true, workspacePath = firstPath) => {
    cursor = 0;
    const element = component({ ...child.props, active, workspacePath });
    for (const effect of effects.splice(0)) effect();
    return element as Node;
  };
  const html = (workspacePath?: string) => renderToStaticMarkup(render(true, workspacePath));
  const resolve = async (request: number, items: Automation[]) => {
    requests[request]!.resolve(items);
    await new Promise<void>(done => setImmediate(done));
  };
  const notify = () => { for (const subscription of subscriptions) subscription(); };

  render();
  assert.deepEqual([requests.length, subscriptions.size], [1, 1]);
  await resolve(0, [item('Daily report')]);
  assert.match(html(), /Daily report/);
  assert.equal(requests.length, 1, 'receiving the first snapshot must not trigger another load');

  notify();
  const afterChange = [item('Daily report', 'archived'), item('Weekly summary')];
  assert.deepEqual([requests.length, subscriptions.size], [2, 1]);
  assert.match(html(), /Daily report/, 'the prior snapshot remains visible during refresh');
  await resolve(1, afterChange);
  assert.match(html(), /Weekly summary/);

  render(false);
  assert.equal(subscriptions.size, 0);
  const afterPanelClose = [item('Weekly summary', 'archived'), item('Monthly review')];
  notify();
  assert.equal(requests.length, 2);
  render();
  assert.deepEqual([requests.length, subscriptions.size], [3, 1]);
  await resolve(2, afterPanelClose);
  assert.match(html(), /Monthly review/);
  assert.doesNotMatch(html(), /Weekly summary/);

  notify();
  assert.equal(requests.length, 4);
  assert.doesNotMatch(html(nextPath), /Monthly review/);
  assert.equal(subscriptions.size, 1);
  assert.deepEqual(requests.map(request => request.path), [firstPath, firstPath, firstPath, firstPath, nextPath]);
  await resolve(4, [item('Other workspace', 'active', nextPath)]);
  await resolve(3, [item('Late old response')]);
  assert.match(html(nextPath), /Other workspace/);
  assert.doesNotMatch(html(nextPath), /Late old response/);
  assert.equal(requests.length, 5);
});

test('hook reads only while open and discards old responses on workspace, session, refresh and close transitions', async () => {
  const timers = new Map<number, () => Promise<void>>();
  let timerId = 0;
  let cursor = 0;
  const state: unknown[] = [];
  const effects: { deps: unknown[]; cleanup: (() => void) | undefined }[] = [];
  let effectCursor = 0;
  const requests: { owner: string; refresh?: true; resolve: (result: WorkPanelGitStatus) => void }[] = [];
  const { useBotWorkPanelGitStatus } = load<typeof import('../state/useBotWorkPanelGitStatus')>('../state/useBotWorkPanelGitStatus.ts', {
    react: {
      useRef(initial: unknown) {
        const index = cursor++;
        if (!(index in state)) state[index] = { current: initial };
        return state[index];
      },
      useState(initial: unknown) {
        const index = cursor++;
        if (!(index in state)) state[index] = initial;
        return [state[index], (next: unknown) => { state[index] = typeof next === 'function' ? next(state[index]) : next; }];
      },
      useEffect(effect: () => (() => void) | undefined, deps: unknown[]) {
        const index = effectCursor++;
        const previous = effects[index];
        if (previous && deps.every((value, index) => Object.is(value, previous.deps[index]))) return;
        previous?.cleanup?.();
        effects[index] = { deps, cleanup: effect() || undefined };
      },
    },
    './botGitRefresh': { BOT_GIT_REFRESH: 'git-refresh' },
    '../../clientApi': { clientApi: { projectAgentReadGitStatus: ({ workspaceId, refresh }: { workspaceId: string; refresh?: true }) => new Promise<WorkPanelGitStatus>(resolve => requests.push({ owner: workspaceId, refresh, resolve })) } },
  }, { window: new EventTarget(), setTimeout: (callback: () => Promise<void>) => { timers.set(++timerId, callback); return timerId; }, clearTimeout: (id: number) => timers.delete(id) });
  const render = (owner: string, open: boolean, revision = 'running') => { cursor = 0; effectCursor = 0; return useBotWorkPanelGitStatus(owner, `/${owner}`, open, revision); };
  const start = () => { const next = [...timers.values()]; assert.equal(next.length, 1); timers.clear(); return next[0]!(); };
  render('a', false); assert.equal(timers.size, 0);
  render('a', true); const a = start();
  const none = render('b', true); assert.equal(none.status, undefined);
  const b = start(); requests[1]!.resolve(status); await b;
  requests[0]!.resolve({ ...status, branch: 'wrong' }); await a;
  assert.equal(render('b', true).status?.branch, status.branch);
  assert.equal(timers.size, 0);
  render('b', true, 'done'); const completed = start();
  render('b', true, 'done').reload(); render('b', true, 'done'); const manual = start();
  requests[3]!.resolve({ ...status, branch: 'fresh' }); await manual;
  requests[2]!.resolve({ ...status, branch: 'stale' }); await completed;
  assert.equal(render('b', true, 'done').status?.branch, 'fresh');
  render('b', true, 'done').reload(); render('b', true, 'done'); const closing = start();
  assert.equal(render('b', false, 'done').status, undefined);
  requests[4]!.resolve(status); await closing;
  assert.equal(render('b', false, 'done').status, undefined);
  assert.deepEqual(requests.map(request => request.owner), ['a', 'b', 'b', 'b', 'b']);
  assert.deepEqual(requests.map(request => request.refresh), [undefined, undefined, undefined, true, true]);
  assert.equal(timers.size, 0);
});
