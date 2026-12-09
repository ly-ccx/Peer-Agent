import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import ts from 'typescript';
function moduleFrom(file: string, modules: Record<string, unknown>) {
  const exports: any = {};
  runInNewContext(ts.transpileModule(readFileSync(new URL(file, import.meta.url), 'utf8'), {
    compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX },
  }).outputText, { exports, require(id: string) { if (id in modules) return modules[id]; throw Error(id); } });
  return exports;
}
const jsx = { jsx: (type: any, props: any) => ({ type, props }), jsxs: (type: any, props: any) => ({ type, props }) };
function find(node: any, type: string): any {
  if (Array.isArray(node)) return node.map(child => find(child, type)).find(Boolean);
  if (!node || typeof node !== 'object') return;
  return node.type === type ? node : find(node.props?.children, type);
}

test('explicit embedded task scene keeps the child conversation and has no nested modal or visible Workbench', async () => {
  const effects: (() => any)[] = [], calls: string[] = [];
  const scene = moduleFrom('./ConversationScene.tsx', {
    react: {
      memo: (component: unknown) => component,
      useCallback: (callback: unknown) => callback,
      useMemo: (factory: () => unknown) => factory(),
      useState: (value: any) => [value, () => {}],
      useEffect: (effect: () => any) => effects.push(effect),
    },
    'react/jsx-runtime': jsx, '../../app/components/Drawer': { Drawer: 'drawer' },
    '../../app/components/deferredPanels': { ChatSurface: 'chat', WorkbenchPanel: 'workbench' }, '../../clientApi': { clientApi: {
      llmListProviders: async () => { calls.push('read-providers'); return []; }, getSettings: async () => { calls.push('read-settings'); return {}; },
    } },  '../../workbench/WorkbenchContext': { WorkbenchProvider: 'workbench-provider' },
    '../conversation/BotDocumentPreview': { BotDocumentPreview: 'document-preview' }, '../../ui/icons': { PeerIcon: 'icon' },
  });
  const task = { sessionId: 'work', planId: 'plan' };
  const tree = scene.ConversationSceneDrawer({ embedded: true, active: false, workspaceId: 'A', workspacePath: '/synthetic/project', conversationId: 'child',
    title: 'Task', i18n: { t: (key: string) => key }, isZh: false, task, onClose() {} });
  assert.equal(find(tree, 'drawer'), undefined); assert.equal(find(tree, 'workbench'), undefined);
  assert.equal(find(tree, 'chat').props.conversationId, 'child');
  assert.equal(find(tree, 'workbench-provider').props.layoutHost, 'local');
  assert.equal(find(tree, 'workbench-provider').props.isPageActive, false);
  assert.equal(find(tree, 'chat').props.isPageActive, false);
  assert.equal(find(tree, 'chat').props.showComposer, false);
  assert.equal(find(tree, 'chat').props.showHeader, true);
  assert.deepEqual(find(tree, 'document-preview').props.task, task);

  const cleanups = effects.map(effect => effect()); await Promise.resolve();
  assert.deepEqual(calls.sort(), ['read-providers', 'read-settings']); cleanups.forEach(fn => fn?.());

  const seamlessTree = scene.ConversationSceneDrawer({ embedded: true, seamless: true, active: true, isLive: true, workspaceId: 'A', workspacePath: '/synthetic/project', conversationId: 'child',
    conversationRevision: 'running:1', title: 'Task', i18n: { t: (key: string) => key }, isZh: false, task, onClose() {} });
  assert.equal(find(seamlessTree, 'header'), undefined);
  assert.equal(find(seamlessTree, 'chat').props.showHeader, false);
  assert.equal(find(seamlessTree, 'chat').props.showComposer, false);
  assert.equal(find(seamlessTree, 'chat').props.externalStreaming, true);
  assert.equal(find(seamlessTree, 'chat').props.conversationRevision, 'running:1');
});

test('task Evidence stays in the same reading surface and only selects the original EvidenceRef', () => {
  const view = moduleFrom('./EvidencePreview.tsx', {
    react: { useState: () => ['original-evidence', () => {}], useRef: () => ({ current: null }), useLayoutEffect() {} },
    'react/jsx-runtime': jsx, '../../app/components/Drawer': { Drawer: 'drawer' }, '../../ui/icons': { PeerIcon: 'icon' },
    '../../workbench/ResourceWorkspaceContext': { useResourceWorkspace: () => ({}) },
    '../conversation/EvidenceList': { EvidenceList: 'list' }, './EvidenceView': { EvidenceView: 'evidence' },
  });
  const tree = view.EvidencePreview({ refs: ['original-evidence'], i18n: { t: (key: string) => key } });
  assert.equal(find(tree, 'drawer'), undefined);
  assert.equal(find(tree, 'evidence').props.evidence.evidenceRef, 'original-evidence');
});

