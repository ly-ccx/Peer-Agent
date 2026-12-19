import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import type { ReactElement, ReactNode } from 'react';
import * as jsxRuntime from 'react/jsx-runtime';
import ts from 'typescript';
import { createI18n } from '@peer-agent/i18n';
import * as workPanelState from '../state/botWorkPanelState.ts';
import { indexBotWork } from '../state/botWorkState.ts';

const requireDesktop = createRequire(new URL('../../../../package.json', import.meta.url));
const { parse: parseCss } = createRequire(requireDesktop.resolve('vite/package.json'))('postcss');

type ElementNode = ReactElement<{ children?: ReactNode; [key: string]: unknown }>;

function elements(node: ReactNode): ElementNode[] {
  if (Array.isArray(node)) return node.flatMap(elements);
  if (node === null || typeof node !== 'object' || !('props' in node)) return [];
  const element = node as ElementNode;
  return [element, ...elements(element.props.children)];
}

interface MotionWatcher {
  readonly finish: () => void;
  readonly cancelled: () => boolean;
}

function mountBotWorkPanel(
  initialWidth: number,
  initialProps: { readonly widePreference?: boolean } = {},
  list: unknown = null,
  projection: unknown = undefined,
) {
  const calls: string[] = [];
  let width = initialWidth;
  let observerCallback: (() => void) | null = null;
  let activeProps = { ...initialProps };

  const states: unknown[] = [];
  const refs: Array<{ current: unknown }> = [];
  const layoutEffects: Array<{ deps?: readonly unknown[]; fn: () => void | (() => void); cleanup?: () => void }> = [];
  const effects: Array<{ deps?: readonly unknown[]; fn: () => void | (() => void); cleanup?: () => void }> = [];
  let stateIndex = 0;
  let refIndex = 0;
  let layoutIndex = 0;
  let effectIndex = 0;
  let pendingUpdate = false;
  let flushing = false;
  let tree: ReactNode = null;

  const motionWatchers: MotionWatcher[] = [];
  const stageNode = {
    getBoundingClientRect: () => ({ width }),
  };
  const panelNode = {
    contains: () => false,
    removeAttribute: () => {},
    getAnimations: () => [{ finished: new Promise(() => {}), ready: Promise.resolve(), cancel() {} }],
  };
  const scrimNode = {
    getAnimations: () => [{ finished: new Promise(() => {}), ready: Promise.resolve(), cancel() {} }],
  };
  const triggerNode = { focus: () => {} };
  const closeButtonNode = { focus: () => {} };

  const depsChanged = (prev?: readonly unknown[], next?: readonly unknown[]) => {
    if (!prev || !next || prev.length !== next.length) return true;
    return prev.some((value, index) => !Object.is(value, next[index]));
  };

  const icons = { PeerIcon: ({ name }: { name: string }) => jsxRuntime.jsx('svg', { 'data-icon': name }) };
  const noop = () => {};
  const i18n = createI18n('zh-CN');
  const emptyWork = indexBotWork([], true);

  const exports: Record<string, any> = {};
  const source = readFileSync(new URL('./BotWorkPanel.tsx', import.meta.url), 'utf8');
  runInNewContext(ts.transpileModule(source, {
    compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX },
  }).outputText, {
    exports,
    window: { innerWidth: 1400 },
    document: { activeElement: null, body: {} },
    requestAnimationFrame: () => 1,
    cancelAnimationFrame: noop,
    ResizeObserver: class {
      callback: () => void;
      constructor(callback: () => void) {
        this.callback = callback;
        observerCallback = callback;
      }
      observe() {}
      disconnect() {
        if (observerCallback === this.callback) observerCallback = null;
      }
    },
    require(id: string) {
      if (id === '../state/useBotProjection') return { useProjection: () => projection };
      if (id === './ProjectionSurfaces') return { Receipt: 'projection-receipt' };
      if (id === "./QuietEventRow") return { QuietContext: { Provider: "provider" } };
      if (id === "./QuietInspectorView") return { useQuietInspector: () => ({}) };
      if (id === 'react/jsx-runtime') return jsxRuntime;
      if (id === 'react') {
        return {
          useId: () => 'work-panel-id',
          useMemo: (read: () => unknown) => read(),
          useRef: (initial: unknown) => {
            const idx = refIndex++;
            if (!(idx in refs)) refs[idx] = { current: initial };
            return refs[idx]!;
          },
          useState: (initial: unknown) => {
            const idx = stateIndex++;
            if (!(idx in states)) states[idx] = typeof initial === 'function' ? (initial as () => unknown)() : initial;
            const setState = (next: unknown) => {
              const prev = states[idx];
              const value = typeof next === 'function' ? (next as (cur: unknown) => unknown)(prev) : next;
              if (!Object.is(prev, value)) {
                states[idx] = value;
                pendingUpdate = true;
              }
            };
            return [states[idx], setState];
          },
          useLayoutEffect: (fn: () => void | (() => void), deps?: readonly unknown[]) => {
            const idx = layoutIndex++;
            const prev = layoutEffects[idx];
            if (!prev || depsChanged(prev.deps, deps)) {
              layoutEffects[idx] = { deps, fn, cleanup: prev?.cleanup };
            }
          },
          useEffect: (fn: () => void | (() => void), deps?: readonly unknown[]) => {
            const idx = effectIndex++;
            const prev = effects[idx];
            if (!prev || depsChanged(prev.deps, deps)) {
              effects[idx] = { deps, fn, cleanup: prev?.cleanup };
            }
          },
        };
      }
      if (id === 'react-dom') return { createPortal: (node: unknown) => node };
      if (id === '../state/useBotSwitchView') return { useBotSwitchSlot: () => null };
      if (id === '../matter/MatterWorkList') return { MatterWorkList: () => null, WorkHistory: () => null };
      if (id === '../matter/collaboration') return { matterQuickCancelRequest: () => ({}) };
      if (id === '../matter/MatterLedgerControls') return { MatterLedgerControls: 'ledger-controls' };
      if (id === '../matter/matterState') return { useMatterList: () => ({ value: list, loading: false, error: null, reload: async () => {}, loadMore: async () => {} }) };
      if (id === './ArchivedWorkActions') return { ArchivedWorkActions: () => null, ClassicWorkHistory: () => null };
      if (id === '../../ui/resources/useResourceState') return { useResourceRead: (_key: string, read: () => Promise<unknown>, enabled: boolean) => {
        if (enabled) void read();
        return { value: enabled ? { matter: {} } : null, snapshot: () => ({ loaded: false }) };
      } };
      if (id === '../../clientApi') return { clientApi: { projectMatter: async ({ method }: { method: string }) => { calls.push(method); return { ok: true }; } } };
      if (id === '../../app/state/desktopShortcuts') return { useDesktopShortcuts: () => ({ bindings: { toggleDrawer: { accelerator: 'P' } } }), displayShortcut: (value: string) => value };
      if (id === '../../ui/icons') return icons;
      if (id === '../../chat/state/compositionGuard') return { isImeKey: () => false };
      if (id === '../../app/components/interactionLayers') return { interactionLayers: { topInteractive: () => false } };
      if (id === '../../app/hooks/useInteractionLayer') return { useInteractionLayer: noop };
      if (id === '../../app/state/visualMotion') {
        return {
          watchVisualMotion: (_animations: unknown[], onFinish: () => void) => {
            let cancelled = false;
            const watcher: MotionWatcher = {
              finish: () => {
                if (cancelled) return;
                onFinish();
                flush();
              },
              cancelled: () => cancelled,
            };
            motionWatchers.push(watcher);
            return {
              cancel: () => { cancelled = true; },
              finish: watcher.finish,
            };
          },
        };
      }
      if (id === '../../workbench/ResourceWorkspaceContext') return { useResourceWorkspaceOwner: () => null };
      if (id === '../state/botWorkPanelState') return workPanelState;
      if (id === '../styles/bot-work-panel.css') return {};
      if (id === '../../chat/components/markdown/inlineCanvasRelay') return { closeInlineCanvasRelay: noop, useInlineCanvasRelay: () => null };
      if (id === '../../chat/components/markdown/RichMediaBlocks') return { InlineCanvasPopout: () => null };
      throw new Error(`Unexpected module: ${id}`);
    },
  });

  function renderOnce() {
    stateIndex = 0;
    refIndex = 0;
    layoutIndex = 0;
    effectIndex = 0;
    pendingUpdate = false;
    tree = exports.BotWorkPanel({
      workspaceId: 'bot-1',
      workIndex: emptyWork,
      messages: [],
      headerTarget: null,
      i18n,
      selectedMatterId: null,
      widePreference: activeProps.widePreference,
      onWidePreference: (value: boolean) => {
        if (activeProps.widePreference !== undefined) {
          activeProps = { ...activeProps, widePreference: value };
          pendingUpdate = true;
        }
      },
      onOpenMatter: noop,
      onOpenAutomations: noop,
      onRefreshWork: async () => {},
      obligationGrants: [],
      onOpenTask: noop,
      onOpenBlocker: noop,
      onOpenCard: noop,
      onOpenGrant: noop,
      onOpenBot: noop,
      children: null,
    });

    // Bind DOM element refs from the rendered React tree.
    const nodes = elements(tree);
    const root = nodes.find(node => node.props.className === 'bot-main-body bot-work-layout');
    const aside = nodes.find(node => node.type === 'aside' && node.props.className === 'bot-work-panel');
    const scrim = nodes.find(node => node.props.className === 'bot-work-panel-scrim');
    const toggle = nodes.find(node => typeof node.props.className === 'string' && node.props.className.includes('bot-work-panel-toggle'));
    const close = nodes.find(node => node.props.className === 'matter-icon-button');
    if (root && typeof root.props.ref === 'object' && root.props.ref) (root.props.ref as { current: unknown }).current = stageNode;
    if (aside && typeof aside.props.ref === 'object' && aside.props.ref) (aside.props.ref as { current: unknown }).current = panelNode;
    if (scrim && typeof scrim.props.ref === 'object' && scrim.props.ref) (scrim.props.ref as { current: unknown }).current = scrimNode;
    if (toggle && typeof toggle.props.ref === 'object' && toggle.props.ref) (toggle.props.ref as { current: unknown }).current = triggerNode;
    if (close && typeof close.props.ref === 'object' && close.props.ref) (close.props.ref as { current: unknown }).current = closeButtonNode;
  }

  function runEffects(list: Array<{ deps?: readonly unknown[]; fn: () => void | (() => void); cleanup?: () => void }>, ran: Set<unknown>) {
    for (const entry of list) {
      if (ran.has(entry.fn)) continue;
      ran.add(entry.fn);
      entry.cleanup?.();
      const nextCleanup = entry.fn();
      entry.cleanup = typeof nextCleanup === 'function' ? nextCleanup : undefined;
    }
  }

  const executedLayout = new Set<unknown>();
  const executedEffects = new Set<unknown>();

  function flush() {
    if (flushing) return;
    flushing = true;
    try {
      for (let pass = 0; pass < 12; pass += 1) {
        renderOnce();
        runEffects(layoutEffects, executedLayout);
        runEffects(effects, executedEffects);
        if (!pendingUpdate) break;
      }
    } finally {
      flushing = false;
    }
  }

  flush();

  const findNodes = () => {
    const all = elements(tree);
    return {
      layout: all.find(node => node.props.className === 'bot-main-body bot-work-layout')!,
      aside: all.find(node => node.type === 'aside' && node.props.className === 'bot-work-panel')!,
      scrim: all.find(node => node.props.className === 'bot-work-panel-scrim') ?? null,
      toggle: all.find(node => typeof node.props.className === 'string' && node.props.className.includes('bot-work-panel-toggle'))!,
      close: all.find(node => node.props.className === 'matter-icon-button')!,
    };
  };

  return {
    calls,
    get nodes() {
      return findNodes();
    },
    motionWatchers,
    resize(nextWidth: number) {
      width = nextWidth;
      assert.ok(observerCallback, 'ResizeObserver must be registered');
      observerCallback();
      flush();
    },
    clickToggle() {
      (findNodes().toggle.props.onClick as () => void)();
      flush();
    },
    clickClose() {
      (findNodes().close.props.onClick as () => void)();
      flush();
    },
  };
}

