import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import test from 'node:test';
import { setImmediate } from 'node:timers/promises';
import { runInNewContext } from 'node:vm';
import type { ReactElement, ReactNode } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import * as jsxRuntime from 'react/jsx-runtime';
import ts from 'typescript';
import { createI18n } from '@peer-agent/i18n';
import type { MatterSummary } from '@peer-agent/protocol';
import { canQuickCancelMatter } from '../matter/collaboration.ts';
import * as botWorkPanelState from '../state/botWorkPanelState.ts';
import * as drawerState from '../state/drawerState.ts';
import * as matterDisplayState from '../state/matterDisplayState.ts';
import * as taskExecutionDuration from '../state/taskExecutionDuration.ts';
import * as runtimeBrandCatalog from '../runtimeBrandCatalog.ts';
import type { WorkPanelRow } from '../state/botWorkPanelState';

const requireDesktop = createRequire(new URL('../../../../package.json', import.meta.url));
const { parse: parseCss } = createRequire(requireDesktop.resolve('vite/package.json'))('postcss');

type ElementProps = {
  children?: ReactNode;
  className?: string;
  role?: string;
  title?: string;
  disabled?: boolean;
  'aria-label'?: string;
  'data-peer-icon'?: string;
  'data-crafted-kind'?: string;
  onClick?: (event?: { stopPropagation: () => void }) => void;
};
type ElementNode = ReactElement<ElementProps> & { type?: unknown };

const icons = {
  PeerIcon: ({ name, className }: { name: string; className?: string }) =>
    jsxRuntime.jsx('svg', { className: ['peer-icon', className].filter(Boolean).join(' '), 'data-peer-icon': name }),
  CraftedObjectIcon: ({ kind }: { kind: string }) =>
    jsxRuntime.jsx('svg', { 'data-crafted-kind': kind }),
};

const compiledRow = ts.transpileModule(readFileSync(new URL('./BotWorkSessionRow.tsx', import.meta.url), 'utf8'), {
  compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX },
}).outputText;

const compiledExecutorIcon = ts.transpileModule(readFileSync(new URL('../ExecutorIcon.tsx', import.meta.url), 'utf8'), {
  compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX },
}).outputText;

const executorIcon = (() => {
  let idSeq = 0;
  const exports = {} as typeof import('../ExecutorIcon');
  const modules: Record<string, unknown> = {
    react: { useId: () => `test-exec-${++idSeq}` },
    'react/jsx-runtime': jsxRuntime,
    './runtimeBrandCatalog': runtimeBrandCatalog,
    './styles/runtime-brand-icon.css': {},
  };
  runInNewContext(compiledExecutorIcon, {
    exports,
    require(id: string) {
      assert.ok(Object.hasOwn(modules, id), `Unexpected import ${id}`);
      return modules[id];
    },
  });
  return exports;
})();

function collectElements(node: ReactNode): ElementNode[] {
  if (Array.isArray(node)) return node.flatMap(collectElements);
  if (!node || typeof node !== 'object' || !('props' in node)) return [];
  const element = node as ElementNode;
  const nested = typeof element.type === 'function'
    ? (element.type as (props: ElementProps) => ReactNode)(element.props)
    : element.props.children;
  return [element, ...collectElements(nested)];
}

function textOf(node: ReactNode): string {
  if (typeof node === 'string' || typeof node === 'number') return String(node);
  if (Array.isArray(node)) return node.map(textOf).join('');
  if (node && typeof node === 'object' && 'props' in node) return textOf((node as ElementNode).props.children);
  return '';
}

function mountRow(props: {
  row: WorkPanelRow;
  locale?: 'zh-CN' | 'en-US';
  onOpen?: (row: WorkPanelRow) => void;
  onQuickCancel?: (row: WorkPanelRow) => Promise<boolean>;
}) {
  const states: unknown[] = [];
  let cursor = 0;
  const modules: Record<string, unknown> = {
    react: {
      useState(initial: unknown) {
        const index = cursor++;
        if (!(index in states)) states[index] = typeof initial === 'function' ? (initial as () => unknown)() : initial;
        return [states[index], (next: unknown) => {
          states[index] = typeof next === 'function' ? (next as (prev: unknown) => unknown)(states[index]) : next;
        }];
      },
    },
    'react/jsx-runtime': jsxRuntime,
    '../ExecutorIcon': executorIcon,
    '../../ui/icons': icons,
    '../state/drawerState': drawerState,
    '../state/matterDisplayState': matterDisplayState,
    '../state/taskExecutionDuration': taskExecutionDuration,
    '../matter/collaboration': { canQuickCancelMatter },
    '../state/botWorkPanelState': botWorkPanelState,
  };
  const exports = {} as typeof import('./BotWorkSessionRow');
  runInNewContext(compiledRow, {
    exports,
    require(id: string) {
      assert.ok(Object.hasOwn(modules, id), `Unexpected import ${id}`);
      return modules[id];
    },
  });
  const i18n = createI18n(props.locale ?? 'zh-CN');
  const render = () => {
    cursor = 0;
    const tree = exports.BotWorkSessionRow({
      row: props.row,
      now: Date.parse('2026-12-12T00:35:00.000Z'),
      i18n,
      onOpen: props.onOpen ?? (() => {}),
      onQuickCancel: props.onQuickCancel,
    });
    return { tree, nodes: collectElements(tree) };
  };
  return { render };
}

