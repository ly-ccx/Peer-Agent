import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

const renderer = new URL('../', import.meta.url);
const read = (relativePath: string) => readFileSync(new URL(relativePath, renderer), 'utf8');

const headers = [
  ['project-agent/styles/bot-list.css', '.bot-main-head'],
  ['project-agent/styles/bot-matter.css', '.bot-main-head.is-matter'],
  ['project-agent/styles/bot-reply-trace.css', '.bot-trace-header'],
  ['project-agent/styles/bot-drawer.css', '.bot-drawer-chrome'],
  ['project-agent/styles/bot-drawer.css', '.bot-drawer-chrome.bot-drawer-chrome--bar'],
  ['project-agent/styles/bot-work-panel.css', '.bot-work-panel-head'],
  ['project-agent/styles/persistent-workspace.css', '.ws-group-top'],
  ['project-agent/styles/persistent-workspace.css', '.ws-matter > header'],
  ['project-agent/styles/persistent-workspace.css', '.ws-work-directory > header'],
  ['project-agent/styles/bot-matter.css', '.ws-matter > .matter-ledger-bar'],
  ['workbench/resource-workspace.css', '.resource-workspace-header'],
  ['workbench/document-reading.css', '.resource-document-header'],
  ['workbench/resource-native-window.css', '.resource-native-header'],
] as const;

function ruleText(css: string, selector: string) {
  const blocks: string[] = [];
  for (const match of css.matchAll(/([^{}]+)\{([^}]*)\}/g)) {
    const selectors = match[1].split(',').map(item => item.trim().replace(/\s+/g, ' '));
    if (selectors.includes(selector)) blocks.push(match[2]);
  }
  assert.ok(blocks.length > 0, `missing rule for ${selector}`);
  return blocks.join('\n');
}

test('floating card headers share one 48px shell token and one hairline', () => {
  const tokens = read('styles/tokens.css');
  assert.match(tokens, /--shell-card-header-height:\s*48px;/);
  const forbidden = /\b(?:height|min-height|max-height)\s*:\s*(?:38|40|44|46|50|52|54)px\b/;
  for (const [file, selector] of headers) {
    const body = ruleText(read(file), selector);
    assert.match(body, /height:\s*var\(--shell-card-header-height\)/, selector);
    assert.match(body, /min-height:\s*var\(--shell-card-header-height\)/, selector);
    assert.match(body, /box-sizing:\s*border-box/, selector);
    assert.match(body, /display:\s*flex/, selector);
    assert.match(body, /align-items:\s*center/, selector);
    assert.match(body, /border-bottom:\s*1px solid var\(--chrome-hairline\)/, selector);
    assert.doesNotMatch(body, forbidden, `${selector} must not hardcode a competing header height`);
    assert.doesNotMatch(body, /var\(--ui-border-subtle\)/, `${selector} hairline must be chrome-hairline`);
  }
  const drawer = read('project-agent/styles/bot-drawer.css');
  assert.doesNotMatch(drawer, /top:\s*-16px/);
  assert.doesNotMatch(drawer, /margin:\s*-16px/);
  const taskHead = ruleText(read('project-agent/styles/bot-list.css'), '.bot-main-head.is-task');
  assert.doesNotMatch(taskHead, forbidden);
  const rail = ruleText(read('project-agent/styles/bot-list.css'), '.bot-collapsed-chrome-bar');
  assert.match(rail, /height:\s*38px/, 'the macOS traffic-light rail stays 38px');
  const panel = read('project-agent/styles/bot-work-panel.css');
  assert.match(panel, /\.bot-work-layout\s*\{[^}]*--work-panel-width:\s*352px/);
  assert.match(panel, /\.bot-work-layout\s*\{[^}]*--work-panel-gap:\s*10px/);
  assert.doesNotMatch(panel, /calc\(-1 \* var\(--shell-card-header-height\)/);
  assert.doesNotMatch(panel, /margin-inline-end:\s*calc\(var\(--work-panel-width\)/);
  const workspace = read('project-agent/styles/persistent-workspace.css');
  assert.match(workspace, /html\[data-vibrancy='true'\] \.bot-shell:not\(\.is-sidebar-collapsed\) > \.ws-matter\s*\{[^}]*margin:\s*0 0 0 var\(--bot-float-gap\)/);
  assert.match(workspace, /\.bot-shell\.is-sidebar-collapsed > \.ws-matter\s*\{[^}]*margin:\s*38px 8px 8px 0/);
  assert.match(drawer, /\.bot-shell\.is-sidebar-collapsed > \.bot-drawer-dock-frame\.is-open\s*\{[^}]*padding-block:\s*38px 8px/);
  const resources = read('workbench/resource-workspace.css');
  assert.match(resources, /padding-block:\s*38px 8px;\s*padding-inline:\s*0 8px/);
});