test('BotWorkPanel clears paintedMode synchronously on wide -> narrow passive breakpoint collapse without ghost fade', () => {
  const harness = mountBotWorkPanel(1000, { widePreference: true });

  assert.equal(harness.nodes.layout.props['data-work-panel-wide'], true);
  assert.equal(harness.nodes.layout.props['data-work-panel-open'], true);
  assert.equal(harness.nodes.aside.props['data-motion-open'], true);
  assert.equal(harness.nodes.aside.props.hidden, false);
  assert.equal(harness.motionWatchers.length, 0);

  // Expanding ResourceWorkspace shrinks .bot-work-layout below the 740px breakpoint.
  harness.resize(620);

  assert.equal(harness.nodes.layout.props['data-work-panel-wide'], false);
  assert.equal(harness.nodes.layout.props['data-work-panel-open'], false);
  assert.equal(harness.nodes.toggle.props['aria-expanded'], false);
  assert.equal(harness.nodes.aside.props['data-motion-open'], false);
  assert.equal(harness.nodes.aside.props['data-layout-snap'], 'true');
  assert.equal(harness.nodes.aside.props.hidden, true, 'passive breakpoint collapse must hide immediately without lingering wide paintedMode');
  assert.equal(harness.nodes.scrim, null, 'passive collapse must not mount the compact scrim');
  assert.equal(harness.motionWatchers.length, 0, 'passive collapse must not start a 170ms fade-out animation');
});