function makeMatterRow(overrides: Partial<MatterSummary> = {}): WorkPanelRow {
  const matter: MatterSummary = {
    matterId: 'matter-12',
    number: 12,
    title: '修复工作面板任务书行样式',
    status: 'in_progress',
    lifecycleState: 'in_review',
    waitingOn: 'owner',
    needsYou: true,
    revision: 3,
    briefRevision: 1,
    waitReason: null,
    cancelReason: null,
    cancelSettling: false,
    lastEffectiveChangeAt: '2026-12-12T00:31:00.000Z',
    ...overrides,
  };
  return {
    id: `matter:${matter.matterId}`,
    lane: matter.needsYou ? 'needsYou' : 'doing',
    status: 'review',
    title: matter.title,
    timestamp: matter.lastEffectiveChangeAt,
    matterId: matter.matterId,
    matterNumber: matter.number,
    target: { kind: 'matter', matter },
  };
}

type CssRuleEntry = { selector: string; decls: Map<string, string>; media: string[] };

function readCssRules(): CssRuleEntry[] {
  const source = readFileSync(new URL('../styles/bot-work-panel.css', import.meta.url), 'utf8');
  const root = parseCss(source);
  const rules: CssRuleEntry[] = [];
  root.walkRules((rule: { selector: string; parent?: { type?: string; name?: string; params?: string; parent?: unknown }; walkDecls: (fn: (decl: { prop: string; value: string; important?: boolean; parent: unknown }) => void) => void }) => {
    const media: string[] = [];
    for (let parent = rule.parent as { type?: string; name?: string; params?: string; parent?: unknown } | undefined; parent; parent = parent.parent as typeof parent) {
      if (parent.type === 'atrule' && parent.name === 'media' && parent.params) media.push(parent.params);
    }
    const decls = new Map<string, string>();
    rule.walkDecls((decl) => {
      if (decl.parent === rule) decls.set(decl.prop, decl.important ? `${decl.value} !important` : decl.value);
    });
    rules.push({ selector: rule.selector.replace(/\s+/g, ' ').trim(), decls, media });
  });
  return rules;
}

function findRule(rules: CssRuleEntry[], exactSelector: string): CssRuleEntry {
  const match = rules.find(rule => rule.media.length === 0 && rule.selector === exactSelector);
  assert.ok(match, `Missing CSS rule: ${exactSelector}`);
  return match;
}

test('bot-work-panel.css uses flex normal-flow layout for matter quick-close without absolute overlap', () => {
  const rules = readCssRules();

  const matterRow = findRule(rules, '.bot-work-matter-row');
  assert.equal(matterRow.decls.get('display'), 'flex');
  assert.equal(matterRow.decls.get('align-items'), 'center');
  assert.equal(matterRow.decls.get('gap'), '0');
  assert.equal(matterRow.decls.get('overflow'), undefined, '.bot-work-matter-row must not clip focus rings');

  const rowMain = findRule(rules, '.bot-work-matter-row > .bot-work-panel-row-main');
  assert.equal(rowMain.decls.get('flex'), '1');
  assert.equal(rowMain.decls.get('min-width'), '0');
  assert.equal(rowMain.decls.get('padding'), '5px 8px');
  assert.equal(rowMain.decls.get('border-radius'), 'inherit');

  // Close button sits in normal flex flow, collapsed to 0px at rest, and never uses position: absolute or top: 5px.
  const closeBase = findRule(rules, '.bot-work-matter-close');
  assert.equal(closeBase.decls.get('position'), undefined);
  assert.equal(closeBase.decls.get('inset-block-start'), undefined);
  assert.equal(closeBase.decls.get('inset-inline-end'), undefined);
  assert.equal(closeBase.decls.get('width'), '0');
  assert.equal(closeBase.decls.get('height'), '24px');
  assert.equal(closeBase.decls.get('background'), 'transparent');
  assert.equal(closeBase.decls.get('color'), 'var(--graphite-soft)');
  assert.equal(closeBase.decls.get('opacity'), '0');
  assert.match(closeBase.decls.get('transition') ?? '', /var\(--za-motion-fast\)/);

  const closeRules = rules.filter(rule => rule.selector.includes('.bot-work-matter-close'));
  assert.ok(
    closeRules.every(rule => rule.decls.get('position') !== 'absolute' && !rule.decls.has('inset-block-start')),
    'No .bot-work-matter-close rule may reintroduce absolute positioning',
  );

  // Expanding on row hover / focus-within keeps transparent background + soft foreground and releases overflow.
  const closeReveal = findRule(rules, '.bot-work-matter-row:is(:hover, :focus-within) > .bot-work-matter-close, .bot-work-matter-close:focus-visible');
  assert.equal(closeReveal.decls.get('width'), '24px');
  assert.equal(closeReveal.decls.get('margin-inline-end'), '6px');
  assert.equal(closeReveal.decls.get('opacity'), '1');
  assert.equal(closeReveal.decls.get('overflow'), 'visible');
  assert.equal(closeReveal.decls.get('pointer-events'), 'auto');
  assert.equal(closeReveal.decls.get('background'), undefined, 'Row hover must not apply a heavy solid box behind the close button');

  // Dedicated hover / focus-visible surface tint appears only on the close button itself.
  const closeInteractive = findRule(rules, '.bot-work-matter-row > .bot-work-matter-close:hover, .bot-work-matter-row > .bot-work-matter-close:focus-visible');
  assert.equal(closeInteractive.decls.get('background'), 'var(--control-fill-hover)');
  assert.equal(closeInteractive.decls.get('color'), 'var(--graphite-base)');

  // Focus ring uses Frost focus tokens in both work panel and history modal.
  const closeFocus = findRule(rules, '.bot-work-panel .bot-work-matter-close:focus-visible, .bot-work-history .bot-work-matter-close:focus-visible');
  assert.equal(closeFocus.decls.get('outline'), 'var(--ui-focus-width) solid var(--ui-focus-color)');

  // Trailing chevron collapses when the row expands its close button so › and × never collide.
  const chevronCollapse = findRule(rules, '.bot-work-matter-row:is(:hover, :focus-within) .bot-work-matter-chevron');
  assert.equal(chevronCollapse.decls.get('width'), '0');
  assert.equal(chevronCollapse.decls.get('opacity'), '0');
});

