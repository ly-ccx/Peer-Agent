import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import { Children, isValidElement, type ReactElement, type ReactNode } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import * as jsxRuntime from 'react/jsx-runtime';
import * as protocol from '@peer-agent/protocol';
import { createI18n } from '@peer-agent/i18n';
import ts from 'typescript';
import * as catParts from '../botCatParts.ts';

type Node = ReactElement<Record<string, unknown> & { children?: ReactNode }>;
function descendants(tree: ReactNode): Node[] {
  return Children.toArray(tree).filter(isValidElement).flatMap(element => {
    const node = element as Node;
    return [node, ...descendants(node.props.children)];
  });
}

function load(path: string, dependencies: Record<string, unknown>) {
  const exports: Record<string, CallableFunction> = {};
  const source = readFileSync(new URL(path, import.meta.url), 'utf8');
  runInNewContext(ts.transpileModule(source, {
    compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX },
  }).outputText, {
    exports,
    require: (id: string) => ({ 'react/jsx-runtime': jsxRuntime, ...dependencies })[id]
      ?? new Proxy({}, { get: () => () => null }),
  });
  return exports;
}

const currentTarget = { focus() {}, matches: () => false, isConnected: true };
function event(node: Node, handler: string, init: object = {}) {
  assert.equal(typeof node.props[handler], 'function');
  return (node.props[handler] as CallableFunction)({ currentTarget, preventDefault() {}, ...init });
}

function harness(locale = 'zh-CN', avatar: protocol.BotAvatar = {
  kind: 'generated', color: '#0891b2', shape: 'pill', head: 'glasses', neck: 'scarf', backdrop: false,
}) {
  const workspaceId = 'legacy';
  let profile = { displayName: 'Cat', avatar };
  let saved: Promise<unknown> | undefined;
  let failed = false;
  let previous: (() => Promise<unknown>) | undefined;
  const writes: protocol.BotAvatarPartsPatch[] = [];
  const receipts: unknown[] = [];
  const states: unknown[] = [];
  const refs: Array<{ current: unknown }> = [];
  const draws = [0, 0.53, 0.85];
  let state = 0;
  let ref = 0;
  const react = {
    useEffect() {},
    useRef: (current: unknown) => (refs[ref++] ??= { current }),
    useState(initial: unknown) {
      const index = state++;
      if (!(index in states)) states[index] = initial;
      return [states[index], (value: unknown) => { states[index] = typeof value === 'function' ? value(states[index]) : value; }];
    },
    useId: () => 'cat',
  };
  const action = {
    busy: false,
    error: false,
    committed: false,
    run(write: () => Promise<unknown>) {
      previous = write;
      saved = write().then(() => { action.error = false; action.committed = true; }, () => { action.error = true; });
    },
    retry() { assert.ok(previous); action.run(previous); },
  };
  function Avatar() { return null; }
  function FormFeedback() { return null; }
  const { CatAccessoryArtwork } = load('../CatAccessoryArtwork.tsx', {});
  const { CatAvatarWorkshop } = load('./CatAvatarWorkshop.tsx', {
    react,
    '@peer-agent/protocol': protocol,
    '../BotAvatar': { BotAvatar: Avatar },
    '../CatAccessoryArtwork': { CatAccessoryArtwork },
    '../../app/state/motionEnvironment': { motionAllowed: () => false },
    '../../ui/forms/FormFeedback': { FormFeedback },
    '../botCatParts': { ...catParts, shuffleCatParts: (shape: catParts.BotAvatarShape) =>
      catParts.shuffleCatParts(shape, () => draws.shift()!) },
    '../../clientApi': { clientApi: { projectAgentUpdateProfile: async (request: {
      workspaceId: string; avatarParts: protocol.BotAvatarPartsPatch;
    }) => {
      assert.equal(request.workspaceId, workspaceId);
      writes.push({ ...request.avatarParts });
      if (failed) return { ok: false, code: 'FAILED' };
      const { shape, theme, variant, head, neck } = catParts.resolveCatAvatarConfig(profile.avatar, workspaceId);
      profile = { ...profile, avatar: {
        kind: 'generated', shape, color: theme.color, variant, head, neck, ...request.avatarParts,
      } };
      return { ok: true, profile };
    } } },
  });
  const render = (busy = false) => {
    state = ref = 0;
    const root = CatAvatarWorkshop!({
      workspaceId, profile, i18n: createI18n(locale), busy, action, onProfile: (receipt: unknown) => receipts.push(receipt),
    });
    const nodes = descendants(root);
    const attr = (name: string, value: string) => {
      const node = nodes.find(node => node.props[name] === value);
      assert.ok(node, value);
      return node;
    };
    return {
      nodes, attr, css: (className: string) => attr('className', className),
      tab: (name: string) => attr('id', 'cat-tab-' + name),
      tile: (part: string, value: string) => attr('data-testid', `avatar-${part}-${value}`),
      hero: descendants(attr('className', 'bot-cat-hero-portrait')).find(node => node.type === Avatar)!.props.avatar as protocol.BotAvatar,
      feedback: nodes.find(node => node.type === FormFeedback),
    };
  };
  return {
    render, writes, receipts, action, fail: (value: boolean) => { failed = value; },
    click: async (node: Node) => { event(node, 'onClick'); await saved; },
    finished: async () => { await saved; },
  };
}