test('BotWorkPanel active close in wide mode preserves normal exit transition until animation finishes', () => {
  const harness = mountBotWorkPanel(1000);
  harness.clickToggle();
  assert.equal(harness.nodes.aside.props['data-motion-open'], true);
  assert.equal(harness.nodes.aside.props.hidden, false);

  harness.clickClose();
  assert.equal(harness.nodes.layout.props['data-work-panel-wide'], true);
  assert.equal(harness.nodes.aside.props['data-motion-open'], false);
  assert.equal(harness.nodes.aside.props['data-layout-snap'], undefined);
  assert.equal(harness.nodes.aside.props.hidden, false, 'explicit close keeps the panel painted during its CSS exit');
  assert.equal(harness.motionWatchers.length, 1);

  harness.motionWatchers[0]!.finish();
  assert.equal(harness.nodes.aside.props.hidden, true);
});

test('BotWorkPanel compact overlay open and explicit close preserve scrim and exit transition', () => {
  const harness = mountBotWorkPanel(620);
  assert.equal(harness.nodes.aside.props.hidden, true);

  harness.clickToggle();
  assert.equal(harness.nodes.layout.props['data-work-panel-wide'], false);
  assert.equal(harness.nodes.aside.props['data-motion-open'], true);
  assert.equal(harness.nodes.aside.props.hidden, false);
  assert.equal(harness.nodes.scrim?.props['data-motion-open'], true);

  harness.clickClose();
  assert.equal(harness.nodes.aside.props['data-motion-open'], false);
  assert.equal(harness.nodes.aside.props['data-layout-snap'], undefined);
  assert.equal(harness.nodes.aside.props.hidden, false);
  assert.equal(harness.nodes.scrim?.props['data-motion-open'], false);
  assert.equal(harness.motionWatchers.length, 1);

  harness.motionWatchers[0]!.finish();
  assert.equal(harness.nodes.aside.props.hidden, true);
  assert.equal(harness.nodes.scrim, null);
});