test('bot-work-panel.css restores Frost rounded row highlights, ::before dividers, confirm bar sizing, and reduced-motion rules', () => {
  const rules = readCssRules();

  const scrollRow = findRule(rules, '.bot-work-panel-scroll :is(.bot-work-panel-row, .bot-work-panel-link)');
  assert.equal(scrollRow.decls.get('border-radius'), 'var(--ui-radius-row)');
  assert.equal(scrollRow.decls.get('margin-inline'), '-6px');
  assert.equal(scrollRow.decls.get('width'), 'calc(100% + 12px)');
  assert.equal(scrollRow.decls.get('max-width'), 'none');
  assert.equal(scrollRow.decls.get('padding'), '8px');
  assert.equal(scrollRow.decls.get('min-height'), '42px');

  const scrollMain = findRule(rules, '.bot-work-panel-scroll .bot-work-matter-row > .bot-work-panel-row-main');
  assert.equal(scrollMain.decls.get('min-height'), '42px');
  assert.equal(scrollMain.decls.get('padding'), '8px');
  assert.equal(scrollMain.decls.get('border-radius'), 'var(--ui-radius-row)');
  assert.equal(scrollMain.decls.get('width'), undefined);

  const scrollMainHover = findRule(rules, '.bot-work-panel-scroll .bot-work-matter-row:is(:hover, :focus-within) > .bot-work-panel-row-main');
  assert.equal(scrollMainHover.decls.get('padding-inline-end'), '6px');

  // Confirm bar stays vertically centered in both 32px base rows and 42px scroll rows.
  const confirmBase = findRule(rules, '.bot-work-matter-confirm');
  assert.equal(confirmBase.decls.get('display'), 'flex');
  assert.equal(confirmBase.decls.get('align-items'), 'center');
  assert.equal(confirmBase.decls.get('min-height'), '32px');
  assert.equal(confirmBase.decls.get('padding'), '4px 8px');

  const confirmScroll = findRule(rules, '.bot-work-panel-scroll .bot-work-matter-confirm');
  assert.equal(confirmScroll.decls.get('min-height'), '42px');
  assert.equal(confirmScroll.decls.get('padding'), '6px 8px');

  const confirmRow = findRule(rules, '.bot-work-matter-row:has(.bot-work-matter-confirm)');
  assert.equal(confirmRow.decls.get('display'), 'flex');
  assert.equal(confirmRow.decls.get('align-items'), 'center');
  assert.equal(confirmRow.decls.get('background'), 'var(--paper-hover)');

  // Adjacent rows use ::before hairline dividers rather than border-top + border-radius: 0.
  const rowDivider = rules.find(rule =>
    rule.selector.includes('.bot-work-panel-row + .bot-work-panel-row')
    && rule.selector.endsWith('::before')
    && rule.decls.get('height') === '1px',
  );
  assert.ok(rowDivider, 'Expected ::before hairline divider for adjacent rows');
  assert.equal(rowDivider.decls.get('inset-inline'), '8px');

  const hiddenDivider = rules.find(rule =>
    rule.selector.includes('.bot-work-panel-row + .bot-work-panel-row:is(')
    && rule.selector.includes(':hover')
    && rule.selector.includes('[aria-current="true"]')
    && rule.selector.endsWith('::before')
    && rule.decls.get('opacity') === '0',
  );
  assert.ok(hiddenDivider, 'Expected ::before divider to hide on hovered / active / confirm rows and their neighbors');

  const brokenRowTopBorder = rules.find(rule =>
    rule.selector.includes('.bot-work-panel-row + .bot-work-panel-row')
    && !rule.selector.includes('::before')
    && (rule.decls.has('border-top') || rule.decls.get('border-radius') === '0'),
  );
  assert.equal(brokenRowTopBorder, undefined, 'Adjacent rows must not use border-top with border-radius: 0');

  // Nested history chain attempts stay inside their thread hairline without negative left bleed.
  const nestedChainRow = findRule(rules, '.bot-work-panel-scroll .bot-work-history-chain .bot-work-panel-row');
  assert.equal(nestedChainRow.decls.get('margin-inline'), '0');
  assert.equal(nestedChainRow.decls.get('width'), '100%');

  // History modal hover rule remains intact.
  assert.equal(findRule(rules, '.bot-work-history .bot-work-panel-row:hover').decls.get('background'), 'var(--paper-hover)');

  // Reduced motion suppresses transitions for rows, chevrons, close buttons, and dividers.
  const reducedMotion = rules.find(rule =>
    rule.media.some(query => query.includes('prefers-reduced-motion: reduce'))
    && rule.decls.get('transition-duration') === '0ms !important',
  );
  assert.ok(reducedMotion, 'Missing prefers-reduced-motion rule');
  assert.match(reducedMotion.selector, /\.bot-work-matter-chevron/);
  assert.match(reducedMotion.selector, /\.bot-work-panel-row::before/);
  assert.match(reducedMotion.selector, /\.bot-work-history/);
});

