import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import { isGlobalBotProfile } from '@peer-agent/protocol';
import * as jsxRuntime from 'react/jsx-runtime';
import type { ReactElement } from 'react';
import ts from 'typescript';

test('an engine switch stays on the active conversation across bot remounts', () => {
  let selection: { workspaceId: string; id: string; focus: boolean } | undefined;
  let inContent = false;
  const seen: unknown[][] = [];
  const components = new Map<string, () => null>();
  const component = (name: string) => {
    if (!components.has(name)) components.set(name, () => null);
    return components.get(name)!;
  };
  const conversation = {
    status: 'ready', viewRows: [], rows: [], messages: [], inputDelivery: {}, hasOlder: false,
    generating: false, stopping: false, detached: false, cardsError: false, refreshError: false,
    catchUpRequired: false, deliveryVerified: true, stopError: false, followRequestId: 0,
    readingIdentity: 'peer-dev', historyRevision: 0, canRememberReading: false, actionsReady: true,
    olderError: false, runtimeRecovery: null, recoveryAttention: false,
    threadRuntime: {
      conversationId: 'live',
      lockedRuntime: {
        handoffOrigin: {
          sourceConversationId: 'root', sourceTitle: '旧对话', sourceInstanceId: 'peer-builtin',
          packBytes: 128, createdAt: '2026-12-08T00:00:00.000Z',
        },
      },
    },
    recovery: { state: { ready: true, pending: [], received: [], sending: [] }, session: {
      edit() {}, subscribe() { return () => {}; }, getSnapshot() { return { draft: {} }; },
    } },
    reload() {}, resumeLatest() {}, locateMessage() {}, rememberReading() {}, loadOlder() {},
    retry() {}, discardPending() {}, restorePendingToDraft() { return { ok: true }; },
  };
  const dependencies: Record<string, unknown> = {
    react: {
      useEffect() {}, useLayoutEffect() {}, useCallback: (fn: unknown) => fn, useMemo: (read: () => unknown) => read(),
      useSyncExternalStore(_subscribe: () => void, read: () => unknown) { return read(); },
      useRef: (current: unknown) => ({ current }),
      useState(initial: unknown) {
        if (inContent) return [initial, () => {}];
        if (initial === 0) return [0, () => {}];
        return [selection, (next: unknown) => {
          selection = typeof next === 'function' ? (next as (value: unknown) => typeof selection)(selection) : next as typeof selection;
        }];
      },
    },
    'react-dom': { createPortal: (child: ReactElement, target: unknown) => ({ child, target }) },
    'react/jsx-runtime': jsxRuntime,
    '@peer-agent/protocol': {
      isGlobalBotProfile, BOT_CONTEXT_BOUNDARY_KIND: 'context_boundary',
      generateAvatar: () => ({ kind: 'generated', color: 'lake' }),
    },
    '../../app/state/desktopShortcuts': {
      useDesktopShortcuts: () => ({ bindings: { newConversation: { accelerator: 'Meta+N' } } }),
      useDesktopShortcutHandler() {},
      displayShortcut: (accelerator: string) => accelerator,
    },
    './DirectToolApprovalCards': { useDirectToolApprovalCards: () => [], DirectToolApprovalCards: component('DirectToolApprovalCards') },
    '../state/useBotSwitchView': { BotSwitchScope: { Provider: component('SwitchProvider') }, useSelectedBotSwitchView: () => ({ slot: null }) },
    '../state/useBotConversation': { useBotConversation: (...args: unknown[]) => { seen.push(args); return conversation; } },
    '../botChannelBadge': { botAvatarRuntimeProps: () => ({ executorKind: 'peer', runtimeManifestId: null }) },
    '../botChannelCatalog': { useBotRuntimeEntries: () => [] },
    '../state/useObligationGrants': { useObligationGrants: () => ({ grants: [], error: null, submittingId: null, confirm() {}, reject() {}, retry() {} }) },
    '../state/botActivityState': { replyDetailsRow: () => null },
    '../state/useReplyDetailsRow': { useReplyDetailsRow: () => ({ row: null, loading: false }) },
    '../state/taskConversationState': { taskConversationContext: () => null },
    '../botCatParts': { resolveCatTheme: () => ({ accent: '#55bac7' }) },
    './BotInputContext': { BotInputContext: { Provider: component('InputProvider') } },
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

  const profile = { agentConversationId: 'root', activeConversationId: 'live', workspaceId: 'peer-dev', displayName: 'peer-dev', avatar: { kind: 'generated', color: 'lake' } };
  const props = {
    workspaceId: 'peer-dev', profile, modelControls: { views: {}, path: '/tmp/peer-dev' },
    avatar: { kind: 'generated', color: 'lake' }, label: 'peer-dev', i18n: { locale: 'zh-CN', t: (key: string) => key },
    workIndex: {}, selectedMatterId: null, onOpenMatter() {}, onLocateSession() {}, onOpenAutomations() {},
    onOpenManagement() {}, onTaskConversation() {}, onRefreshWork() {},
  };
  type Mounted = {
    type?: (props: unknown) => unknown;
    props?: { children?: Mounted; activeConversationId?: string };
    key?: string;
  };
  const contentOf = (mounted: Mounted) => mounted.props?.children?.props ? mounted.props.children : mounted;
  const render = () => contentOf(exports.BotConversation(props));

  const first = render();
  assert.equal(first.props?.activeConversationId, 'live');
  assert.equal(first.key, 'live:0');
  selection = undefined;
  const remounted = render();
  assert.equal(remounted.props?.activeConversationId, 'live', 'switching bots remounts onto the active conversation');
  assert.equal(remounted.key, 'live:0');

  inContent = true;
  assert.equal(typeof remounted.type, 'function');
  const opened = remounted.type?.(remounted.props);
  inContent = false;
  assert.equal(seen.at(-1)?.[3], 'live');
  const links: { props?: { origin?: { sourceConversationId?: string }; onOpen?: (id: string) => void } }[] = [];
  const walk = (node: unknown, seen = new Set<object>()) => {
    if (!node || typeof node !== 'object' || seen.has(node)) return;
    seen.add(node);
    const element = node as { props?: Record<string, unknown> };
    const props = element.props;
    if (!props) return;
    if (props.origin && typeof props.onOpen === 'function') links.push(element);
    for (const value of Object.values(props)) {
      if (Array.isArray(value)) value.forEach(child => walk(child, seen));
      else walk(value, seen);
    }
  };
  walk(opened);
  assert.equal(links.length, 1);
  links[0].props?.onOpen?.('root');
  const original = render();
  assert.equal(original.props?.activeConversationId, undefined, 'viewing the archived root is temporary');
  assert.equal(original.key, 'peer-dev:0');
  links[0].props?.onOpen?.('live');
  const returned = render();
  assert.equal(returned.props?.activeConversationId, 'live');
  assert.equal(returned.key, 'live:0');
});