test('BotWorkPanel cancels an in-progress wide exit immediately if the container drops below 740px mid-transition', () => {
  const harness = mountBotWorkPanel(1000);
  harness.clickToggle();
  harness.clickClose();
  assert.equal(harness.motionWatchers.length, 1);
  assert.equal(harness.nodes.aside.props.hidden, false);

  harness.resize(620);
  assert.equal(harness.motionWatchers[0]!.cancelled(), true);
  assert.equal(harness.motionWatchers.length, 1, 'no new exit watcher should be scheduled after breakpoint drop');
  assert.equal(harness.nodes.aside.props.hidden, true);
});

test('bot-work-panel.css snaps stale wide panels below 740px and disables transition on data-layout-snap', () => {
  const source = readFileSync(new URL('../styles/bot-work-panel.css', import.meta.url), 'utf8');
  const root = parseCss(source);
  let narrowWideRule: Map<string, string> | null = null;
  let snapRule: Map<string, string> | null = null;

  root.walkRules((rule: { selector: string; parent?: { type?: string; name?: string; params?: string }; walkDecls: (fn: (decl: { prop: string; value: string; parent: unknown }) => void) => void }) => {
    const selector = rule.selector.replace(/\s+/g, ' ').trim();
    const decls = new Map<string, string>();
    rule.walkDecls((decl) => {
      if (decl.parent === rule) decls.set(decl.prop, decl.value);
    });
    if (
      rule.parent?.type === 'atrule'
      && rule.parent.name === 'container'
      && rule.parent.params?.includes('width < 740px')
      && selector.includes('.bot-work-panel[data-work-panel-wide="true"]')
    ) {
      narrowWideRule = decls;
    }
    if (selector === '.bot-work-panel[data-layout-snap="true"]') {
      snapRule = decls;
    }
  });

  assert.ok(narrowWideRule, 'Missing @container (width < 740px) guard for stale wide panel');
  assert.equal((narrowWideRule as Map<string, string>).get('display'), 'none');
  assert.equal((narrowWideRule as Map<string, string>).get('transition'), 'none');
  assert.ok(snapRule, 'Missing .bot-work-panel[data-layout-snap="true"] rule');
  assert.equal((snapRule as Map<string, string>).get('transition'), 'none');
});