test('the workshop starts on the coat tab, supports keyboard navigation and keeps equipment dots in sync', async () => {
  const h = harness();
  let ui = h.render();
  assert.equal(ui.tab('coat').props['aria-selected'], true);
  assert.equal(ui.tab('head').props.tabIndex, -1);
  assert.equal(ui.attr('id', 'cat-panel-neck').props.hidden, true);
  assert.equal(ui.nodes.filter(node => node.props.className === 'bot-cat-part-tile').length, 8);
  assert.equal(descendants(ui.tab('head')).find(node => node.props.className === 'bot-cat-tab-dot')?.props['data-equipped'], true);
  event(ui.tab('coat'), 'onKeyDown', { key: 'ArrowRight' });
  ui = h.render();
  assert.equal(ui.tab('head').props['aria-selected'], true);
  assert.equal(ui.tab('head').props['aria-controls'], 'cat-panel-head');
  assert.equal(ui.tab('head').props.tabIndex, 0);
  assert.equal(ui.nodes.filter(node => node.props.className === 'bot-cat-part-tile').length, 8);
  await h.click(ui.tile('head', 'glasses'));
  ui = h.render();
  assert.equal(ui.tile('head', 'none').props['aria-pressed'], true);
  assert.equal(descendants(ui.tab('head')).find(node => node.props.className === 'bot-cat-tab-dot')?.props['data-equipped'], false);
  event(ui.tab('head'), 'onKeyDown', { key: 'End' });
  assert.equal(h.render().nodes.filter(node => node.props.className === 'bot-cat-part-tile').length, 7);
  assert.deepEqual(h.writes, [{ head: 'none' }]);
});

test('coat and accessory try-on update the portrait while the saved selection stays unchanged', () => {
  const h = harness();
  let ui = h.render();
  event(ui.tile('coat', 'square'), 'onPointerEnter', { pointerType: 'mouse' });
  ui = h.render();
  assert.equal(ui.css('bot-cat-studio-title').props.children, '三花猫');
  assert.equal(ui.css('bot-cat-preview-pill').props.children, '试穿 · 三花猫');
  assert.equal(ui.tile('coat', 'square').props['aria-pressed'], false);
  event(ui.tile('coat', 'square'), 'onPointerLeave');
  assert.equal(h.render().css('bot-cat-preview-pill').props['data-visible'], false);
  event(h.render().tab('head'), 'onClick');
  const beret = () => h.render().tile('head', 'beret');
  event(beret(), 'onPointerEnter', { pointerType: 'mouse' });
  const hover = h.render().hero;
  assert.equal(hover.kind === 'generated' && hover.head, 'beret');
  event(beret(), 'onPointerLeave');
  assert.equal((h.render().hero as { head?: string }).head, 'glasses');
  assert.deepEqual(h.writes, []);
});

test('chips and clear remove only the requested parts, one Core update each', async () => {
  const h = harness();
  await h.click(h.render().attr('aria-label', '卸下圆眼镜'));
  let ui = h.render();
  assert.equal(ui.nodes.some(node => node.props.className === 'bot-cat-clear'), false);
  event(ui.tab('head'), 'onClick');
  await h.click(h.render().tile('head', 'vermeer'));
  await h.click(h.render().css('bot-cat-clear'));
  ui = h.render();
  assert.equal(ui.css('bot-cat-bare-coat').props.children, '素颜原色 · 点下方挑件小配饰');
  assert.deepEqual(h.writes, [{ head: 'none' }, { head: 'vermeer' }, { head: 'none', neck: 'none' }]);
  assert.equal(h.receipts.length, 3);
});

