import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import { isGlobalBotProfile, type BotInputDeliveryRead } from '@peer-agent/protocol';
import * as jsxRuntime from 'react/jsx-runtime';
import type { ReactElement } from 'react';
import ts from 'typescript';
import { DEFAULT_SHORTCUT_SNAPSHOT } from '../../../../electron/shared/desktop-shortcuts.mjs';

type ConversationChild = ReactElement<{
  workspaceId?: string;
  blocker?: BotInputDeliveryRead['deliveryBlocker'];
}>;

test('conversation siblings keep distinct identities while loading, recovering and changing bots', () => {
  const initialDelivery: BotInputDeliveryRead = {};
  const conversation = {
    status: 'loading', viewRows: [], rows: [], messages: [], inputDelivery: initialDelivery,
    recovery: { state: { ready: true, pending: [], received: [], sending: [] }, session: {
      edit() {}, subscribe() { return () => {}; }, getSnapshot() { return { draft: {} }; },
    } },
  };
  const components = new Map<string, () => null>();
  const component = (name: string) => {
    if (!components.has(name)) components.set(name, () => null);
    return components.get(name)!;
  };
  const dependencies: Record<string, unknown> = {
    react: {
      useEffect() {}, useCallback: (fn: unknown) => fn, useMemo: (read: () => unknown) => read(),
      useSyncExternalStore(_subscribe: () => void, read: () => unknown) { return read(); },
      useRef: (current: unknown) => ({ current }), useState: (value: unknown) => [value, () => {}],
    },
    'react-dom': { createPortal: (child: ReactElement, target: unknown) => ({ child, target }) },
    'react/jsx-runtime': jsxRuntime,
    '@peer-agent/protocol': { isGlobalBotProfile },
    '../../app/state/desktopShortcuts': {
      useDesktopShortcuts: () => DEFAULT_SHORTCUT_SNAPSHOT,
      useDesktopShortcutHandler() {},
      displayShortcut: (accelerator: string) => accelerator,
    },
    './BrowserEvidenceLink': { BrowserEvidenceContext: { Provider: component('EvidenceProvider') } },
    './GlobalConciergeContext': { GlobalConciergeContext: { Provider: component('ConciergeProvider') } },
    './DirectToolApprovalCards': { useDirectToolApprovalCards: () => [], DirectToolApprovalCards: component('DirectToolApprovalCards') },
    '../state/useBotSwitchView': { useSelectedBotSwitchView: () => ({ slot: null }) },
    '../state/useBotProjection': { useBotProjection: () => undefined, ProjectionContext: {Provider:component('ProjectionProvider')} },
    '../state/useBotConversation': { useBotConversation: () => conversation },
    '../botChannelBadge': { botAvatarRuntimeProps: () => ({ executorKind: 'peer', runtimeManifestId: null }) },
    '../botChannelCatalog': { useBotRuntimeEntries: () => [] },
    '../state/useObligationGrants': { useObligationGrants: () => ({ grants: [], error: null, submittingId: null, confirm() {}, reject() {}, retry() {} }) },
    '../state/botActivityState': { replyDetailsRow: () => null },
    '../state/useReplyDetailsRow': { useReplyDetailsRow: () => ({ row: null, loading: false }) },
    '../state/taskConversationState': { taskConversationContext: () => null },
    '../botCatParts': { resolveCatTheme: () => ({ accent: '#55bac7' }) },
    './BotInputContext': { BotInputContext: { Provider: component('Provider') } },
    '../../chat/components/markdown/inlineCanvasRelay': { CanvasWorkspaceContext: { Provider: component('CanvasProvider') } },
  };
  const exports: Record<string, any> = {};
  const source = readFileSync(new URL('./BotConversation.tsx', import.meta.url), 'utf8');
  runInNewContext(ts.transpileModule(source, { compilerOptions: {
    module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX,
  } }).outputText, {
    exports,
    require(id: string) {
      if (id in dependencies) return dependencies[id];
      return new Proxy({}, { get: (_target, name) => component(String(name)) });
    },
  });

  const render = (workspaceId: string, surfaces: {
    taskWorkspace?: ReactElement;
    matterPane?: ReactElement;
    projectMaterialsTarget?: object;
  } = {}) => {
    const { taskWorkspace, matterPane, projectMaterialsTarget } = surfaces;
    const mounted = exports.BotConversation({ workspaceId, ...surfaces, profile: {}, modelControls: { views: {} },
      avatar: { kind: 'generated', color: 'lake' }, i18n: { locale: 'zh-CN', t: (key: string) => key } });
    assert.equal(mounted.key, `${workspaceId}:0`);
    const canvas = mounted.type(mounted.props);
    assert.equal(canvas.type, component('CanvasProvider'));
    const tree = canvas.props.children;
    assert.equal(tree.type, component('EvidenceProvider'));
    const [materials, provider] = tree.props.children.props.children.props.children;
    if (projectMaterialsTarget) {
      assert.equal(materials.target, projectMaterialsTarget);
      assert.equal(materials.child.type, component('BotProjectMaterials'));
      assert.equal(materials.child.props.workspaceId, workspaceId);
    } else {
      assert.equal(materials, undefined);
    }
    assert.equal(provider.type, component('ProjectionProvider'));
    const panel = provider.props.children;
    assert.equal(panel.type, component('BotWorkPanel'), 'one stable panel layout owns the conversation');
    const [convo, matter, task] = panel.props.children;
    assert.equal(matter, matterPane);
    assert.equal(task, taskWorkspace);
    assert.equal(convo.type, 'div', 'one stable conversation container owns the thread and composer');
    assert.equal(convo.props.className, 'bot-convo');
    assert.equal(convo.props.style['--bot-message-accent'], '#55bac7');
    assert.equal(convo.props.hidden, Boolean(taskWorkspace || matterPane));
    const children = convo.props.children.filter((child: unknown) =>
      child !== null && typeof child === 'object') as ConversationChild[];
    const keys = children.flatMap(child => child.key === null ? [] : [child.key]);
    assert.equal(new Set(keys).size, keys.length, 'React cannot reconcile siblings with duplicate keys');
    const delivery = children.find(child => child.type === component('BotInputDeliveryControl'));
    assert.equal(delivery?.props.workspaceId, workspaceId);
    assert.equal(delivery?.props.blocker, conversation.inputDelivery.deliveryBlocker ?? null);
    return {
      thread: children.find(child => child.type === component('BotMessageList'))?.key,
      composer: children.find(child => child.type === component('BotConversationComposer'))?.key,
    };
  };

  const loading = render('first-bot');
  assert.ok(loading.thread); assert.ok(loading.composer);
  conversation.status = 'ready';
  assert.deepEqual(render('first-bot'), loading, 'loading completion preserves both surfaces');
  conversation.inputDelivery = { deliveryBlocker: {
    stage: 'lease', errorCode: 'LEASE_HELD_BY_OTHER', pendingCount: 1, leaseOwnerSurface: 'tui',
    heldByOtherHost: true, updatedAt: '2026-12-02T00:00:00Z', suggestedActions: ['take_over'],
  } };
  assert.deepEqual(render('first-bot'), loading, 'the delivery blocker preserves both surfaces');
  conversation.inputDelivery = { deliveryBlocker: null };
  assert.deepEqual(render('first-bot'), loading, 'clearing the delivery blocker preserves both surfaces');
  conversation.status = 'error';
  assert.equal(render('first-bot').composer, loading.composer, 'read failure preserves the draft surface');
  conversation.status = 'ready';
  assert.deepEqual(render('first-bot'), loading, 'retry restores one thread with its original identity');
  const pane = jsxRuntime.jsx('article', {});
  assert.deepEqual(render('first-bot', { taskWorkspace: pane }), loading, 'task workspace keeps the same hidden thread and composer');
  assert.deepEqual(render('first-bot', { matterPane: pane }), loading, 'Matter keeps the same hidden thread and composer');
  assert.deepEqual(render('first-bot', { projectMaterialsTarget: {} }), loading, 'the materials portal preserves the thread and composer');
  const next = render('second-bot');
  assert.notEqual(next.thread, loading.thread);
  assert.notEqual(next.composer, loading.composer, 'draft identity remains scoped to its bot');
});