test('BotWorkSessionRow renders chevron hook and toggles quick-cancel confirmation cleanly with recovery', async () => {
  const opened: WorkPanelRow[] = [];
  let cancelCalls = 0;
  let cancelResult = false;
  const row = makeMatterRow();

  const view = mountRow({
    row,
    onOpen: item => opened.push(item),
    onQuickCancel: async () => {
      cancelCalls += 1;
      return cancelResult;
    },
  });

  // Initial state: main button has status + chevron hook, sibling close button is rendered.
  const initial = view.render();
  const initialHtml = renderToStaticMarkup(initial.tree);
  assert.match(initialHtml, /class="bot-work-panel-row bot-work-matter-row"/);
  assert.match(initialHtml, /class="bot-work-panel-row-main"/);
  assert.match(initialHtml, /class="peer-icon bot-work-matter-chevron" data-peer-icon="chevronRight"/);
  assert.match(initialHtml, /class="bot-work-matter-close"[^>]*aria-label="取消任务书 #12"/);
  assert.doesNotMatch(initialHtml, /bot-work-matter-confirm/);

  // Clicking close stops propagation (does not open the matter) and opens the inline confirm bar.
  let stopped = 0;
  const closeBtn = initial.nodes.find(node => node.props.className === 'bot-work-matter-close')!;
  closeBtn.props.onClick!({ stopPropagation: () => { stopped += 1; } });
  assert.equal(stopped, 1);
  assert.equal(opened.length, 0);

  const confirming = view.render();
  const confirmBar = confirming.nodes.find(node => node.props.className === 'bot-work-matter-confirm');
  assert.ok(confirmBar);
  assert.equal(confirmBar.props.role, 'group');
  assert.match(textOf(confirmBar), /取消任务书 #12？/);

  // Clicking "算了" returns to the default close button without calling onQuickCancel.
  const confirmButtons = confirming.nodes.filter(node => node.type === 'button' && node.props.className !== 'bot-work-panel-row-main');
  const keepBtn = confirmButtons.find(node => textOf(node) === '算了')!;
  const confirmBtn = confirmButtons.find(node => node.props.className === 'is-confirm')!;
  assert.equal(textOf(confirmBtn), '确认取消');
  keepBtn.props.onClick!();
  assert.equal(cancelCalls, 0);
  assert.ok(view.render().nodes.some(node => node.props.className === 'bot-work-matter-close'));

  // Re-open confirm bar and simulate failed cancel: stays open and recovers buttons from disabled state.
  view.render().nodes.find(node => node.props.className === 'bot-work-matter-close')!.props.onClick!({ stopPropagation() {} });
  view.render().nodes.find(node => node.props.className === 'is-confirm')!.props.onClick!();
  assert.equal(view.render().nodes.find(node => node.props.className === 'is-confirm')?.props.disabled, true);
  await setImmediate();
  assert.equal(cancelCalls, 1);
  assert.equal(view.render().nodes.find(node => node.props.className === 'is-confirm')?.props.disabled, false);

  // Retry succeeds: exits confirmation cleanly.
  cancelResult = true;
  view.render().nodes.find(node => node.props.className === 'is-confirm')!.props.onClick!();
  await setImmediate();
  assert.equal(cancelCalls, 2);
  assert.ok(view.render().nodes.some(node => node.props.className === 'bot-work-matter-close'));
});

test('non-cancelable matter rows render as a single button without a quick-close control', () => {
  const delivered = makeMatterRow({ status: 'delivered', lifecycleState: 'done', needsYou: false });
  const view = mountRow({
    row: delivered,
    locale: 'en-US',
    onQuickCancel: async () => true,
  });
  const html = renderToStaticMarkup(view.render().tree);
  assert.match(html, /^<button type="button" class="bot-work-panel-row"/);
  assert.match(html, /class="peer-icon bot-work-matter-chevron" data-peer-icon="chevronRight"/);
  assert.doesNotMatch(html, /bot-work-matter-row|bot-work-matter-close|bot-work-matter-confirm/);
});

test('BotWorkSessionRow separates active pulsing dots from static awaiting/waiting dots and danger review_failed', () => {
  for (const activeCase of [
    { label: 'running', overrides: { status: 'in_progress' as const, lifecycleState: 'working' as const, needsYou: false, waitingOn: undefined }, expectedPhase: undefined },
    { label: 'reviewing', overrides: { status: 'pending' as const, lifecycleState: 'in_review' as const, needsYou: false, waitingOn: undefined, candidateReview: { phase: 'reviewing' as const } }, expectedPhase: 'reviewing' },
    { label: 'verifying', overrides: { status: 'in_progress' as const, lifecycleState: 'working' as const, needsYou: false, waitingOn: undefined, candidateReview: { phase: 'verifying' as const } }, expectedPhase: 'verifying' },
    { label: 'submitting', overrides: { status: 'in_progress' as const, lifecycleState: 'in_review' as const, needsYou: false, waitingOn: undefined, candidateReview: { phase: 'submitting' as const } }, expectedPhase: 'submitting' },
  ]) {
    const view = mountRow({ row: makeMatterRow(activeCase.overrides) });
    const html = renderToStaticMarkup(view.render().tree);
    assert.match(html, /class="bot-work-status-dot"[^>]*data-active="true"/, `${activeCase.label} must mark status dot active`);
    if (activeCase.expectedPhase) {
      assert.match(html, new RegExp(`class="bot-work-status-dot"[^>]*data-review-phase="${activeCase.expectedPhase}"`), `${activeCase.label} must expose data-review-phase`);
    }
  }

  for (const staticCase of [
    { label: 'awaiting_review', overrides: { status: 'pending' as const, lifecycleState: 'in_review' as const, needsYou: false, waitingOn: undefined, candidateReview: { phase: 'awaiting_review' as const } } },
    { label: 'awaiting_confirmation', overrides: { status: 'pending' as const, lifecycleState: 'in_review' as const, needsYou: false, waitingOn: undefined, candidateReview: { phase: 'awaiting_confirmation' as const } } },
    { label: 'waiting', overrides: { status: 'waiting' as const, lifecycleState: 'waiting_input' as const, needsYou: false, waitingOn: 'parent_bot' as const } },
    { label: 'attention', overrides: { status: 'in_progress' as const, lifecycleState: 'waiting_input' as const, needsYou: true, waitingOn: 'owner' as const } },
  ]) {
    const view = mountRow({ row: makeMatterRow(staticCase.overrides) });
    const html = renderToStaticMarkup(view.render().tree);
    assert.doesNotMatch(html, /class="bot-work-status-dot"[^>]*data-active="true"/, `${staticCase.label} must remain static`);
  }

  const failedView = mountRow({
    row: makeMatterRow({
      status: 'pending',
      lifecycleState: 'in_review',
      needsYou: false,
      waitingOn: undefined,
      candidateReview: { phase: 'review_failed', reasonCode: 'WAKE_FAILED' },
    }),
  });
  const failedHtml = renderToStaticMarkup(failedView.render().tree);
  assert.match(failedHtml, /class="bot-work-status-dot"[^>]*data-review-phase="review_failed"/);
  assert.doesNotMatch(failedHtml, /class="bot-work-status-dot"[^>]*data-active="true"/);
});

test('bot-work-panel.css defines Frost active dot pulse/ripple, review_failed danger tone, hidden pause, reduced-motion, and forced-colors', () => {
  const rules = readCssRules();

  const activeDot = findRule(rules, '.bot-work-status-dot[data-active="true"]');
  assert.match(activeDot.decls.get('animation') ?? '', /motion-pulse-soft\s+var\(--za-motion-attention-pulse\)/);

  const activeRipple = findRule(rules, '.bot-work-status-dot[data-active="true"]::after');
  assert.match(activeRipple.decls.get('animation') ?? '', /motion-ripple\s+var\(--za-motion-attention-pulse\)/);
  assert.equal(activeRipple.decls.get('pointer-events'), 'none');

  const dangerDot = rules.find(rule =>
    rule.media.length === 0
    && rule.selector.includes('.bot-work-status-dot')
    && rule.selector.includes('[data-review-phase="review_failed"]'),
  );
  assert.ok(dangerDot, 'Expected danger color rule for review_failed status dot');
  assert.equal(dangerDot.decls.get('--work-status-dot'), 'var(--state-danger)');

  const hiddenPause = rules.find(rule =>
    rule.media.length === 0
    && rule.selector.includes('.bot-work-panel[aria-hidden="true"] .bot-work-status-dot[data-active="true"]')
    && rule.decls.get('animation') === 'none',
  );
  assert.ok(hiddenPause, 'Expected aria-hidden animation pause for active status dot');

  const hiddenRipple = rules.find(rule =>
    rule.media.length === 0
    && rule.selector === '.bot-work-panel[aria-hidden="true"] .bot-work-status-dot[data-active="true"]::after'
    && rule.decls.get('display') === 'none',
  );
  assert.ok(hiddenRipple, 'Expected aria-hidden display:none for active status dot ripple');

  const reducedDot = rules.find(rule =>
    rule.media.some(query => query.includes('prefers-reduced-motion: reduce'))
    && rule.selector === '.bot-work-status-dot[data-active="true"]'
    && rule.decls.get('animation') === 'none',
  );
  assert.ok(reducedDot, 'Expected reduced-motion pause for active status dot');

  const reducedRipple = rules.find(rule =>
    rule.media.some(query => query.includes('prefers-reduced-motion: reduce'))
    && rule.selector === '.bot-work-status-dot[data-active="true"]::after'
    && rule.decls.get('display') === 'none'
    && rule.decls.get('animation') === 'none',
  );
  assert.ok(reducedRipple, 'Expected reduced-motion hide/pause for active status dot ripple');

  const forcedDot = rules.find(rule =>
    rule.media.some(query => query.includes('forced-colors: active'))
    && rule.selector === '.bot-work-status-dot'
    && rule.decls.get('background') === 'ButtonText',
  );
  assert.ok(forcedDot, 'Expected forced-colors styling for .bot-work-status-dot');
});

function makeSessionRow(options: {
  sessionId: string;
  title: string;
  lane: 'needsYou' | 'doing' | 'closed';
  status: 'attention' | 'running' | 'delivered';
  runtimeIdentity?: { runRuntimeKind: string; manifestId?: string };
}): WorkPanelRow {
  const session = drawerState.readDrawerSession({
    sessionId: options.sessionId,
    title: options.title,
    status: options.status === 'attention' ? 'waiting_user' : options.status === 'running' ? 'running' : 'accepted',
    runtimeIdentity: options.runtimeIdentity,
    followUp: options.lane === 'needsYou'
      ? { owner: 'user', inCurrentList: true, reason: 'awaiting_human_gate' }
      : options.lane === 'doing'
        ? { owner: 'bot', inCurrentList: true, reason: 'live_execution' }
        : { owner: 'none', inCurrentList: false, reason: 'settled' },
  })!;
  return {
    id: `task:${session.sessionId}`,
    sessionId: session.sessionId,
    lane: options.lane,
    status: options.status,
    title: options.title,
    timestamp: '2026-12-12T00:31:00.000Z',
    target: { kind: 'task', id: session.sessionId },
    session,
  };
}

function extractTitleInnerHtml(html: string): string {
  const match = html.match(/<span class="bot-work-panel-row-title">([\s\S]*?)<\/span>(?=<span class="(?:bot-work-matter-status|bot-work-panel-pending|bot-work-panel-row-dot)"|<time\b|<\/button>)/);
  assert.ok(match, `Missing .bot-work-panel-row-title in markup: ${html}`);
  return match[1]!;
}

test('bot-work-panel.css aligns row title engine icon and truncated title text on a single horizontal flex line', () => {
  const rules = readCssRules();

  const rowTitle = findRule(rules, '.bot-work-panel-row-title');
  assert.equal(rowTitle.decls.get('display'), 'flex');
  assert.equal(rowTitle.decls.get('align-items'), 'center');
  assert.equal(rowTitle.decls.get('gap'), '5px');
  assert.equal(rowTitle.decls.get('flex'), '1 1 auto');
  assert.equal(rowTitle.decls.get('min-width'), '0');
  assert.equal(rowTitle.decls.get('flex-direction'), undefined, '.bot-work-panel-row-title must stay a horizontal flex row');
  assert.equal(rowTitle.decls.get('overflow'), undefined, 'overflow must live on .bot-work-panel-row-title-text');
  assert.equal(rowTitle.decls.get('text-overflow'), undefined, 'text-overflow must live on .bot-work-panel-row-title-text');
  assert.equal(rowTitle.decls.get('white-space'), undefined, 'white-space must live on .bot-work-panel-row-title-text');

  // Both official brand icons (.runtime-brand-icon) and unregistered ACP cube icons (> svg) keep flex: none.
  const iconRule = findRule(rules, '.bot-work-panel-row-title > .runtime-brand-icon, .bot-work-panel-row-title > svg');
  assert.equal(iconRule.decls.get('flex'), 'none');

  // Dedicated child span owns single-line ellipsis truncation so display: block on svg.runtime-brand-icon never wraps title text.
  const titleText = findRule(rules, '.bot-work-panel-row-title-text');
  assert.equal(titleText.decls.get('flex'), '1');
  assert.equal(titleText.decls.get('min-width'), '0');
  assert.equal(titleText.decls.get('overflow'), 'hidden');
  assert.equal(titleText.decls.get('text-overflow'), 'ellipsis');
  assert.equal(titleText.decls.get('white-space'), 'nowrap');
});

test('BotWorkSessionRow renders engine badge and title-text as direct flex siblings across external ACP, official CLI, cube, and peer rows', () => {
  const cases = [
    {
      label: 'antigravity-acp needsYou row',
      row: makeSessionRow({
        sessionId: 'ag-needs-you',
        title: 'Antigravity 待你确认的长标题任务验证单行省略',
        lane: 'needsYou',
        status: 'attention',
        runtimeIdentity: { runRuntimeKind: 'acp', manifestId: 'antigravity-acp' },
      }),
      expectedKind: 'antigravity-acp',
      expectedBrand: 'antigravity-acp',
      officialBrandIcon: true,
    },
    {
      label: 'codex needsYou row',
      row: makeSessionRow({
        sessionId: 'codex-needs-you',
        title: 'Codex 待处理变更确认',
        lane: 'needsYou',
        status: 'attention',
        runtimeIdentity: { runRuntimeKind: 'codex' },
      }),
      expectedKind: 'codex',
      expectedBrand: 'codex-acp',
      officialBrandIcon: true,
    },
    {
      label: 'claude_code doing row',
      row: makeSessionRow({
        sessionId: 'claude-doing',
        title: 'Claude Code 正在执行回归测试',
        lane: 'doing',
        status: 'running',
        runtimeIdentity: { runRuntimeKind: 'claude_code' },
      }),
      expectedKind: 'claude-code',
      expectedBrand: 'claude-acp',
      officialBrandIcon: true,
    },
    {
      label: 'custom ACP cube closed row',
      row: makeSessionRow({
        sessionId: 'custom-acp-closed',
        title: '自定义 ACP 引擎历史任务',
        lane: 'closed',
        status: 'delivered',
        runtimeIdentity: { runRuntimeKind: 'acp', manifestId: 'custom-acp' },
      }),
      expectedKind: 'acp',
      expectedBrand: 'cube',
      officialBrandIcon: false,
    },
    {
      label: 'peer native needsYou row',
      row: makeSessionRow({
        sessionId: 'peer-native',
        title: 'Peer 原生任务待确认',
        lane: 'needsYou',
        status: 'attention',
        runtimeIdentity: { runRuntimeKind: 'peer' },
      }),
      expectedKind: null,
      expectedBrand: null,
      officialBrandIcon: false,
    },
    {
      label: 'peer omitted runtimeIdentity doing row',
      row: makeSessionRow({
        sessionId: 'peer-omitted',
        title: 'Peer 未指定 runtimeIdentity 运行中',
        lane: 'doing',
        status: 'running',
      }),
      expectedKind: null,
      expectedBrand: null,
      officialBrandIcon: false,
    },
  ] as const;

  for (const item of cases) {
    const html = renderToStaticMarkup(mountRow({ row: item.row }).render().tree);
    const titleInner = extractTitleInnerHtml(html);

    if (item.expectedBrand) {
      const iconPattern = item.officialBrandIcon
        ? new RegExp(
            `^<svg\\b[^>]*class="runtime-brand-icon"[^>]*data-executor-kind="${item.expectedKind}"[^>]*data-runtime-brand="${item.expectedBrand}"[^>]*>[\\s\\S]*</svg><span class="bot-work-panel-row-title-text">${item.row.title}</span>$`,
          )
        : new RegExp(
            `^<svg\\b[^>]*data-executor-kind="${item.expectedKind}"[^>]*data-runtime-brand="${item.expectedBrand}"[^>]*>[\\s\\S]*</svg><span class="bot-work-panel-row-title-text">${item.row.title}</span>$`,
          );
      assert.match(titleInner, iconPattern, `${item.label} should place badge svg and .bot-work-panel-row-title-text as direct siblings`);
      if (!item.officialBrandIcon) {
        assert.doesNotMatch(titleInner, /runtime-brand-icon/, `${item.label} cube svg must not carry official .runtime-brand-icon class`);
      }
    } else {
      assert.equal(
        titleInner,
        `<span class="bot-work-panel-row-title-text">${item.row.title}</span>`,
        `${item.label} should render only .bot-work-panel-row-title-text with no engine badge`,
      );
    }

    if (item.row.status === 'attention') {
      assert.match(html, /class="bot-work-panel-pending"/, `${item.label} should retain attention status pill`);
    }
  }
});

test('waiting rows show only the specific hint and keep the full context accessible', () => {
  for (const [waitingOn, hint] of [['parent_bot', '等待主 Bot 回复'], ['external', '等待外部引擎']] as const) {
    const row = makeMatterRow({ number: 57, status: 'waiting', lifecycleState: 'waiting_input', needsYou: false, waitingOn });
    for (const onQuickCancel of [undefined, async () => true]) {
      const { nodes } = mountRow({ row, onQuickCancel }).render();
      const status = nodes.find(node => node.props.className === 'bot-work-matter-status');
      assert.equal(textOf(status), hint);
      const button = nodes.find(node => node.props['aria-label']?.startsWith('#57'));
      for (const label of [button?.props.title, button?.props['aria-label']]) {
        assert.ok(label?.includes(row.title) && label.includes('等待输入') && label.includes(hint));
      }
    }
  }
});

test('Work Panel matter row shows L1 dirty_worktree warn fact with warning dot CSS and keeps L2 rejected as verificationFailed', () => {
  const dirtySession = drawerState.readDrawerSession({
    sessionId: 'sess-dirty',
    matterId: 'matter-2',
    status: 'result_ready',
    title: '托管工作树改动检查',
    followUp: { owner: 'bot', inCurrentList: true, reason: 'verification_failed' },
    verificationV2: {
      revision: 'rev-1',
      execution_status: 'completed',
      delivery_validity: 'valid',
      deterministic_gate: { state: 'blocked', codes: ['dirty_worktree'] },
      semantic_verification: null,
    },
  })!;
  const dirtyRow: WorkPanelRow = {
    ...makeMatterRow({
      matterId: 'matter-2',
      number: 2,
      title: '托管工作树改动检查',
      status: 'in_progress',
      lifecycleState: 'in_review',
      latestRunHostStatus: 'verification_failed',
      needsYou: false,
      waitingOn: undefined,
    }),
    status: 'verification_failed',
    lane: 'doing',
    target: {
      kind: 'matter',
      matter: {
        matterId: 'matter-2',
        number: 2,
        title: '托管工作树改动检查',
        status: 'in_progress',
        lifecycleState: 'in_review',
        latestRunHostStatus: 'verification_failed',
        needsYou: false,
        revision: 2,
        briefRevision: 1,
        waitReason: null,
        cancelReason: null,
        cancelSettling: false,
        lastEffectiveChangeAt: '2026-12-12T00:31:00.000Z',
      },
      workSessions: [dirtySession],
    },
  };

  const zhHtml = renderToStaticMarkup(mountRow({ row: dirtyRow, locale: 'zh-CN' }).render().tree);
  assert.match(zhHtml, /class="bot-work-status-dot"[^>]*data-tone="warn"/);
  assert.ok(zhHtml.includes('工作树有未提交改动'), zhHtml);
  assert.ok(!zhHtml.includes('核对未通过'), zhHtml);

  const enHtml = renderToStaticMarkup(mountRow({ row: dirtyRow, locale: 'en-US' }).render().tree);
  assert.match(enHtml, /class="bot-work-status-dot"[^>]*data-tone="warn"/);
  assert.ok(enHtml.includes('Worktree has uncommitted changes'), enHtml);
  assert.ok(!enHtml.includes('Verification failed'), enHtml);

  const l2Session = drawerState.readDrawerSession({
    sessionId: 'sess-l2',
    matterId: 'matter-2',
    status: 'result_ready',
    title: '独立核验失败',
    followUp: { owner: 'bot', inCurrentList: true, reason: 'verification_failed' },
    verificationV2: {
      revision: 'rev-2',
      execution_status: 'completed',
      delivery_validity: 'valid',
      deterministic_gate: { state: 'passed', codes: [] },
      semantic_verification: { state: 'rejected', verdict: 'rejected', summary: 'Mismatch' },
    },
  })!;
  const l2Row: WorkPanelRow = {
    ...dirtyRow,
    target: { kind: 'matter', matter: (dirtyRow.target as { kind: 'matter'; matter: MatterSummary }).matter, workSessions: [l2Session] },
  };
  const l2Html = renderToStaticMarkup(mountRow({ row: l2Row, locale: 'zh-CN' }).render().tree);
  assert.ok(l2Html.includes('核对未通过'), l2Html);
  assert.doesNotMatch(l2Html, /data-tone="warn"/);

  const css = readFileSync(new URL('../styles/bot-work-panel.css', import.meta.url), 'utf8');
  assert.match(css, /\.bot-work-status-dot\[data-tone="warn"\]\s*\{\s*--work-status-dot:\s*var\(--state-warning\);/);
});

test('Item #578: BotWorkSessionRow suppresses stale 15h 55m duration on queued/unstarted matters even with legacy workSessions', () => {
  const staleSession = drawerState.readDrawerSession({
    sessionId: 'sess-legacy-30',
    matterId: 'matter-30',
    status: 'paused',
    title: '历史未关闭任务 #30',
    startedAt: '2026-12-17T00:00:00.000Z',
    endedAt: '2026-12-17T15:55:00.000Z',
  })!;
  const baseMatter: MatterSummary = {
    matterId: 'matter-30',
    number: 30,
    title: '历史遗留任务书',
    status: 'pending',
    needsYou: false,
    revision: 1,
    briefRevision: 1,
    waitReason: null,
    cancelReason: null,
    cancelSettling: false,
    lastEffectiveChangeAt: '2026-12-17T15:55:00.000Z',
  };
  const unstartedPresentation = {
    phase: 'queued' as const,
    tone: 'neutral' as const,
    badgeLabel: { zh: '未启动', en: 'Not started' },
    detailLine: {
      zh: '历史未关闭任务，可核对并关闭或重新派发',
      en: 'Legacy unclosed task; reconcile & close or dispatch again',
    },
    attentionFlags: [],
    durationMs: (15 * 60 + 55) * 60 * 1000,
    actions: [
      {
        actionId: 'close_matter-matter-30',
        kind: 'close_matter' as const,
        label: { zh: '核对并关闭', en: 'Reconcile & close' },
        enabled: true,
        priority: 15,
      },
    ],
  };
  const row: WorkPanelRow = {
    ...makeMatterRow({
      matterId: 'matter-30',
      number: 30,
      title: '历史遗留任务书',
      status: 'pending',
      needsYou: false,
    }),
    status: 'idle',
    lane: 'doing',
    target: {
      kind: 'matter',
      matter: { ...baseMatter, presentation: unstartedPresentation },
      workSessions: [staleSession],
    },
  };

  const zhHtml = renderToStaticMarkup(mountRow({ row, locale: 'zh-CN' }).render().tree);
  assert.ok(zhHtml.includes('未启动'), zhHtml);
  assert.match(zhHtml, /class="bot-work-status-dot"[^>]*data-status="idle"/);
  assert.doesNotMatch(zhHtml, /bot-work-matter-duration/);
  assert.ok(!zhHtml.includes('15h 55m'), zhHtml);

  const enHtml = renderToStaticMarkup(mountRow({ row, locale: 'en-US' }).render().tree);
  assert.ok(enHtml.includes('Not started'), enHtml);
  assert.doesNotMatch(enHtml, /bot-work-matter-duration/);
  assert.ok(!enHtml.includes('15h 55m'), enHtml);

  const queuedRow: WorkPanelRow = {
    ...row,
    target: {
      kind: 'matter',
      matter: {
        ...baseMatter,
        presentation: {
          ...unstartedPresentation,
          badgeLabel: { zh: '排队中', en: 'Queued' },
          detailLine: undefined,
        },
      },
      workSessions: [staleSession],
    },
  };
  const queuedHtml = renderToStaticMarkup(mountRow({ row: queuedRow, locale: 'zh-CN' }).render().tree);
  assert.ok(queuedHtml.includes('排队中'), queuedHtml);
  assert.doesNotMatch(queuedHtml, /bot-work-matter-duration/);
  assert.ok(!queuedHtml.includes('15h 55m'), queuedHtml);
});
