import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

const read = (rel: string) => readFileSync(new URL(rel, import.meta.url), 'utf8');

function block(source: string, selector: string, fromIndex = 0): string {
  const start = source.indexOf(selector, fromIndex);
  assert.notEqual(start, -1, `missing selector block: ${selector}`);
  const open = source.indexOf('{', start);
  let depth = 0;
  for (let index = open; index < source.length; index += 1) {
    if (source[index] === '{') depth += 1;
    if (source[index] === '}') depth -= 1;
    if (depth === 0) return source.slice(start, index + 1);
  }
  throw new Error(`unclosed ${selector}`);
}

test('bot thread and programmatic message jump targets suppress native/outer focus borders', () => {
  const css = read('../styles/bot-conversation.css');

  const threadFocus = block(css, '.bot-thread:focus,');
  assert.match(threadFocus, /\.bot-thread:focus,\s*\.bot-thread:focus-visible\s*\{/);
  assert.match(threadFocus, /outline:\s*none;/);
  assert.match(threadFocus, /box-shadow:\s*none;/);

  const rowFocus = block(css, '.bot-thread-row:focus,');
  assert.match(rowFocus, /\.bot-thread-row:focus-visible/);
  assert.match(rowFocus, /\.bot-thread :is\(\.bot-reply, \.bot-user, \.bot-system, \.bot-context-boundary, \.bot-reply-alias\)\[tabindex="-1"\]:focus/);
  assert.match(rowFocus, /\.bot-thread :is\(\.bot-reply, \.bot-user, \.bot-system, \.bot-context-boundary, \.bot-reply-alias\)\[tabindex="-1"\]:focus-visible/);
  assert.match(rowFocus, /outline:\s*none;/);
  assert.match(rowFocus, /box-shadow:\s*none;/);

  // Interactive controls inside the thread retain their keyboard focus rings.
  assert.match(block(css, '.bot-thread-older:focus-visible'), /outline:\s*2px solid/);
  assert.match(block(css, '.bot-thread-latest:focus-visible,'), /outline:\s*2px solid/);
});

test('homologous large scroll containers and focusable panels suppress clipped outer focus outlines', () => {
  const checks: Array<{ file: string; selector: string; expectNoShadow?: boolean }> = [
    { file: '../../chat/styles/chat-surface.css', selector: '.chat-thread:focus,', expectNoShadow: true },
    { file: '../styles/bot-list.css', selector: '.bot-list:focus,' },
    { file: '../styles/bot-list.css', selector: '.bot-main:focus,' },
    { file: '../styles/bot-drawer.css', selector: '.bot-drawer-pane:focus,', expectNoShadow: true },
    { file: '../../styles/workbench.css', selector: '.workbench-view:focus,', expectNoShadow: true },
    { file: '../../settings/runtime-engines.css', selector: '.runtime-detail-body:focus,', expectNoShadow: true },
    { file: '../../capabilities/capability-workbench.css', selector: '.capability-sections:focus,', expectNoShadow: true },
    { file: '../../app/components/provider-settings.css', selector: '.provider-detail [role="tabpanel"]:focus,', expectNoShadow: true },
    { file: '../../styles/overlay.css', selector: '.pa-overlay-panel:focus,' },
    { file: '../../app/components/overflow-menu.css', selector: '.pa-overflow-menu:focus,' },
    { file: '../../ui/model-picker/model-selection.css', selector: '.model-selection-panel:focus,' },
    { file: '../../workbench/resource-workspace.css', selector: '.resource-detail-heading > span[tabindex="-1"]:focus,' },
  ];

  for (const { file, selector, expectNoShadow } of checks) {
    const css = read(file);
    const rule = block(css, selector);
    assert.match(rule, /:focus-visible/, `${file} ${selector} must also cover :focus-visible`);
    assert.match(rule, /outline:\s*none;/, `${file} ${selector} must clear outline`);
    if (expectNoShadow) {
      assert.match(rule, /box-shadow:\s*none;/, `${file} ${selector} must clear box-shadow`);
    }
  }

  // Sidebar list still renders keyboard focus ring on the highlighted row.
  const botListCss = read('../styles/bot-list.css');
  assert.match(block(botListCss, '.bot-list:focus-visible .bot-row.is-highlighted'), /outline:\s*var\(--ui-focus-width\) solid var\(--ui-focus-color\)/);

  // Workbench scroll/preview panes all live in the shared suppression block.
  const workbenchRule = block(read('../../styles/workbench.css'), '.workbench-view:focus,');
  for (const name of ['.document-page', '.browser-webview', '.resource-tab-strip']) {
    assert.ok(workbenchRule.includes(`${name}:focus`), `workbench.css missing ${name}:focus`);
    assert.ok(workbenchRule.includes(`${name}:focus-visible`), `workbench.css missing ${name}:focus-visible`);
  }

  // Secondary scroll regions keep inset :focus-visible rings and suppress mouse-click outlines.
  const insetRegions: Array<{ file: string; name: string }> = [
    { file: '../styles/task-working-plan-strip.css', name: '.bot-working-plan-scroll' },
    { file: '../coordination/coordination.css', name: '.bot-coordination-entries' },
    { file: '../styles/bot-work-panel.css', name: '.bot-work-material-code' },
    { file: '../../workbench/interactive/interactive-results.css', name: '.interactive-table-scroll' },
  ];
  for (const { file, name } of insetRegions) {
    const css = read(file);
    assert.match(block(css, `${name}:focus:not(:focus-visible)`), /outline:\s*none;/, `${file} ${name}`);
    assert.match(css, new RegExp(`${name.replace('.', '\\.')}:focus-visible\\s*\\{[^}]*outline-offset:\\s*calc\\(-1 \\* var\\(--ui-focus-width\\)\\)`), `${file} ${name} inset focus-visible`);
  }
});