test('task file navigation carries exact structured provenance and does not turn missing hints into a global search', () => {
  const opened: any[] = [], searched: any[] = [];
  const preview = moduleFrom('../conversation/BotDocumentPreview.tsx', {
    react: { useMemo: (factory: () => any) => factory(), useRef: (value: unknown) => ({ current: value }) }, 'react/jsx-runtime': jsx,
    '../../chat/components/markdown/DocumentPreviewContext': { DocumentPreviewContext: { Provider: 'provider' } },
    '../state/botResourceReference': { resolveBotResourceDisplay: (value: string) => value },
    '../../workbench/ResourceWorkspaceContext': {
      useResourceWorkspaceActions: () => ({
        openReference: (reference: unknown, options: unknown) => opened.push({ reference, options }),
        locate: (value: unknown) => searched.push(value),
      }),
      useResourcePreviewAccess: () => true,
    },
  });
  const task = { sessionId: 'work', planId: 'plan' };
  const fromDetail = { workspaceId: 'A', kind: 'reply', replyId: 'reply-id' };
  const tree = preview.BotDocumentPreview({ workspaceId: 'A', task, fromDetail, i18n: { locale: 'en' }, children: null });
  const adapter = tree.props.value;
  assert.equal(adapter.explicitFilePreview, true);
  adapter.open('guide.md', { hasAttribute: (name: string) => name === 'data-document-preview-open' }, 'reply-id');
  adapter.locate('guide.md');
  assert.equal(opened.length, 2); assert.equal(searched.length, 0);
  assert.deepEqual(opened[0].reference.task, task);
  assert.equal(opened[0].options.fromDetail, fromDetail);
  assert.equal(opened[0].options.fileClick.messageId, 'reply-id');
  assert.equal(opened[1].reference.workspaceId, 'A');
  assert.equal(opened[1].options.fromDetail, fromDetail);
  assert.equal(opened[1].options.fileClick, undefined);
});

test('only explicit inspection navigates the drawer, and restoring a parent does not push it again', () => {
  const slots: unknown[] = []; let index = 0;
  const calls: any[] = [];
  const pane = { ready: true, owner: { workspaceId: 'A' },
    showDetails: (next: unknown, source: unknown) => calls.push({ next, source }) };
  const effects: (() => void)[] = [];
  function enqueueEffect(effect: () => void, deps: readonly unknown[]) {
    const slot = index++, previous = slots[slot] as readonly unknown[] | undefined;
    if (!previous || deps.some((value, i) => !Object.is(value, previous[i]))) effects.push(effect);
    slots[slot] = deps;
  }
  const hooks = moduleFrom('./useBotDetailWorkspace.ts', {
    react: { useEffect: enqueueEffect, useLayoutEffect: enqueueEffect, useRef(initial: unknown) {
      const slot = index++; return slots[slot] ??= { current: initial };
    } },
    '../../workbench/ResourceWorkspaceContext': { useResourceWorkspace: () => pane },
    './botDetailReference': { botDetailReference: (workspaceId: string, _memory: unknown, inspect: unknown) => ({ workspaceId, inspect }) },
    '../../workbench/resourceDetailState': { resourceDetailKey: JSON.stringify },
  });
  let restored: unknown;
  const restore = (value: unknown) => { restored = value; };
  const render = (open: boolean, inspect: unknown) => {
    index = 0; const result = hooks.useBotDetailWorkspace('A', { open }, inspect, 'Detail', restore);
    effects.splice(0).forEach(effect => effect());
    return result;
  };
  render(false, null);
  assert.equal(render(true, null), null);
  assert.equal(calls.length, 0);
  const reply = { replyId: 'r' };
  render(true, reply);
  render(true, reply);
  assert.equal(calls.length, 1, 'workspace visibility alone is not an inspection intent');
  render(true, { replyId: 'r', fromReplyId: 'r', evidence: 'e' });
  assert.equal(calls[1].source.replyId, 'r');
  calls[0].next.restore();
  assert.equal(restored, reply);
  render(true, restored);
  assert.equal(calls.length, 2, 'restoring the parent leaves the popped trail intact');
  render(true, { ...reply });
  assert.equal(calls.length, 3, 'a fresh click can reopen the same reply as a root');
  assert.equal(calls[2].source, undefined);
});
