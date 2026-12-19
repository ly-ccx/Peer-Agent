import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import { createElement, type ReactNode } from 'react';
import * as react from 'react';
import * as jsxRuntime from 'react/jsx-runtime';
import { renderToStaticMarkup } from 'react-dom/server';
import ts from 'typescript';
import type { I18nRuntime } from '@peer-agent/i18n';
import type { BotCapabilitiesState, BotMountedMcpItem, BotMountedSkillItem } from './state/useBotCapabilities.ts';

function PeerIcon({ name, size }: { name: string; size?: number }) {
  return createElement('svg', { className: 'peer-icon', 'data-icon': name, width: size ?? 16, height: size ?? 16 });
}

function loadPopoverModule() {
  const compiled = ts.transpileModule(readFileSync(new URL('./BotCapabilitiesPopover.tsx', import.meta.url), 'utf8'), {
    compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX, target: ts.ScriptTarget.ES2022 },
  }).outputText;
  const exports: {
    BotCapabilitiesPopoverView?: (props: {
      mode: 'bot' | 'inherited';
      botName: string;
      capabilities: BotCapabilitiesState;
      i18n: I18nRuntime;
      popoverId: string;
      onManage?: () => void;
      onRetry: () => void;
    }) => ReactNode;
    BotCapabilitiesButton?: (props: {
      mode: 'bot' | 'inherited';
      botName: string;
      capabilities: BotCapabilitiesState;
      i18n: I18nRuntime;
      onOpenDrawerCapabilities?: (trigger?: HTMLButtonElement | null) => void;
      onAdjustOnBot?: () => void;
    }) => ReactNode;
  } = {};
  runInNewContext(compiled, {
    exports,
    require(id: string) {
      if (id === 'react') return react;
      if (id === 'react/jsx-runtime') return jsxRuntime;
      if (id === '../app/components/Overlay') return { Overlay: () => null };
      if (id === '../ui/icons') return { PeerIcon };
      if (id.endsWith('.css')) return {};
      throw new Error(`Unexpected import ${id}`);
    },
  });
  assert.equal(typeof exports.BotCapabilitiesPopoverView, 'function');
  assert.equal(typeof exports.BotCapabilitiesButton, 'function');
  return {
    BotCapabilitiesPopoverView: exports.BotCapabilitiesPopoverView!,
    BotCapabilitiesButton: exports.BotCapabilitiesButton!,
  };
}

const { BotCapabilitiesPopoverView: View, BotCapabilitiesButton: TriggerButton } = loadPopoverModule();

function runtime(locale: 'zh-CN' | 'en-US'): I18nRuntime {
  const zh = locale === 'zh-CN';
  const dict: Record<string, string> = {
    'projectAgent.capabilities.title': zh ? '已配置的能力' : 'Mounted Capabilities',
    'projectAgent.capabilities.inheritedTitle': zh ? '继承自「{bot}」' : 'Inherited from "{bot}"',
    'projectAgent.capabilities.loading': zh ? '正在读取能力列表…' : 'Loading capabilities…',
    'projectAgent.capabilities.badge.unhealthy': zh ? '连接异常' : 'Unhealthy',
    'projectAgent.capabilities.badge.untrusted': zh ? '未信任' : 'Untrusted',
  };
  return {
    locale,
    t: (key, values) => {
      let text = dict[key] ?? key;
      for (const [name, value] of Object.entries(values ?? {})) text = text.replaceAll(`{${name}}`, String(value));
      return text;
    },
    localize: (fallback) => fallback,
    capabilityName: () => '',
    capabilityDescription: () => '',
  };
}

function skill(skillId: string, name: string): BotMountedSkillItem {
  return {
    skillId, name, description: '', scope: 'global', defaultEnabled: true, effectiveEnabled: true, overridden: false,
  };
}

function mcp(id: string, name: string, patch: Partial<BotMountedMcpItem> = {}): BotMountedMcpItem {
  return {
    id, name, description: '', transport: 'stdio', toolsCount: 2, visibleToolsCount: 2, tools: [],
    healthStatus: 'ready', trusted: true, defaultEnabled: true, effectiveEnabled: true, overridden: false,
    ...patch,
  };
}

function state(patch: Partial<BotCapabilitiesState> = {}): BotCapabilitiesState {
  return {
    loading: false,
    saving: false,
    error: '',
    skills: [],
    mcps: [],
    builtins: [],
    mountedSkillCount: 0,
    mountedMcpCount: 0,
    mountedMcpToolCount: 0,
    mountedTotalCount: 0,
    hasOverrides: false,
    refresh: async () => {},
    toggleSkill: async () => {},
    toggleMcp: async () => {},
    resetOverrides: async () => {},
    ...patch,
  };
}

function render(props: Partial<Parameters<typeof View>[0]> = {}) {
  return renderToStaticMarkup(createElement(View, {
    mode: 'bot',
    botName: 'Peer',
    capabilities: state(),
    i18n: runtime('zh-CN'),
    popoverId: 'cap-popover',
    onManage: () => {},
    onRetry: () => {},
    ...props,
  }));
}

