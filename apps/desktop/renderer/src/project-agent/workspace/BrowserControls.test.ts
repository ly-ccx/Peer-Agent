import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import { Children, createElement, isValidElement, type ReactElement, type ReactNode } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import * as jsxRuntime from 'react/jsx-runtime';
import ts from 'typescript';

type VNode = ReactElement<Record<string, unknown> & { children?: ReactNode }>;

function descendants(tree: ReactNode): VNode[] {
  return Children.toArray(tree).filter(isValidElement).flatMap((element) => {
    const node = element as VNode;
    return [node, ...descendants(node.props.children)];
  });
}

function createHarness() {
  const source = readFileSync(new URL('./BrowserControls.tsx', import.meta.url), 'utf8');
  const compiled = ts.transpileModule(source, {
    compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX, target: ts.ScriptTarget.ES2022 },
  }).outputText;

  const states: unknown[] = [];
  let cursor = 0;

  const fakeReact = {
    useCallback: <T>(fn: T) => fn,
    useEffect: () => {},
    useId: () => 'browser-controls-title',
    useRef: (initial: unknown) => ({ current: initial }),
    useState: (initial: unknown) => {
      const slot = cursor++;
      if (!(slot in states)) states[slot] = initial;
      const setState = (next: unknown) => {
        states[slot] = typeof next === 'function' ? (next as (prev: unknown) => unknown)(states[slot]) : next;
      };
      return [states[slot], setState];
    },
  };

  function PeerIcon({ name, size, className }: { name: string; size?: number; className?: string }) {
    return createElement('svg', {
      className: ['peer-icon', className].filter(Boolean).join(' '),
      'data-icon': name,
      width: size ?? 16,
      height: size ?? 16,
    });
  }

  const exports: { BrowserControls?: (props: Record<string, unknown>) => ReactNode } = {};
  runInNewContext(compiled, {
    exports,
    require(id: string) {
      if (id === 'react') return fakeReact;
      if (id === 'react/jsx-runtime') return jsxRuntime;
      if (id.endsWith('.css')) return {};
      if (id === '../../ui/CopyButton') return { CopyButton: () => null };
      if (id === '../../ui/EmptyState') return { EmptyState: () => null };
      if (id === '../../ui/icons') return { PeerIcon, CraftedObjectIcon: () => null };
      if (id === '../state/useInputRecovery') return { inputRecoveryFor: () => ({}) };
      if (id === '../../clientApi') return { clientApi: { projectAgentWorkspaceRequest: async () => ({ ok: true }) } };
      if (id === '../../ui/resources/useResourceState') {
        return { useResourceRead: () => ({ value: { profiles: [], selections: [] }, error: false, reload: () => {} }) };
      }
      throw new Error(`Unexpected import ${id}`);
    },
  });

  assert.equal(typeof exports.BrowserControls, 'function');
  return {
    render(zh = true) {
      cursor = 0;
      return exports.BrowserControls!({ workspaceId: 'bot-1', conversationId: 'conv-1', zh });
    },
  };
}

test('BrowserControls renders a Frost disclosure toggle with chevronRight and expands/collapses aria-expanded cleanly', () => {
  const harness = createHarness();

  const closedTree = harness.render(true);
  const closedNodes = descendants(closedTree);
  const closedButton = closedNodes.find((node) => node.type === 'button' && node.props.className === 'ws-browser-toggle');
  assert.ok(closedButton, 'missing .ws-browser-toggle button');
  assert.equal(closedButton.props['aria-expanded'], false);
  const closedHtml = renderToStaticMarkup(closedButton);
  assert.match(closedHtml, />浏览器会话与配置</);
  assert.match(closedHtml, /class="peer-icon ws-browser-toggle-chevron" data-icon="chevronRight" width="14" height="14"/);
  assert.equal(closedNodes.some((node) => node.type === 'fieldset'), false);

  // Toggle open
  (closedButton.props.onClick as () => void)();
  const openTree = harness.render(true);
  const openNodes = descendants(openTree);
  const openButton = openNodes.find((node) => node.type === 'button' && node.props.className === 'ws-browser-toggle');
  assert.ok(openButton);
  assert.equal(openButton.props['aria-expanded'], true);
  assert.equal(openNodes.some((node) => typeof node.type === 'function' && node.type.name === 'BrowserSelection'), true);

  // Toggle closed again & verify English copy
  (openButton.props.onClick as () => void)();
  const reclosedTree = harness.render(false);
  const reclosedNodes = descendants(reclosedTree);
  const reclosedButton = reclosedNodes.find((node) => node.type === 'button' && node.props.className === 'ws-browser-toggle');
  assert.ok(reclosedButton);
  assert.equal(reclosedButton.props['aria-expanded'], false);
  assert.match(renderToStaticMarkup(reclosedButton), />Browser sessions and profiles</);
  assert.equal(reclosedNodes.some((node) => typeof node.type === 'function' && node.type.name === 'BrowserSelection'), false);
});