test('waiting matters stay in the overview list without a second read or a pinned ledger', () => {
  const matter = { matterId: 'm57', number: 57, title: '复核', revision: 1, status: 'waiting',
    lifecycleState: 'waiting_input', waitingOn: 'parent_bot', needsYou: false, lastEffectiveChangeAt: '2026-12-12T00:31:00Z' };
  const panel = mountBotWorkPanel(1200, { widePreference: true }, {
    active: [matter], activeCount: 1, needsYou: [], delivered: [], cancelled: [],
  });
  const nodes = elements(panel.nodes.aside);
  assert.equal(panel.nodes.aside.props.hidden, false);
  assert.ok(nodes.some(node => Array.isArray(node.props.matters) && node.props.matters[0]?.matterNumber === 57));
  assert.ok(!nodes.some(node => node.type === 'ledger-controls' || node.props.className === 'matter-thin-ledger'
    || node.props.className === 'matter-thin-status' || node.props.children === '等待外部确认'));
  assert.ok(!panel.calls.includes('get'));
});

test('BotWorkPanel keeps rich MatterWorkList when v10 projection is active and never floods panel with flat historical receipts', () => {
  const activeMatter = {
    matterId: 'm-active',
    number: 21,
    title: '恢复 Frost v2 工作现场',
    revision: 3,
    status: 'active',
    lifecycleState: 'working',
    needsYou: false,
    lastEffectiveChangeAt: '2026-12-17T06:00:00Z',
  };
  const historicalItems = Array.from({ length: 12 }, (_, idx) => ({
    matterId: `m-hist-${idx + 1}`,
    number: idx + 1,
    semanticCode: idx % 2 === 0 ? 'delivered' : 'cancelled',
    display: { zh: `#${idx + 1} 历史任务 · 已交付`, en: `#${idx + 1} Historical · Delivered` },
    timeline: { status: 'acked', messageId: `msg-${idx + 1}` },
    verification: { status: 'passed', deliveryValidity: 'valid', l1: 'passed', l2: 'passed', reasonCodes: [] },
    finalization: { status: 'completed', summary: '完成' },
    actionIds: [],
  }));
  const actionableItem = {
    matterId: 'm-retry-fin',
    number: 22,
    semanticCode: 'finalization_failed',
    display: { zh: '#22 收尾重投 · 结果汇报未完成', en: '#22 Retry · Finalization failed' },
    timeline: { status: 'none' },
    verification: { status: 'passed', deliveryValidity: 'valid', l1: 'passed', l2: 'passed', reasonCodes: [] },
    finalization: { status: 'failed' },
    actionIds: ['act-fin-22'],
  };
  const panel = mountBotWorkPanel(
    1200,
    { widePreference: true },
    { active: [activeMatter], activeCount: 1, needsYou: [], delivered: [], cancelled: [] },
    {
      active: true,
      locale: 'zh',
      snapshot: { items: [...historicalItems, actionableItem], attempts: [], rail: [] },
      actions: [{ actionId: 'act-fin-22', kind: 'retry_finalization', enabled: true, display: { zh: '重试汇报', en: 'Retry' } }],
    },
  );
  const nodes = elements(panel.nodes.aside);
  const workList = nodes.find(node => Array.isArray(node.props.matters));
  assert.ok(workList, 'MatterWorkList must remain mounted when projection is active');
  assert.equal((workList.props.matters as Array<{ matterNumber?: number; title?: string }>)[0]?.matterNumber, 21);
  assert.equal((workList.props.matters as Array<{ matterNumber?: number; title?: string }>)[0]?.title, '恢复 Frost v2 工作现场');
  const receiptCards = nodes.filter(node => node.type === 'projection-receipt');
  assert.equal(receiptCards.length, 1, 'Only actionable retry_finalization/reconcile items should mount a compact Receipt');
  assert.equal((receiptCards[0]?.props.item as { matterId?: string } | undefined)?.matterId, 'm-retry-fin');
});