test('empty capabilities use a quiet explanation instead of a bare zero count', () => {
  const html = render();
  assert.match(html, /bot-cap-quiet-title/);
  assert.match(html, /暂未挂载自定义技能或 MCP 服务/);
  assert.match(html, /当前仅使用内置基础能力，可在机器人设置中按需启用技能与外部服务。/);
  assert.doesNotMatch(html, /0 项技能/);
  assert.doesNotMatch(html, /<p>/);
  assert.match(html, /bot-cap-foot-btn/);
  assert.match(html, /data-icon="chevronRight"/);
  assert.doesNotMatch(html, /arrowRight/);
  const english = render({ i18n: runtime('en-US') });
  assert.match(english, /No custom skills or MCP services mounted/);
  assert.match(english, /Using built-in capabilities only\. Enable skills or MCP servers in bot settings\./);
});

test('mounted capabilities show a count strip, warnings, and the first four names', () => {
  const html = render({
    capabilities: state({
      mountedSkillCount: 3,
      mountedMcpCount: 2,
      mountedMcpToolCount: 7,
      mountedTotalCount: 5,
      skills: [skill('review', '代码审阅'), skill('search', '文献检索'), skill('release', '发布前检查清单与变更说明归档')],
      mcps: [
        mcp('github', 'GitHub'),
        mcp('files', '本地文件'),
        mcp('lab', '实验服务', { trusted: false, healthStatus: 'failed' }),
      ],
    }),
  });
  assert.match(html, /bot-cap-stat-value">3</);
  assert.match(html, /bot-cap-stat-value">2</);
  assert.match(html, /bot-cap-stat-value">7</);
  assert.match(html, />技能</);
  assert.match(html, />MCP 服务</);
  assert.match(html, />工具</);
  assert.match(html, /data-icon="warning"/);
  assert.match(html, /实验服务/);
  assert.match(html, /未信任/);
  assert.match(html, /代码审阅/);
  assert.match(html, /文献检索/);
  assert.match(html, /发布前检查清单与变更说明归档/);
  assert.match(html, /GitHub/);
  assert.doesNotMatch(html, /本地文件/);
  assert.match(html, /还有 1 项…/);
  assert.equal(html.match(/bot-cap-preview-item/g)?.length, 4);
});

test('errors, loading, and inherited sessions stay on the quiet sheet', () => {
  const failed = render({ capabilities: state({ error: 'READ_FAILED' }) });
  assert.match(failed, /role="alert"/);
  assert.match(failed, /能力暂不可读/);
  assert.match(failed, /bot-cap-retry/);
  assert.doesNotMatch(failed, /bot-cap-quiet/);

  const loading = render({ capabilities: state({ loading: true }), i18n: runtime('en-US') });
  assert.match(loading, /role="status"/);
  assert.match(loading, /Loading capabilities…/);

  const inherited = render({ mode: 'inherited', botName: '研究助手' });
  assert.match(inherited, /bot-cap-popover-source/);
  assert.match(inherited, /继承自 研究助手/);
});

test('inherited trigger with zero capabilities uses 32x32 is-icon and drops static gray box chrome', () => {
  const emptyInherited = renderToStaticMarkup(createElement(TriggerButton, {
    mode: 'inherited',
    botName: '研究助手',
    capabilities: state({ mountedTotalCount: 0 }),
    i18n: runtime('zh-CN'),
  }));
  assert.match(emptyInherited, /class="bot-profile bot-cap-trigger is-icon is-inherited"/);
  assert.match(emptyInherited, /data-icon="agentFacet"/);
  assert.doesNotMatch(emptyInherited, /bot-cap-trigger-count/);

  const populatedInherited = renderToStaticMarkup(createElement(TriggerButton, {
    mode: 'inherited',
    botName: '研究助手',
    capabilities: state({ mountedTotalCount: 2, mountedSkillCount: 2 }),
    i18n: runtime('zh-CN'),
  }));
  assert.match(populatedInherited, /class="bot-profile bot-cap-trigger is-inherited"/);
  assert.doesNotMatch(populatedInherited, /\bis-icon\b/);
  assert.match(populatedInherited, /bot-cap-trigger-count">2</);

  const emptyBot = renderToStaticMarkup(createElement(TriggerButton, {
    mode: 'bot',
    botName: '研究助手',
    capabilities: state({ mountedTotalCount: 0 }),
    i18n: runtime('zh-CN'),
  }));
  assert.match(emptyBot, /class="bot-profile bot-cap-trigger is-icon"/);

  const css = readFileSync(new URL('./styles/bot-capabilities.css', import.meta.url), 'utf8');
  assert.doesNotMatch(css, /\.bot-cap-trigger\.is-inherited\b/);
});

test('capabilities popover css keeps the frost sheet borderless at the footer and uses Overlay positioning', () => {
  const css = readFileSync(new URL('./styles/bot-capabilities.css', import.meta.url), 'utf8');
  assert.match(css, /\.bot-cap-popover\s*\{[^}]*width:\s*288px;/);
  assert.doesNotMatch(css, /\.bot-cap-popover\s*\{[^}]*position:\s*absolute;/);
  assert.match(css, /\.pa-overlay--anchored\s*>\s*\.bot-cap-popover::before\s*\{[^}]*content:\s*none;/);
  assert.match(css, /\.bot-cap-popover-head\s*\{[^}]*border:\s*0;/);
  assert.match(css, /\.bot-cap-popover-head strong\s*\{[^}]*font-size:\s*12\.5px;/);
  assert.match(css, /\.bot-cap-popover-foot\s*\{[^}]*border:\s*0;/);
  assert.match(css, /\.bot-cap-foot-btn\s*\{[^}]*border:\s*0;/);
  assert.match(css, /\.bot-cap-foot-btn\s*\{[^}]*background:\s*transparent;/);
  assert.doesNotMatch(css, /\.bot-cap-foot-btn\s*\{[^}]*border:\s*1px/);
  assert.match(css, /outline:\s*var\(--ui-focus-width\)\s*solid\s*var\(--ui-focus-color\)/);
  assert.match(css, /@media \(prefers-reduced-motion:\s*reduce\)/);
  assert.doesNotMatch(css, /--azure-seal/);
  assert.doesNotMatch(css, /#[0-9a-fA-F]{3,8}/);
  assert.doesNotMatch(css, /content:\s*['"][^'"]*[▾▸→←✓×⚠]/);

  const matterSplit = readFileSync(new URL('./workspace/MatterSplit.tsx', import.meta.url), 'utf8');
  const matterCss = readFileSync(new URL('./styles/bot-matter.css', import.meta.url), 'utf8');
  assert.match(matterSplit, /<Overlay[\s\S]*panelClassName="matter-ledger-menu"/);
  assert.doesNotMatch(matterCss, /\.matter-ledger-menu\s*\{[^}]*position:\s*absolute;/);
});

test('BotCapabilitiesButton mounts popover through Overlay portal outside .bot-main-head, toggles cleanly, restores focus on Escape, and triggers manage callback', async () => {
  type Listener = (event: Record<string, any>) => void;
  const docListeners = new Map<string, Set<Listener>>();
  const winListeners = new Map<string, Set<Listener>>();
  const addListener = (map: Map<string, Set<Listener>>, type: string, listener: Listener) => {
    if (!map.has(type)) map.set(type, new Set());
    map.get(type)!.add(listener);
  };
  const removeListener = (map: Map<string, Set<Listener>>, type: string, listener: Listener) => {
    map.get(type)?.delete(listener);
  };

  class FakeElement {
    children: FakeElement[] = [];
    parentElement: FakeElement | null = null;
    isConnected = true;
    tabIndex: number;
    readonly tagName: string;
    props: Record<string, any>;
    className = '';
    id = '';
    style: Record<string, any> = {};
    offsetWidth = 288;
    offsetHeight = 180;
    private rect = { left: 950, right: 1238, top: 0, bottom: 39, width: 288, height: 39 };
    constructor(tagName: string, props: Record<string, any> = {}, children: unknown[] = []) {
      this.tagName = tagName;
      this.props = props;
      this.className = typeof props.className === 'string' ? props.className : '';
      this.id = typeof props.id === 'string' ? props.id : '';
      this.style = props.style ?? {};
      this.tabIndex = props.tabIndex !== undefined ? props.tabIndex : (tagName === 'BUTTON' ? 0 : -1);
      this.appendChildren(children);
    }
    appendChildren(items: unknown[]) {
      for (const item of items.flat(Infinity)) {
        if (item instanceof FakeElement) {
          item.parentElement = this;
          this.children.push(item);
        }
      }
    }
    contains(node: unknown): boolean {
      return node === this || this.children.some((child) => child.contains(node));
    }
    closest() { return null; }
    matches() { return false; }
    hasAttribute() { return false; }
    setAttribute() {}
    removeAttribute() {}
    querySelectorAll(): FakeElement[] {
      const out: FakeElement[] = [];
      const visit = (node: FakeElement) => {
        for (const child of node.children) {
          if (child.tabIndex >= 0) out.push(child);
          visit(child);
        }
      };
      visit(this);
      return out;
    }
    getClientRects() { return [this.rect]; }
    getBoundingClientRect() { return this.rect; }
    getAnimations() { return []; }
    addEventListener() {}
    removeEventListener() {}
    focus() { fakeDocument.activeElement = this; }
    find(predicate: (el: FakeElement) => boolean): FakeElement | null {
      if (predicate(this)) return this;
      for (const child of this.children) {
        const hit = child.find(predicate);
        if (hit) return hit;
      }
      return null;
    }
  }

  const body = new FakeElement('BODY');
  const header = new FakeElement('HEADER', { className: 'bot-main-head' });
  body.appendChildren([header]);

  const fakeDocument = {
    body,
    activeElement: body as FakeElement,
    addEventListener: (type: string, listener: Listener) => addListener(docListeners, type, listener),
    removeEventListener: (type: string, listener: Listener) => removeListener(docListeners, type, listener),
  };
  const fakeWindow = {
    innerWidth: 1280,
    innerHeight: 800,
    addEventListener: (type: string, listener: Listener) => addListener(winListeners, type, listener),
    removeEventListener: (type: string, listener: Listener) => removeListener(winListeners, type, listener),
  };

  // Minimal stateful React hook runtime supporting re-renders and layout/effect cleanup.
  interface Instance {
    fn: (props: Record<string, any>) => unknown;
    states: unknown[];
    refs: { current: unknown }[];
    effects: { deps: unknown[] | undefined; fn: () => void | (() => void); cleanup?: () => void }[];
    layoutEffects: { deps: unknown[] | undefined; fn: () => void | (() => void); cleanup?: () => void }[];
    idCounter: number;
    ids: string[];
  }
  const instances = new Map<string, Instance>();
  const mounted = new Set<string>();
  let currentInstance: Instance | null = null;
  let stateCursor = 0;
  let refCursor = 0;
  let effectCursor = 0;
  let layoutCursor = 0;
  let idCursor = 0;
  let rerender = () => {};

  const getInstance = (key: string, fn: (props: Record<string, any>) => unknown) => {
    let inst = instances.get(key);
    if (!inst || inst.fn !== fn) {
      inst = { fn, states: [], refs: [], effects: [], layoutEffects: [], idCounter: 0, ids: [] };
      instances.set(key, inst);
    }
    return inst;
  };
  const sameDeps = (a: unknown[] | undefined, b: unknown[] | undefined) =>
    Boolean(a && b && a.length === b.length && a.every((item, idx) => Object.is(item, b[idx])));

  let contextValue: unknown = null;
  const fakeReact = {
    Fragment: Symbol('Fragment'),
    createContext: () => ({ Provider: Symbol('Provider') }),
    useContext: () => contextValue,
    useId: () => {
      const inst = currentInstance!;
      if (inst.ids[idCursor] === undefined) inst.ids[idCursor] = `id-${++inst.idCounter}`;
      return inst.ids[idCursor++];
    },
    useRef: (initial: unknown) => {
      const inst = currentInstance!;
      if (inst.refs[refCursor] === undefined) inst.refs[refCursor] = { current: initial };
      return inst.refs[refCursor++];
    },
    useState: (initial: unknown) => {
      const inst = currentInstance!;
      const slot = stateCursor++;
      if (!(slot in inst.states)) inst.states[slot] = typeof initial === 'function' ? (initial as () => unknown)() : initial;
      const setState = (next: unknown) => {
        const value = typeof next === 'function' ? (next as (prev: unknown) => unknown)(inst.states[slot]) : next;
        if (!Object.is(inst.states[slot], value)) {
          inst.states[slot] = value;
          rerender();
        }
      };
      return [inst.states[slot], setState];
    },
    useCallback: <T>(fn: T) => fn,
    useLayoutEffect: (fn: () => void | (() => void), deps?: unknown[]) => {
      const inst = currentInstance!;
      const slot = layoutCursor++;
      const prev = inst.layoutEffects[slot];
      if (!prev || !sameDeps(prev.deps, deps)) {
        inst.layoutEffects[slot] = { deps, fn, cleanup: prev?.cleanup };
        (inst.layoutEffects[slot] as any).dirty = true;
      }
    },
    useEffect: (fn: () => void | (() => void), deps?: unknown[]) => {
      const inst = currentInstance!;
      const slot = effectCursor++;
      const prev = inst.effects[slot];
      if (!prev || !sameDeps(prev.deps, deps)) {
        inst.effects[slot] = { deps, fn, cleanup: prev?.cleanup };
        (inst.effects[slot] as any).dirty = true;
      }
    },
  };

  interface VNode { type: any; props: Record<string, any> }
  const jsx = (type: any, props: Record<string, any>): VNode => ({ type, props: props ?? {} });
  const portals: FakeElement[] = [];

  const elements = new Map<string, FakeElement>();
  const renderNode = (node: unknown, path: string): FakeElement[] => {
    if (node == null || typeof node === 'boolean' || typeof node === 'string' || typeof node === 'number') return [];
    if (Array.isArray(node)) return node.flatMap((child, idx) => renderNode(child, `${path}.${idx}`));
    if (node instanceof FakeElement) return [node];
    const vnode = node as VNode;
    if (vnode.type === fakeReact.Fragment) return renderNode(vnode.props.children, `${path}.f`);
    if (typeof vnode.type === 'symbol') {
      const prev = contextValue;
      contextValue = vnode.props.value;
      const out = renderNode(vnode.props.children, `${path}.p`);
      contextValue = prev;
      return out;
    }
    if (typeof vnode.type === 'function') {
      const key = `${path}:${vnode.type.name || 'fn'}`;
      mounted.add(key);
      const inst = getInstance(key, vnode.type);
      const prevInst = currentInstance;
      const prevCursors = [stateCursor, refCursor, effectCursor, layoutCursor, idCursor];
      currentInstance = inst;
      stateCursor = refCursor = effectCursor = layoutCursor = idCursor = 0;
      const out = vnode.type(vnode.props);
      currentInstance = prevInst;
      [stateCursor, refCursor, effectCursor, layoutCursor, idCursor] = prevCursors;
      return renderNode(out, key);
    }
    const hostKey = `${path}:${String(vnode.type)}`;
    const children = renderNode(vnode.props.children, hostKey);
    let el = elements.get(hostKey);
    if (!el || el.tagName !== String(vnode.type).toUpperCase()) {
      el = new FakeElement(String(vnode.type).toUpperCase(), vnode.props, children);
      elements.set(hostKey, el);
    } else {
      el.props = vnode.props;
      el.className = typeof vnode.props.className === 'string' ? vnode.props.className : '';
      el.id = typeof vnode.props.id === 'string' ? vnode.props.id : '';
      el.style = vnode.props.style ?? {};
      el.tabIndex = vnode.props.tabIndex !== undefined ? vnode.props.tabIndex : (el.tagName === 'BUTTON' ? 0 : -1);
      el.children = [];
      el.appendChildren(children);
    }
    if (vnode.props.ref) vnode.props.ref.current = el;
    return [el];
  };

  const modules: Record<string, any> = {
    react: fakeReact,
    'react/jsx-runtime': { jsx, jsxs: jsx, Fragment: fakeReact.Fragment },
    'react-dom': {
      createPortal: (node: unknown, container: FakeElement) => {
        const els = renderNode(node, 'portal');
        for (const el of els) {
          el.parentElement = container;
          portals.push(el);
        }
        return null;
      },
    },
    '../ui/icons': { PeerIcon: ({ name }: { name: string }) => jsx('svg', { 'data-icon': name }) },
    '../../chat/state/compositionGuard': { isImeKey: () => false },
    '../hooks/useMotionSettled': { useMotionSettled: () => true },
    './overlayCloseTarget': { overlayCloseTarget: () => ({}) },
    '../state/visualMotion': { watchVisualMotion: (_a: unknown, onDone: () => void) => { onDone(); return { finish: onDone, cancel() {} }; } },
  };
  const loadModule = (key: string, rel: string) => {
    const source = readFileSync(new URL(rel, import.meta.url), 'utf8');
    const code = ts.transpileModule(source, {
      compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX, target: ts.ScriptTarget.ES2022 },
    }).outputText;
    const modExports: Record<string, any> = {};
    runInNewContext(code, {
      exports: modExports,
      document: fakeDocument,
      window: fakeWindow,
      HTMLElement: FakeElement,
      Node: FakeElement,
      getComputedStyle: () => ({ display: 'flex', visibility: 'visible' }),
      requestAnimationFrame: (cb: () => void) => { cb(); return 1; },
      cancelAnimationFrame() {},
      require(id: string) {
        if (id in modules) return modules[id];
        if (id.endsWith('.css')) return {};
        throw new Error(`Unexpected import ${id} in ${rel}`);
      },
    });
    modules[key] = modExports;
    return modExports;
  };
  const interactionLayersMod = loadModule('./interactionLayers', '../app/components/interactionLayers.ts');
  modules['../components/interactionLayers'] = interactionLayersMod;
  loadModule('./focusScope', '../app/hooks/focusScope.ts');
  loadModule('../state/closePreparation', '../app/state/closePreparation.ts');
  loadModule('./anchoredOverlay', '../app/components/anchoredOverlay.ts');
  loadModule('../hooks/useInteractionLayer', '../app/hooks/useInteractionLayer.ts');
  loadModule('../hooks/useFocusScope', '../app/hooks/useFocusScope.ts');
  const overlayMod = loadModule('../app/components/Overlay', '../app/components/Overlay.tsx');
  assert.equal(typeof overlayMod.Overlay, 'function');
  const { BotCapabilitiesButton } = loadModule('./BotCapabilitiesPopover', './BotCapabilitiesPopover.tsx');

  let refreshCount = 0;
  let manageCount = 0;
  const caps = state({
    mountedSkillCount: 1,
    mountedMcpCount: 1,
    mountedMcpToolCount: 3,
    mountedTotalCount: 2,
    skills: [skill('review', '代码审阅')],
    mcps: [mcp('github', 'GitHub')],
    refresh: async () => { refreshCount += 1; },
  });

  let committing = false;
  let dirty = false;
  const commit = () => {
    if (committing) { dirty = true; return; }
    committing = true;
    try {
      do {
        dirty = false;
        const prevKeys = new Set(instances.keys());
        mounted.clear();
        portals.length = 0;
        header.children = renderNode(
          jsx(BotCapabilitiesButton, {
            mode: 'bot',
            botName: 'Peer',
            capabilities: caps,
            i18n: runtime('zh-CN'),
            onOpenDrawerCapabilities: () => { manageCount += 1; },
          }),
          'root',
        );
        header.children.forEach((child) => { child.parentElement = header; });
        body.children = [header, ...portals];
        for (const oldKey of prevKeys) {
          if (!mounted.has(oldKey)) {
            const old = instances.get(oldKey)!;
            old.layoutEffects.forEach((e) => e.cleanup?.());
            old.effects.forEach((e) => e.cleanup?.());
            instances.delete(oldKey);
          }
        }
        for (const inst of instances.values()) {
          for (const e of inst.layoutEffects) {
            if ((e as any).dirty) {
              e.cleanup?.();
              (e as any).dirty = false;
              e.cleanup = e.fn() || undefined;
            }
          }
          for (const e of inst.effects) {
            if ((e as any).dirty) {
              e.cleanup?.();
              (e as any).dirty = false;
              e.cleanup = e.fn() || undefined;
            }
          }
        }
      } while (dirty);
    } finally {
      committing = false;
    }
  };
  rerender = commit;
  commit();

  const findTrigger = () => header.find((el) => el.className.split(/\s+/).includes('bot-cap-trigger'))!;
  const findPopover = () => body.find((el) => el.className.split(/\s+/).includes('bot-cap-popover'));

  // 1. Open via trigger click -> mounts via Overlay portal into document.body (outside .bot-main-head).
  const trigger = findTrigger();
  assert.equal(trigger.props['aria-expanded'], false);
  assert.equal(findPopover(), null);
  trigger.focus();
  trigger.props.onClick();

  const popover = findPopover();
  assert.ok(popover, 'popover must mount in document.body');
  assert.equal(body.contains(popover), true);
  assert.equal(header.contains(popover), false, 'popover must escape .bot-main-head overflow:hidden');
  assert.equal(findTrigger().props['aria-expanded'], true);
  assert.equal(findTrigger().props['aria-controls'], popover.id);
  assert.equal(refreshCount, 1);
  assert.ok(typeof popover.style.top === 'number' && popover.style.top >= 40, `popover top ${popover.style.top} must sit below 40px header`);
  assert.ok(typeof popover.style.left === 'number' && popover.style.left >= 12 && popover.style.left + 288 <= 1280);

  // 2. Clicking trigger again: outside pointerdown ignores trigger, click toggles cleanly closed.
  const triggerNow = findTrigger();
  for (const listener of docListeners.get('pointerdown') ?? []) listener({ target: triggerNow });
  assert.ok(findPopover(), 'pointerdown on trigger must not dismiss before click toggle');
  triggerNow.props.onClick();
  assert.equal(findPopover(), null);
  assert.equal(findTrigger().props['aria-expanded'], false);

  // 3. Reopen and press Escape -> closes cleanly and restores focus to trigger button.
  findTrigger().focus();
  findTrigger().props.onClick();
  assert.ok(findPopover());
  assert.equal(fakeDocument.activeElement, findPopover());
  for (const listener of winListeners.get('keydown') ?? []) {
    listener({ key: 'Escape', defaultPrevented: false, preventDefault() {}, stopImmediatePropagation() {} });
  }
  assert.equal(findPopover(), null);
  assert.equal(fakeDocument.activeElement, findTrigger(), 'Escape must return focus to trigger button');

  // 4. Reopen and click footer manage button -> closes immediately and invokes manage callback with trigger ref.
  findTrigger().props.onClick();
  const manageBtn = findPopover()?.find((el) => el.className.includes('bot-cap-foot-btn'));
  assert.ok(manageBtn);
  manageBtn.props.onClick();
  assert.equal(findPopover(), null);
  assert.equal(manageCount, 1);

  // 5. Reopening and clicking manage again fires reliably a second time without dropping.
  findTrigger().props.onClick();
  const secondManageBtn = findPopover()?.find((el) => el.className.includes('bot-cap-foot-btn'));
  assert.ok(secondManageBtn);
  secondManageBtn.props.onClick();
  assert.equal(findPopover(), null);
  assert.equal(manageCount, 2);
});

test('BotCapabilitiesButton reliably invokes manage even when Overlay exit motion stays pending or is interrupted', () => {
  const docListeners = new Map<string, Set<(event: Record<string, any>) => void>>();
  const winListeners = new Map<string, Set<(event: Record<string, any>) => void>>();

  class FakeElement {
    children: FakeElement[] = [];
    parentElement: FakeElement | null = null;
    isConnected = true;
    tabIndex: number;
    readonly tagName: string;
    props: Record<string, any>;
    className = '';
    id = '';
    style: Record<string, any> = {};
    offsetWidth = 288;
    offsetHeight = 180;
    private rect = { left: 950, right: 1238, top: 0, bottom: 39, width: 288, height: 39 };
    constructor(tagName: string, props: Record<string, any> = {}, children: unknown[] = []) {
      this.tagName = tagName;
      this.props = props;
      this.className = typeof props.className === 'string' ? props.className : '';
      this.id = typeof props.id === 'string' ? props.id : '';
      this.style = props.style ?? {};
      this.tabIndex = props.tabIndex !== undefined ? props.tabIndex : (tagName === 'BUTTON' ? 0 : -1);
      this.appendChildren(children);
    }
    appendChildren(items: unknown[]) {
      for (const item of items.flat(Infinity)) {
        if (item instanceof FakeElement) {
          item.parentElement = this;
          this.children.push(item);
        }
      }
    }
    contains(node: unknown): boolean {
      return node === this || this.children.some((child) => child.contains(node));
    }
    closest() { return null; }
    matches() { return false; }
    hasAttribute() { return false; }
    setAttribute() {}
    removeAttribute() {}
    querySelectorAll(): FakeElement[] { return []; }
    getClientRects() { return [this.rect]; }
    getBoundingClientRect() { return this.rect; }
    getAnimations() { return [{}]; }
    addEventListener() {}
    removeEventListener() {}
    focus() { fakeDocument.activeElement = this; }
    find(predicate: (el: FakeElement) => boolean): FakeElement | null {
      if (predicate(this)) return this;
      for (const child of this.children) {
        const hit = child.find(predicate);
        if (hit) return hit;
      }
      return null;
    }
  }

  const body = new FakeElement('BODY');
  const header = new FakeElement('HEADER', { className: 'bot-main-head' });
  body.appendChildren([header]);
  const fakeDocument = {
    body,
    activeElement: body as FakeElement,
    addEventListener: (type: string, listener: (event: Record<string, any>) => void) => {
      if (!docListeners.has(type)) docListeners.set(type, new Set());
      docListeners.get(type)!.add(listener);
    },
    removeEventListener: (type: string, listener: (event: Record<string, any>) => void) => {
      docListeners.get(type)?.delete(listener);
    },
  };
  const fakeWindow = {
    innerWidth: 1280,
    innerHeight: 800,
    addEventListener: (type: string, listener: (event: Record<string, any>) => void) => {
      if (!winListeners.has(type)) winListeners.set(type, new Set());
      winListeners.get(type)!.add(listener);
    },
    removeEventListener: (type: string, listener: (event: Record<string, any>) => void) => {
      winListeners.get(type)?.delete(listener);
    },
  };

  interface Instance {
    fn: (props: Record<string, any>) => unknown;
    states: unknown[];
    refs: { current: unknown }[];
    effects: { deps: unknown[] | undefined; fn: () => void | (() => void); cleanup?: () => void }[];
    layoutEffects: { deps: unknown[] | undefined; fn: () => void | (() => void); cleanup?: () => void }[];
    idCounter: number;
    ids: string[];
  }
  const instances = new Map<string, Instance>();
  const mounted = new Set<string>();
  const elements = new Map<string, FakeElement>();
  const portals: FakeElement[] = [];
  let currentInstance: Instance | null = null;
  let stateCursor = 0;
  let refCursor = 0;
  let effectCursor = 0;
  let layoutCursor = 0;
  let idCursor = 0;
  let contextValue: unknown = null;
  let rerender = () => {};

  const sameDeps = (a: unknown[] | undefined, b: unknown[] | undefined) =>
    Boolean(a && b && a.length === b.length && a.every((item, idx) => Object.is(item, b[idx])));

  const fakeReact = {
    Fragment: Symbol('Fragment'),
    createContext: () => ({ Provider: Symbol('Provider') }),
    useContext: () => contextValue,
    useId: () => {
      const inst = currentInstance!;
      if (inst.ids[idCursor] === undefined) inst.ids[idCursor] = `id-${++inst.idCounter}`;
      return inst.ids[idCursor++];
    },
    useRef: (initial: unknown) => {
      const inst = currentInstance!;
      if (inst.refs[refCursor] === undefined) inst.refs[refCursor] = { current: initial };
      return inst.refs[refCursor++];
    },
    useState: (initial: unknown) => {
      const inst = currentInstance!;
      const slot = stateCursor++;
      if (!(slot in inst.states)) inst.states[slot] = typeof initial === 'function' ? (initial as () => unknown)() : initial;
      const setState = (next: unknown) => {
        const value = typeof next === 'function' ? (next as (prev: unknown) => unknown)(inst.states[slot]) : next;
        if (!Object.is(inst.states[slot], value)) {
          inst.states[slot] = value;
          rerender();
        }
      };
      return [inst.states[slot], setState];
    },
    useCallback: <T>(fn: T) => fn,
    useLayoutEffect: (fn: () => void | (() => void), deps?: unknown[]) => {
      const inst = currentInstance!;
      const slot = layoutCursor++;
      const prev = inst.layoutEffects[slot];
      if (!prev || !sameDeps(prev.deps, deps)) {
        inst.layoutEffects[slot] = { deps, fn, cleanup: prev?.cleanup };
        (inst.layoutEffects[slot] as any).dirty = true;
      }
    },
    useEffect: (fn: () => void | (() => void), deps?: unknown[]) => {
      const inst = currentInstance!;
      const slot = effectCursor++;
      const prev = inst.effects[slot];
      if (!prev || !sameDeps(prev.deps, deps)) {
        inst.effects[slot] = { deps, fn, cleanup: prev?.cleanup };
        (inst.effects[slot] as any).dirty = true;
      }
    },
  };

  interface VNode { type: any; props: Record<string, any> }
  const jsx = (type: any, props: Record<string, any>): VNode => ({ type, props: props ?? {} });
  const renderNode = (node: unknown, path: string): FakeElement[] => {
    if (node == null || typeof node === 'boolean' || typeof node === 'string' || typeof node === 'number') return [];
    if (Array.isArray(node)) return node.flatMap((child, idx) => renderNode(child, `${path}.${idx}`));
    if (node instanceof FakeElement) return [node];
    const vnode = node as VNode;
    if (vnode.type === fakeReact.Fragment) return renderNode(vnode.props.children, `${path}.f`);
    if (typeof vnode.type === 'symbol') {
      const prev = contextValue;
      contextValue = vnode.props.value;
      const out = renderNode(vnode.props.children, `${path}.p`);
      contextValue = prev;
      return out;
    }
    if (typeof vnode.type === 'function') {
      const key = `${path}:${vnode.type.name || 'fn'}`;
      mounted.add(key);
      let inst = instances.get(key);
      if (!inst || inst.fn !== vnode.type) {
        inst = { fn: vnode.type, states: [], refs: [], effects: [], layoutEffects: [], idCounter: 0, ids: [] };
        instances.set(key, inst);
      }
      const prevInst = currentInstance;
      const prevCursors = [stateCursor, refCursor, effectCursor, layoutCursor, idCursor];
      currentInstance = inst;
      stateCursor = refCursor = effectCursor = layoutCursor = idCursor = 0;
      const out = vnode.type(vnode.props);
      currentInstance = prevInst;
      [stateCursor, refCursor, effectCursor, layoutCursor, idCursor] = prevCursors;
      return renderNode(out, key);
    }
    const hostKey = `${path}:${String(vnode.type)}`;
    const children = renderNode(vnode.props.children, hostKey);
    let el = elements.get(hostKey);
    if (!el || el.tagName !== String(vnode.type).toUpperCase()) {
      el = new FakeElement(String(vnode.type).toUpperCase(), vnode.props, children);
      elements.set(hostKey, el);
    } else {
      el.props = vnode.props;
      el.className = typeof vnode.props.className === 'string' ? vnode.props.className : '';
      el.id = typeof vnode.props.id === 'string' ? vnode.props.id : '';
      el.style = vnode.props.style ?? {};
      el.children = [];
      el.appendChildren(children);
    }
    if (vnode.props.ref) vnode.props.ref.current = el;
    return [el];
  };

  // Deliberately never resolves watchVisualMotion synchronously to simulate real CSS exit animation.
  const modules: Record<string, any> = {
    react: fakeReact,
    'react/jsx-runtime': { jsx, jsxs: jsx, Fragment: fakeReact.Fragment },
    'react-dom': {
      createPortal: (node: unknown, container: FakeElement) => {
        const els = renderNode(node, 'portal');
        for (const el of els) {
          el.parentElement = container;
          portals.push(el);
        }
        return null;
      },
    },
    '../ui/icons': { PeerIcon: ({ name }: { name: string }) => jsx('svg', { 'data-icon': name }) },
    '../../chat/state/compositionGuard': { isImeKey: () => false },
    '../hooks/useMotionSettled': { useMotionSettled: () => true },
    './overlayCloseTarget': { overlayCloseTarget: () => ({}) },
    '../state/visualMotion': { watchVisualMotion: () => ({ finish() {}, cancel() {} }) },
  };
  const loadModule = (key: string, rel: string) => {
    const source = readFileSync(new URL(rel, import.meta.url), 'utf8');
    const code = ts.transpileModule(source, {
      compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX, target: ts.ScriptTarget.ES2022 },
    }).outputText;
    const modExports: Record<string, any> = {};
    runInNewContext(code, {
      exports: modExports,
      document: fakeDocument,
      window: fakeWindow,
      HTMLElement: FakeElement,
      Node: FakeElement,
      getComputedStyle: () => ({ display: 'flex', visibility: 'visible' }),
      requestAnimationFrame: (cb: () => void) => { cb(); return 1; },
      cancelAnimationFrame() {},
      require(id: string) {
        if (id in modules) return modules[id];
        if (id.endsWith('.css')) return {};
        throw new Error(`Unexpected import ${id} in ${rel}`);
      },
    });
    modules[key] = modExports;
    return modExports;
  };
  const interactionLayersMod = loadModule('./interactionLayers', '../app/components/interactionLayers.ts');
  modules['../components/interactionLayers'] = interactionLayersMod;
  loadModule('./focusScope', '../app/hooks/focusScope.ts');
  loadModule('../state/closePreparation', '../app/state/closePreparation.ts');
  loadModule('./anchoredOverlay', '../app/components/anchoredOverlay.ts');
  loadModule('../hooks/useInteractionLayer', '../app/hooks/useInteractionLayer.ts');
  loadModule('../hooks/useFocusScope', '../app/hooks/useFocusScope.ts');
  loadModule('../app/components/Overlay', '../app/components/Overlay.tsx');
  const { BotCapabilitiesButton } = loadModule('./BotCapabilitiesPopover', './BotCapabilitiesPopover.tsx');

  const triggers: unknown[] = [];
  let committing = false;
  let dirty = false;
  const commit = () => {
    if (committing) { dirty = true; return; }
    committing = true;
    try {
      do {
        dirty = false;
        const prevKeys = new Set(instances.keys());
        mounted.clear();
        portals.length = 0;
        header.children = renderNode(
          jsx(BotCapabilitiesButton, {
            mode: 'bot',
            botName: 'Peer',
            capabilities: state(),
            i18n: runtime('zh-CN'),
            onOpenDrawerCapabilities: (trigger?: unknown) => { triggers.push(trigger); },
          }),
          'root',
        );
        header.children.forEach((child) => { child.parentElement = header; });
        body.children = [header, ...portals];
        for (const oldKey of prevKeys) {
          if (!mounted.has(oldKey)) {
            const old = instances.get(oldKey)!;
            old.layoutEffects.forEach((e) => e.cleanup?.());
            old.effects.forEach((e) => e.cleanup?.());
            instances.delete(oldKey);
          }
        }
        for (const inst of instances.values()) {
          for (const e of inst.layoutEffects) {
            if ((e as any).dirty) { e.cleanup?.(); (e as any).dirty = false; e.cleanup = e.fn() || undefined; }
          }
          for (const e of inst.effects) {
            if ((e as any).dirty) { e.cleanup?.(); (e as any).dirty = false; e.cleanup = e.fn() || undefined; }
          }
        }
      } while (dirty);
    } finally {
      committing = false;
    }
  };
  rerender = commit;
  commit();

  const findTrigger = () => header.find((el) => el.className.split(/\s+/).includes('bot-cap-trigger'))!;
  const findPopover = () => body.find((el) => el.className.split(/\s+/).includes('bot-cap-popover'));

  findTrigger().props.onClick();
  const manageBtn = findPopover()?.find((el) => el.className.includes('bot-cap-foot-btn'));
  assert.ok(manageBtn);

  // Even without Overlay exit animation completing, clicking manage closes the popover and invokes callback once.
  manageBtn.props.onClick();
  manageBtn.props.onClick();
  assert.equal(findPopover(), null);
  assert.equal(triggers.length, 1);
  assert.equal(triggers[0], findTrigger());
});
