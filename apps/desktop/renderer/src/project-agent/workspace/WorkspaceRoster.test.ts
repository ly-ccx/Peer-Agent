import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import { createI18n } from '@peer-agent/i18n';
import { generateAvatar, isGlobalBotProfile, type BotListItem, type GroupChatView } from '@peer-agent/protocol';
import ts from 'typescript';
import * as pinOrder from './pinOrder.ts';
import * as rosterMenuModel from './rosterMenuModel.ts';
import * as rosterPopoverPlacement from './rosterPopoverPlacement.ts';
import * as rosterPreviewFormat from './rosterPreviewFormat.ts';

type Listener = (event: Record<string, any>) => void;

interface ScheduledTimer {
  id: number;
  at: number;
  fn: () => void;
  cleared: boolean;
}

function createRosterHarness() {
  const docListeners = new Map<string, Set<Listener>>();
  const winListeners = new Map<string, Set<Listener>>();
  const addListener = (map: Map<string, Set<Listener>>, type: string, listener: Listener) => {
    if (!map.has(type)) map.set(type, new Set());
    map.get(type)!.add(listener);
  };
  const removeListener = (map: Map<string, Set<Listener>>, type: string, listener: Listener) => {
    map.get(type)?.delete(listener);
  };

  let now = 0;
  let nextTimerId = 1;
  const timers = new Map<number, ScheduledTimer>();
  const fakeSetTimeout = (fn: () => void, ms = 0) => {
    const id = nextTimerId++;
    timers.set(id, { id, at: now + Math.max(0, ms), fn, cleared: false });
    return id;
  };
  const fakeClearTimeout = (id?: number) => {
    if (id === undefined) return;
    const timer = timers.get(id);
    if (timer) {
      timer.cleared = true;
      timers.delete(id);
    }
  };
  const advance = (ms: number) => {
    const target = now + ms;
    while (true) {
      let earliest: ScheduledTimer | undefined;
      for (const timer of timers.values()) {
        if (timer.cleared || timer.at > target) continue;
        if (!earliest || timer.at < earliest.at || (timer.at === earliest.at && timer.id < earliest.id)) {
          earliest = timer;
        }
      }
      if (!earliest) break;
      timers.delete(earliest.id);
      now = earliest.at;
      earliest.fn();
    }
    now = target;
  };

  let focusVisibleMode: 'true' | 'false' | 'throw' = 'false';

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
    dataset: Record<string, string> = {};
    private rect = { left: 8, right: 258, top: 80, bottom: 132, width: 250, height: 52 };
    constructor(tagName: string, props: Record<string, any> = {}, children: unknown[] = []) {
      this.tagName = tagName;
      this.props = props;
      this.syncProps(props);
      this.tabIndex = props.tabIndex !== undefined ? props.tabIndex : (tagName === 'BUTTON' ? 0 : -1);
      this.appendChildren(children);
    }
    syncProps(props: Record<string, any>) {
      this.props = props;
      this.className = typeof props.className === 'string' ? props.className : '';
      this.id = typeof props.id === 'string' ? props.id : '';
      this.style = { ...(props.style ?? {}) };
      this.dataset = {};
      for (const [k, v] of Object.entries(props)) {
        if (k.startsWith('data-') && v !== undefined) {
          const camel = k.slice(5).replace(/-([a-z])/g, (_, c: string) => c.toUpperCase());
          this.dataset[camel] = String(v);
        }
      }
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
    closest(selector: string): FakeElement | null {
      const cls = selector.startsWith('.') ? selector.slice(1) : null;
      let cur: FakeElement | null = this;
      while (cur) {
        if (cls && cur.className.split(/\s+/).includes(cls)) return cur;
        cur = cur.parentElement;
      }
      return null;
    }
    matches(selector: string): boolean {
      if (selector === ':focus-visible') {
        if (focusVisibleMode === 'throw') throw new SyntaxError("':focus-visible' is not a valid selector");
        return focusVisibleMode === 'true';
      }
      return false;
    }
    querySelector<T = FakeElement>(selector: string): T | null {
      if (selector.includes('[role="menuitem"]')) {
        return this.find((el) => el.props.role === 'menuitem' && !el.props.disabled) as T | null;
      }
      return null;
    }
    querySelectorAll(): FakeElement[] {
      return [];
    }
    getBoundingClientRect() {
      return this.rect;
    }
    focus() {
      fakeDocument.activeElement = this;
      this.props.onFocus?.({ target: this, currentTarget: this });
    }
    find(predicate: (el: FakeElement) => boolean): FakeElement | null {
      if (predicate(this)) return this;
      for (const child of this.children) {
        const hit = child.find(predicate);
        if (hit) return hit;
      }
      return null;
    }
  }

  class FakeResizeObserver {
    observe() {}
    disconnect() {}
  }

  const body = new FakeElement('BODY');
  const root = new FakeElement('DIV', { id: 'root' });
  body.appendChildren([root]);

  const storage = new Map<string, string>();
  const fakeLocalStorage = {
    getItem: (key: string) => storage.get(key) ?? null,
    setItem: (key: string, value: string) => { storage.set(key, value); },
    removeItem: (key: string) => { storage.delete(key); },
  };
  const fakeDocument = {
    body,
    documentElement: { dataset: { os: 'darwin' } },
    activeElement: body as FakeElement,
    addEventListener: (type: string, listener: Listener) => addListener(docListeners, type, listener),
    removeEventListener: (type: string, listener: Listener) => removeListener(docListeners, type, listener),
  };
  const fakeWindow = {
    innerWidth: 1280,
    innerHeight: 780,
    setTimeout: fakeSetTimeout,
    clearTimeout: fakeClearTimeout,
    addEventListener: (type: string, listener: Listener) => addListener(winListeners, type, listener),
    removeEventListener: (type: string, listener: Listener) => removeListener(winListeners, type, listener),
  };

  interface Instance {
    fn: (props: Record<string, any>) => unknown;
    states: unknown[];
    refs: { current: unknown }[];
    effects: { deps: unknown[] | undefined; fn: () => void | (() => void); cleanup?: () => void; dirty?: boolean }[];
    layoutEffects: { deps: unknown[] | undefined; fn: () => void | (() => void); cleanup?: () => void; dirty?: boolean }[];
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
  let rerender = () => {};

  const getInstance = (key: string, fn: (props: Record<string, any>) => unknown) => {
    let inst = instances.get(key);
    if (!inst || inst.fn !== fn) {
      inst = { fn, states: [], refs: [], effects: [], layoutEffects: [] };
      instances.set(key, inst);
    }
    return inst;
  };
  const sameDeps = (a: unknown[] | undefined, b: unknown[] | undefined) =>
    Boolean(a && b && a.length === b.length && a.every((item, idx) => Object.is(item, b[idx])));

  const fakeReact = {
    Fragment: Symbol('Fragment'),
    useRef: (initial: unknown) => {
      const inst = currentInstance!;
      if (inst.refs[refCursor] === undefined) inst.refs[refCursor] = { current: initial };
      return inst.refs[refCursor++];
    },
    useState: (initial: unknown) => {
      const inst = currentInstance!;
      const slot = stateCursor++;
      if (!(slot in inst.states)) {
        inst.states[slot] = typeof initial === 'function' ? (initial as () => unknown)() : initial;
      }
      const setState = (next: unknown) => {
        const value = typeof next === 'function' ? (next as (prev: unknown) => unknown)(inst.states[slot]) : next;
        if (!Object.is(inst.states[slot], value)) {
          inst.states[slot] = value;
          rerender();
        }
      };
      return [inst.states[slot], setState];
    },
    useLayoutEffect: (fn: () => void | (() => void), deps?: unknown[]) => {
      const inst = currentInstance!;
      const slot = layoutCursor++;
      const prev = inst.layoutEffects[slot];
      if (!prev || !sameDeps(prev.deps, deps)) {
        inst.layoutEffects[slot] = { deps, fn, cleanup: prev?.cleanup, dirty: true };
      }
    },
    useEffect: (fn: () => void | (() => void), deps?: unknown[]) => {
      const inst = currentInstance!;
      const slot = effectCursor++;
      const prev = inst.effects[slot];
      if (!prev || !sameDeps(prev.deps, deps)) {
        inst.effects[slot] = { deps, fn, cleanup: prev?.cleanup, dirty: true };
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
    if (typeof vnode.type === 'function') {
      const key = `${path}:${vnode.type.name || 'fn'}`;
      mounted.add(key);
      const inst = getInstance(key, vnode.type);
      const prevInst = currentInstance;
      const prevCursors = [stateCursor, refCursor, effectCursor, layoutCursor];
      currentInstance = inst;
      stateCursor = refCursor = effectCursor = layoutCursor = 0;
      const out = vnode.type(vnode.props);
      currentInstance = prevInst;
      [stateCursor, refCursor, effectCursor, layoutCursor] = prevCursors;
      return renderNode(out, key);
    }
    const hostKey = `${path}:${String(vnode.type)}`;
    const children = renderNode(vnode.props.children, hostKey);
    let el = elements.get(hostKey);
    if (!el || el.tagName !== String(vnode.type).toUpperCase()) {
      el = new FakeElement(String(vnode.type).toUpperCase(), vnode.props, children);
      elements.set(hostKey, el);
    } else {
      el.syncProps(vnode.props);
      el.tabIndex = vnode.props.tabIndex !== undefined ? vnode.props.tabIndex : (el.tagName === 'BUTTON' ? 0 : -1);
      el.children = [];
      el.appendChildren(children);
    }
    if (vnode.props.ref) vnode.props.ref.current = el;
    return [el];
  };

  const i18n = createI18n('zh-CN');
  const modules: Record<string, any> = {
    react: fakeReact,
    'react/jsx-runtime': { jsx, jsxs: jsx, Fragment: fakeReact.Fragment },
    'react-dom': {
      createPortal: (node: unknown, container: FakeElement) => {
        const els = renderNode(node, `portal.${portals.length}`);
        for (const el of els) {
          el.parentElement = container;
          portals.push(el);
        }
        return null;
      },
    },
    '@peer-agent/protocol': { isGlobalBotProfile },
    '../../app/I18nContext': { useDesktopI18n: () => i18n },
    '../../ui/icons': { PeerIcon: ({ name }: { name: string }) => jsx('svg', { 'data-icon': name }) },
    '../state/globalBotPreferences': { updateGlobalBotPreference: async () => {} },
    '../botChannelBadge': { botAvatarRuntimeProps: () => ({}) },
    '../runtimeBrandCatalog': { runtimeBrandLabel: () => 'Peer Core' },
    './RosterActivity': {
      GroupRowSummary: () => jsx('span', { className: 'ws-group-summary' }),
      useGroupPreviewLine: () => 'Group summary',
      useRosterActivityLine: () => '',
    },
    './pinOrder': pinOrder,
    './WorkspaceAvatar': { WorkspaceAvatar: ({ className }: { className?: string }) => jsx('span', { className }) },
    '../BotSidebarTasks': { BotSidebarTasks: () => jsx('div', { className: 'bot-sidebar-tasks' }) },
    '../BotAttentionBadge': { BotAttentionBadge: () => null },
    '../SidebarSubtaskDisclosure': { SidebarSubtaskDisclosure: () => null },
    './PinnedSidebarSubtasks': { PinnedSubtaskSummary: () => null, PinnedSubtaskTray: () => null },
    './rosterMenuModel': rosterMenuModel,
    './rosterPopoverPlacement': rosterPopoverPlacement,
    './rosterPreviewFormat': rosterPreviewFormat,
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
      localStorage: fakeLocalStorage,
      navigator: { userAgent: 'Macintosh' },
      HTMLElement: FakeElement,
      HTMLButtonElement: FakeElement,
      Node: FakeElement,
      ResizeObserver: FakeResizeObserver,
      setTimeout: fakeSetTimeout,
      clearTimeout: fakeClearTimeout,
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

  loadModule('./RosterContextMenu', './RosterContextMenu.tsx');
  loadModule('./RosterPeekCard', './RosterPeekCard.tsx');
  const { WorkspaceRoster } = loadModule('./WorkspaceRoster', './WorkspaceRoster.tsx');
  assert.equal(typeof WorkspaceRoster, 'function');

  const makeBot = (workspaceId: string, displayName: string): BotListItem => ({
    workspaceId,
    profile: { workspaceId, displayName, avatar: generateAvatar(workspaceId) },
    preview: `Preview for ${displayName}`,
    lastActiveAt: '2026-12-19T10:00:00.000Z',
    state: { needsYou: 0, unread: 0, running: 0 },
  });
  const bots = [
    makeBot('peer', 'Peer'),
    makeBot('project-000', 'project-000'),
    makeBot('project-001', 'project-001'),
  ];
  const group: GroupChatView = {
    meta: {
      id: 'group-1',
      title: 'Release Group',
      description: '',
      memberBotIds: ['peer', 'project-000'],
      coordinatorBotId: 'peer',
      pinnedPageIds: [],
      createdAt: '2026-12-19T09:00:00.000Z',
      updatedAt: '2026-12-19T10:00:00.000Z',
      archived: false,
      revision: 1,
    },
    effectiveMembers: [
      { botId: 'peer', name: 'Peer', role: 'peer', workspaceId: 'peer' },
      { botId: 'project-000', name: 'project-000', role: 'project_agent', workspaceId: 'project-000' },
    ],
    latestSeq: 1,
    turnId: null,
    turnState: null,
    queuedInputId: null,
  };

  storage.set(pinOrder.PIN_ORDER_KEY, JSON.stringify(['bot:peer']));

  let openedId: string | null = 'peer';
  let groupId: string | null = null;
  const openedLog: string[] = [];
  const taskGroups = new Map<string, any>();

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
        root.children = renderNode(
          jsx(WorkspaceRoster, {
            directory: {
              chats: { data: [group], refresh: () => {} },
              teams: [],
              states: new Map(),
              toggle: async () => {},
            },
            catalog: bots,
            bots,
            taskGroups,
            groupId,
            openedId,
            zh: true,
            onGroup: (id: string) => { groupId = id; },
            onCreateGroup: () => {},
            onBot: (id: string) => { openedLog.push(id); groupId = null; openedId = id; },
            renderBot: (bot: BotListItem) => jsx('div', {
              className: 'bot-group',
              children: jsx('div', {
                id: `bot-row-${bot.workspaceId}`,
                className: 'bot-row',
                tabIndex: -1,
                onClick: () => {
                  openedLog.push(bot.workspaceId);
                  groupId = null;
                  openedId = bot.workspaceId;
                  commit();
                },
              }),
            }),
            children: null,
          }),
          'root',
        );
        root.children.forEach((child) => { child.parentElement = root; });
        body.children = [root, ...portals];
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
            if (e.dirty) {
              e.cleanup?.();
              e.dirty = false;
              e.cleanup = e.fn() || undefined;
            }
          }
          for (const e of inst.effects) {
            if (e.dirty) {
              e.cleanup?.();
              e.dirty = false;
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

  const findEntry = (key: string) => body.find((el) => el.dataset.entry === key);
  const findPeek = () => body.find((el) => el.props.role === 'tooltip' && el.className.includes('roster-peek'));
  const findSubtaskPeek = () => body.find((el) => el.props.role === 'tooltip' && el.className.includes('ws-subtask-peek'));
  const findMenu = () => body.find((el) => el.props.role === 'menu' && el.className.includes('roster-menu'));

  const dispatchDocumentPointerDown = (target: FakeElement, button = 0) => {
    for (const listener of [...(docListeners.get('pointerdown') ?? [])]) {
      listener({ button, target });
    }
  };
  const dispatchWindowEvent = (type: string) => {
    for (const listener of [...(winListeners.get(type) ?? [])]) {
      listener({ type });
    }
  };
  const clickRegularBotRow = (workspaceId: string, { includeFocusOnEntry = false } = {}) => {
    const entry = findEntry(`bot:${workspaceId}`);
    assert.ok(entry, `missing entry bot:${workspaceId}`);
    const botRow = entry.find((el) => el.className.split(/\s+/).includes('bot-row'));
    assert.ok(botRow, `missing .bot-row inside bot:${workspaceId}`);
    dispatchDocumentPointerDown(botRow, 0);
    entry.props.onPointerDown?.({ button: 0, target: botRow, currentTarget: entry });
    if (includeFocusOnEntry) {
      entry.props.onFocus?.({ target: entry, currentTarget: entry });
    } else {
      entry.props.onFocus?.({ target: botRow, currentTarget: entry });
    }
    entry.props.onClickCapture?.({ target: botRow, currentTarget: entry });
    botRow.props.onClick?.({ target: botRow, currentTarget: botRow });
    entry.props.onClick?.({ target: botRow, currentTarget: entry });
  };

  return {
    advance,
    commit,
    taskGroups,
    openedLog,
    setFocusVisibleMode: (mode: 'true' | 'false' | 'throw') => { focusVisibleMode = mode; },
    setSelection: (nextOpenedId: string | null, nextGroupId: string | null = null) => {
      openedId = nextOpenedId;
      groupId = nextGroupId;
      commit();
    },
    findEntry,
    findPeek,
    findSubtaskPeek,
    findMenu,
    clickRegularBotRow,
    dispatchDocumentPointerDown,
    dispatchWindowEvent,
  };
}

test('fast-clicking an unpinned regular bot row cancels the pending 200ms RosterPeek timer and never mounts a ghost tooltip', () => {
  const h = createRosterHarness();
  const entry = h.findEntry('bot:project-000')!;
  assert.ok(entry.className.includes('ws-list-entry'));

  // Pointer enters the row and schedules the 200ms peek timer.
  entry.props.onPointerEnter({ target: entry, currentTarget: entry });
  h.advance(80);
  assert.equal(h.findPeek(), null);

  // User clicks within <200ms (even if already selected so openedId does not change).
  h.setSelection('project-000', null);
  entry.props.onPointerEnter({ target: entry, currentTarget: entry });
  h.advance(60);
  h.clickRegularBotRow('project-000');

  // Even after waiting >250ms with the pointer still resting on the row, no ghost tooltip appears.
  h.advance(300);
  assert.equal(h.findPeek(), null);
  assert.equal(h.openedLog.at(-1), 'project-000');
});

test('mouse pointerdown focus on an entry never re-arms RosterPeek even when :focus-visible is unsupported', () => {
  for (const mode of ['false', 'throw'] as const) {
    const h = createRosterHarness();
    h.setFocusVisibleMode(mode);
    const entry = h.findEntry('bot:project-000')!;
    entry.props.onPointerEnter({ target: entry, currentTarget: entry });
    h.advance(50);
    h.clickRegularBotRow('project-000', { includeFocusOnEntry: true });
    h.advance(300);
    assert.equal(h.findPeek(), null, `mode=${mode} must suppress mouse-click focus peek`);
  }
});

test('clicking a regular bot row or changing openedId closes an already-open RosterPeek immediately and keeps it closed', () => {
  const h = createRosterHarness();
  const entry = h.findEntry('bot:project-000')!;

  // Hover >200ms opens RosterPeek.
  entry.props.onPointerEnter({ target: entry, currentTarget: entry });
  h.advance(200);
  assert.equal(h.findPeek()?.props['aria-label'], 'project-000');

  // Clicking the row dismisses RosterPeek immediately and does not reopen it.
  h.clickRegularBotRow('project-000');
  assert.equal(h.findPeek(), null);
  h.advance(300);
  assert.equal(h.findPeek(), null);

  // Open peek on another row, then switch openedId programmatically -> closes immediately.
  const other = h.findEntry('bot:project-001')!;
  other.props.onPointerEnter({ target: other, currentTarget: other });
  h.advance(200);
  assert.equal(h.findPeek()?.props['aria-label'], 'project-001');

  h.setSelection('project-001', null);
  assert.equal(h.findPeek(), null);
  h.advance(300);
  assert.equal(h.findPeek(), null);
});

test('genuine hover still opens RosterPeek after 200ms, holds while hovered over the card, and closes after leaving', () => {
  const h = createRosterHarness();
  const entry = h.findEntry('bot:project-000')!;

  entry.props.onPointerEnter({ target: entry, currentTarget: entry });
  h.advance(199);
  assert.equal(h.findPeek(), null);
  h.advance(1);
  const peek = h.findPeek();
  assert.ok(peek, 'RosterPeek should appear at 200ms');
  assert.equal(peek.props['aria-label'], 'project-000');

  // Pointer moves from the row onto the peek card within the 120ms grace period.
  entry.props.onPointerLeave({ target: entry, currentTarget: entry });
  h.advance(60);
  peek.props.onPointerEnter({ target: peek, currentTarget: peek });
  h.advance(300);
  assert.ok(h.findPeek(), 'RosterPeek must stay open while pointer rests inside it');

  // Leaving the peek card closes it after the 120ms release grace delay.
  peek.props.onPointerLeave({ target: peek, currentTarget: peek });
  h.advance(119);
  assert.ok(h.findPeek());
  h.advance(1);
  assert.equal(h.findPeek(), null);
});

test('keyboard :focus-visible still triggers RosterPeek while non-focus-visible focus does not', () => {
  const h = createRosterHarness();
  const entry = h.findEntry('bot:project-000')!;

  h.setFocusVisibleMode('false');
  entry.props.onFocus({ target: entry, currentTarget: entry });
  h.advance(250);
  assert.equal(h.findPeek(), null);

  h.setFocusVisibleMode('true');
  entry.props.onFocus({ target: entry, currentTarget: entry });
  h.advance(200);
  assert.equal(h.findPeek()?.props['aria-label'], 'project-000');

  entry.props.onBlur({ target: entry, currentTarget: entry });
  assert.equal(h.findPeek(), null);
});

test('right-click context menu still opens normally and is unaffected by clearPeek on selection change or resize', () => {
  const h = createRosterHarness();
  const entry = h.findEntry('bot:project-000')!;

  // Start a hover timer, then right-click (button === 2 + contextmenu) before 200ms.
  entry.props.onPointerEnter({ target: entry, currentTarget: entry });
  h.advance(50);
  entry.props.onPointerDown({ button: 2, target: entry, currentTarget: entry });
  entry.props.onContextMenu({
    target: entry,
    currentTarget: entry,
    preventDefault() {},
  });

  assert.ok(h.findMenu(), 'context menu must open');
  assert.equal(h.findPeek(), null);

  // Neither pending hover timers, openedId changes, nor window resize may close the context menu.
  h.advance(250);
  h.setSelection('project-001', null);
  h.dispatchWindowEvent('resize');
  assert.ok(h.findMenu(), 'context menu must stay open when clearPeek runs');
  assert.equal(h.findPeek(), null);

  // Dismissing the context menu restores focus to the opener without spawning a ghost RosterPeek.
  h.setFocusVisibleMode('true');
  h.dispatchDocumentPointerDown(h.findEntry('bot:project-001')!, 0);
  assert.equal(h.findMenu(), null);
  h.advance(250);
  assert.equal(h.findPeek(), null);
});

test('pointer focus suppression resets cleanly so subsequent keyboard :focus-visible still opens RosterPeek', () => {
  const h = createRosterHarness();
  const row0 = h.findEntry('bot:project-000')!;
  const row1 = h.findEntry('bot:project-001')!;

  // Simulate pointerdown on a child button whose click stops propagation (e.g. subtask toggle).
  row0.props.onPointerDown({ button: 0, target: row0, currentTarget: row0 });
  h.advance(1);

  // Subsequent keyboard Tab navigation onto another row still opens RosterPeek normally.
  h.setFocusVisibleMode('true');
  row1.props.onFocus({ target: row1, currentTarget: row1 });
  h.advance(200);
  assert.equal(h.findPeek()?.props['aria-label'], 'project-001');
});

test('window resize dismisses transient RosterPeek and cancels any pending peek timer', () => {
  const h = createRosterHarness();
  const entry = h.findEntry('bot:project-000')!;

  // Open peek then resize -> closes immediately.
  entry.props.onPointerEnter({ target: entry, currentTarget: entry });
  h.advance(200);
  assert.ok(h.findPeek());
  h.dispatchWindowEvent('resize');
  assert.equal(h.findPeek(), null);

  // Pending hover timer + resize -> never opens.
  entry.props.onPointerEnter({ target: entry, currentTarget: entry });
  h.advance(100);
  h.dispatchWindowEvent('resize');
  h.advance(200);
  assert.equal(h.findPeek(), null);
});

test('fast-clicking a pinned tile with active subtasks cancels pending SubtaskPeek while genuine hover still opens it', () => {
  const h = createRosterHarness();
  h.taskGroups.set('peer', {
    total: 1,
    running: 1,
    awaiting: 0,
    title: 'Active task',
    workspaceId: 'peer',
    botName: 'Peer',
    tasks: [],
    activeSessionId: null,
    expandedMore: false,
    i18n: createI18n('zh-CN'),
    onOpenTask: () => {},
  });
  h.commit();

  const tile = h.findEntry('bot:peer')!;
  assert.ok(tile.className.includes('ws-pin'));

  // Fast click cancels pending SubtaskPeek.
  tile.props.onPointerEnter({ target: tile, currentTarget: tile });
  h.advance(50);
  tile.props.onPointerDown({ button: 0, target: tile, currentTarget: tile });
  tile.props.onFocus({ target: tile, currentTarget: tile });
  tile.props.onClickCapture({ target: tile, currentTarget: tile });
  tile.props.onClick({ target: tile, currentTarget: tile });
  h.advance(300);
  assert.equal(h.findSubtaskPeek(), null);

  // Genuine hover opens SubtaskPeek after 200ms.
  tile.props.onPointerEnter({ target: tile, currentTarget: tile });
  h.advance(200);
  assert.equal(h.findSubtaskPeek()?.props['aria-label'], 'Peer');
});