test('BrowserControls styles align permissions disclosure row with .bot-permissions-global and polish standalone toggle', () => {
  const controlsCss = readFileSync(new URL('./browser-controls.css', import.meta.url), 'utf8');
  const settingsCss = readFileSync(new URL('../styles/bot-settings.css', import.meta.url), 'utf8');
  const workspaceCss = readFileSync(new URL('../styles/persistent-workspace.css', import.meta.url), 'utf8');

  // Standalone Frost control + chevron rotation + reduced-motion guard.
  assert.match(
    controlsCss,
    /\.ws-browser-toggle\s*\{[^}]*display:\s*flex;[^}]*align-items:\s*center;[^}]*justify-content:\s*space-between;[^}]*width:\s*100%;[^}]*border-radius:\s*var\(--ui-radius-control-compact\);[^}]*background:\s*var\(--control-fill\);/,
  );
  assert.match(controlsCss, /\.ws-browser-toggle:focus-visible\s*\{[^}]*outline:\s*var\(--ui-focus-width\) solid var\(--ui-focus-color\);/);
  assert.match(controlsCss, /\.ws-browser-toggle\[aria-expanded='true'\] \.ws-browser-toggle-chevron\s*\{[^}]*transform:\s*rotate\(90deg\);/);
  assert.match(controlsCss, /@media \(prefers-reduced-motion:\s*reduce\)\s*\{[\s\S]*?\.ws-browser-toggle-chevron\s*\{[^}]*transition:\s*none;/);

  // Permissions tab full-width borderless Frost disclosure row aligned with .bot-permissions-global.
  assert.match(
    settingsCss,
    /\.bot-permissions-tab \.ws-bot-rules \.ws-browser-controls\s*\{[^}]*padding:\s*0;[^}]*margin:\s*0;/,
  );
  assert.match(
    settingsCss,
    /\.bot-permissions-tab \.ws-bot-rules \.ws-browser-controls > \.ws-browser-toggle\s*\{[^}]*display:\s*flex;[^}]*align-items:\s*center;[^}]*justify-content:\s*space-between;[^}]*width:\s*100%;[^}]*min-height:\s*36px;[^}]*padding:\s*10px 0;[^}]*border:\s*0;[^}]*border-top:\s*1px solid color-mix\(in srgb, var\(--chrome-hairline\) 75%, transparent\);[^}]*border-radius:\s*0;[^}]*background:\s*transparent;[^}]*color:\s*var\(--graphite-base\);[^}]*font-size:\s*12\.5px;[^}]*font-weight:\s*550;[^}]*cursor:\s*pointer;/,
  );
  assert.match(
    settingsCss,
    /\.bot-permissions-tab \.ws-bot-rules \.ws-browser-controls > \.ws-browser-toggle:focus-visible\s*\{[^}]*outline:\s*var\(--ui-focus-width\) solid var\(--ui-focus-color\);/,
  );

  // Generic boxed .ws-bot-rules button reset does not collide with .ws-browser-toggle.
  assert.match(workspaceCss, /\.ws-bot-rules button:not\(\.matter-text-button\):not\(\.ws-browser-toggle\):not\(\[role='menuitem'\]\)/);
  assert.doesNotMatch(controlsCss, /#[0-9a-fA-F]{3,8}\b/);
  assert.doesNotMatch(controlsCss, /--azure-trace/);
});
