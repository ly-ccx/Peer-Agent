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
import * as matterDisplayState from '../state/matterDisplayState.ts';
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

test('work panel has two direct workbench entrances and opens history inline on demand', () => {
  const { BotWorkPanel } = load<typeof import('./BotWorkPanel')>('./BotWorkPanel.tsx', {
    '../state/useBotProjection': { useProjection: () => undefined },
    './ProjectionSurfaces': {},
    './QuietEventRow': { QuietContext: { Provider: 'provider' } },
    './QuietInspectorView': { QuietInspectorView: 'inspector', useQuietInspector: () => ({}) },
    react: { useContext: () => null, useId: () => 'panel', useLayoutEffect: noop, useEffect: noop, useMemo: (read: () => unknown) => read(),
      useRef: (value: unknown) => ({ current: value }), useState: (value: unknown) => [typeof value === 'function' ? value() : value, noop] },
    'react-dom': { createPortal: (node: unknown) => node }, '../state/useBotSwitchView': { useBotSwitchSlot: () => null },
    '../matter/MatterPrimitives': { MatterBadge: 'badge' }, '../matter/MatterWorkList': { MatterWorkList: () => null, WorkHistory: 'archive' },
    '../matter/collaboration': { matterQuickCancelRequest: () => ({}) },
    '../matter/MatterLedgerControls': { MatterLedgerControls: 'ledger' },
    '../matter/matterState': { useMatterList: () => ({ value: null }) }, './ArchivedWorkActions': {},
    '../../ui/resources/useResourceState': { useResourceRead: () => ({ value: null, error: null }) },
    '../../clientApi': { clientApi: {} },
    '../../app/state/desktopShortcuts': { useDesktopShortcuts: () => ({ bindings: { toggleDrawer: { accelerator: 'P' } } }),
      displayShortcut: (value: string) => value },
    '../../ui/icons': icons, '../../chat/state/compositionGuard': {}, '../../app/components/interactionLayers': {},
    '../../app/hooks/useInteractionLayer': { useInteractionLayer: noop }, '../../app/state/visualMotion': {},
    '../../workbench/ResourceWorkspaceContext': { useResourceWorkspace: () => null, useResourceWorkspaceOwner: () => null },
    '../state/matterDisplayState': matterDisplayState,
    '../state/botWorkPanelState': workPanelState, '../styles/bot-work-panel.css': {},
    '../../chat/components/markdown/inlineCanvasRelay': { closeInlineCanvasRelay: noop, useInlineCanvasRelay: () => null },
    '../../chat/components/markdown/RichMediaBlocks': { InlineCanvasPopout: () => null },
  });
  const shortcuts: string[] = [];
  const all = elements(BotWorkPanel({
    workspaceId: 'bot', workIndex: indexBotWork([], true), messages: [], headerTarget: null, i18n,
    selectedMatterId: null, onOpenMatter: noop, onOpenAutomations: () => shortcuts.push('routines'),
    onOpenDocuments: () => shortcuts.push('pages'), onRefreshWork: async () => {}, obligationGrants: [], children: null,
    onOpenTask: noop, onOpenBlocker: noop, onOpenCard: noop, onOpenGrant: noop, onOpenBot: noop,
  }));
  const section = all.find(node => node.props.className === 'bot-work-panel-foundation');
  assert.ok(section);
  const entries = elements(section).filter(node => node.type === 'button');
  assert.equal(entries.length, 2);
  for (const button of entries) (button.props.onClick as (event: { currentTarget: object }) => void)({ currentTarget: {} });
  assert.deepEqual(shortcuts, ['pages', 'routines']);
  assert.equal(all.find(node => node.type === 'archive')?.props.open, false);
});

test('zero matters show an honest empty state above a closed 178-record archive', () => {
  const { MatterWorkList, WorkHistory } = load<typeof import('../matter/MatterWorkList')>('../matter/MatterWorkList.tsx', {
    react: { useEffect: noop, useState: (value: unknown) => [typeof value === 'function' ? value() : value, noop] },
    '../../ui/icons': { ...icons, CraftedObjectIcon: ({ kind }: { kind: string }) => jsxRuntime.jsx('svg', { 'data-crafted-kind': kind }) },
    '../conversation/BotWorkSessionRow': { BotWorkSessionRow: ({ row }: { row: { sessionId: string } }) =>
      jsxRuntime.jsx('button', { 'data-session-id': row.sessionId }) },
    '../state/botWorkPanelState': workPanelState,
    '../state/useBotProjection': { useProjection: () => undefined },
  });
  const history = workPanelState.workPanelGroups(null, indexBotWork(
    Array.from({ length: 178 }, (_, index) => readDrawerSession({ sessionId: `old-${index}`, title: 'Old task', status: 'failed' })!), true));
  const empty = renderToStaticMarkup(MatterWorkList({ matters: [], current: [], count: 0, available: true,
    active: false, loading: false, selectedId: null, unread: new Set(), i18n, onOpen: noop }));
  assert.match(empty, /0 项活跃/);
  assert.match(empty, /当前没有活跃任务书/);
  const archive = (open: boolean) => renderToStaticMarkup(WorkHistory({ rows: history.closed, open, loading: false, unavailable: false,
    headingRef: null, searchRef: null, onToggle: noop, i18n, onChoose: noop, renderActions: () => null, renderClassic: () => null }));
  assert.match(archive(false), /历史与归档.*178/);
  assert.doesNotMatch(archive(false), /data-session-id/);
  assert.equal((archive(true).match(/data-session-id/g) ?? []).length, 178);
});