test('theme and shuffle keep protocol values, legacy shape mapping and live artwork tint', async () => {
  const h = harness('en');
  let ui = h.render();
  assert.equal(ui.attr('aria-label', 'Turquoise').props['aria-pressed'], true);
  assert.equal(ui.attr('aria-label', 'Cat avatar workshop').props['aria-busy'], false);
  await h.click(ui.attr('aria-label', 'Cobalt blue'));
  event(h.render().tab('neck'), 'onClick');
  ui = h.render();
  const svg = renderToStaticMarkup(ui.tile('neck', 'moon').props.children as ReactNode);
  assert.match(svg, /viewBox="0 0 48 48"/);
  assert.match(svg, /stroke="#5b7cfa"/);
  assert.match(svg, /M9 17 Q24 26 39 17/);
  await h.click(ui.css('bot-cat-studio-action'));
  assert.deepEqual(h.writes, [{ color: '#6474e5', shape: 'star' }, { shape: 'square', head: 'vermeer', neck: 'sailor' }]);
  assert.equal(h.render().attr('aria-label', 'Cobalt blue').props['aria-pressed'], true);
  const hint = renderToStaticMarkup(h.render().css('bot-cat-hint').props.children);
  assert.equal(hint, '<span>Hover to try on. Select again to remove.</span><span>6 styles</span>');
});

test('busy blocks writes, failure preserves the saved look, and retry submits the same patch', async () => {
  const h = harness();
  const color = () => h.render().attr('aria-label', '钴蓝');
  await h.click(h.render(true).attr('aria-label', '钴蓝'));
  assert.deepEqual(h.writes, []);
  h.fail(true);
  await h.click(color());
  assert.equal(h.render().feedback?.props.saveError, true);
  assert.equal(color().props['aria-pressed'], false);
  h.fail(false);
  (h.render().feedback?.props.onRetry as CallableFunction)();
  await h.finished();
  assert.equal(h.render().feedback, undefined);
  assert.deepEqual(h.writes, [{ color: '#6474e5', shape: 'star' }, { color: '#6474e5', shape: 'star' }]);
  assert.equal(color().props['aria-pressed'], true);
});

test('imported photos stay visible while browsing and can still switch back to a generated avatar', async () => {
  const h = harness('en', { kind: 'image', ref: 'imported' });
  assert.equal(h.render().hero.kind, 'image');
  event(h.render().tab('head'), 'onClick');
  await h.click(h.render().tile('head', 'beret'));
  assert.deepEqual(h.writes, []);
  assert.equal(h.render().hero.kind, 'image');
  await h.click(h.render().attr('aria-label', 'Cobalt blue'));
  assert.equal(h.render().hero.kind, 'generated');
});

test('all standalone artwork uses the 48-unit view box and the sanctioned themed paint', () => {
  const { CatAccessoryArtwork } = load('../CatAccessoryArtwork.tsx', {});
  for (const [part, accessories] of [['head', protocol.BOT_AVATAR_HEADS], ['neck', protocol.BOT_AVATAR_NECKS]] as const) {
    for (const accessory of accessories) {
      const svg = renderToStaticMarkup(CatAccessoryArtwork!({ part, accessory, accent: '#55bac7' }));
      assert.match(svg, /width="44" height="44" viewBox="0 0 48 48"/);
      assert.match(svg, accessory === 'none' ? /stroke-dasharray/ : /#55bac7/);
      if (accessory === 'glasses' || accessory === 'headphones') assert.match(svg, /light-dark\(#241F1E, #(?:E2E4EA|D6D8E0)\)/);
    }
  }
});

test('General opens the workshop on demand and hands the initiating button to Overlay', () => {
  const settings = readFileSync(new URL('./BotSettingsTab.tsx', import.meta.url), 'utf8');
  assert.match(settings, /workshopTrigger\.current = button;\s*setWorkshopOpen\(true\)/);
  assert.match(settings, /workshopOpen \? <Overlay[\s\S]*restoreFocusRef=\{workshopTrigger\}[\s\S]*<CatAvatarWorkshop/);
  assert.match(settings, /onClose=\{\(\) => setWorkshopOpen\(false\)\}/);
  assert.match(settings, /onClick=\{requestClose\}/);
});
