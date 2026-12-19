import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

const css = readFileSync(new URL('./styles/bot-list.css', import.meta.url), 'utf8');
const tools = readFileSync(new URL('./BotSidebarTools.tsx', import.meta.url), 'utf8');

function ruleBody(selector: string) {
  const normalized = css.replace(/\/\*[\s\S]*?\*\//g, '').replace(/\s+/g, ' ');
  const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, (character) => '\\' + character);
  const match = normalized.match(new RegExp(`(?:^|[{}])\\s*${escaped} \\{([^}]*)\\}`));
  assert.ok(match, `missing rule ${selector}`);
  return match[1];
}

test('darwin tool buttons share the traffic-light center and the 84px left edge', () => {
  assert.match(ruleBody('.bot-column'), /--bot-column-gutter:\s*10px/);
  assert.match(ruleBody(":root[data-os='darwin'] .bot-column"), /padding-top:\s*8px/);
  assert.match(ruleBody('.bot-util-btn'), /width:\s*28px/);
  assert.match(ruleBody('.bot-util-btn'), /height:\s*28px/);
  assert.match(ruleBody(":root[data-os='darwin'] .bot-sidebar-utilbar"), /padding-left:\s*74px/);
  assert.match(ruleBody(":root[data-os='darwin'] .app-shell.is-fullscreen .bot-sidebar-utilbar"), /padding-left:\s*0/);

  const collapsed = ruleBody(":root[data-os='darwin'] .bot-collapsed-chrome-bar");
  assert.match(collapsed, /padding-top:\s*8px/);
  assert.match(collapsed, /padding-bottom:\s*2px/);
  assert.match(collapsed, /align-items:\s*flex-start/);
  assert.match(ruleBody(":root[data-os='darwin'] .app-shell:not(.is-fullscreen) .bot-collapsed-chrome-bar"), /padding-left:\s*84px/);
  const collapsedButton = ruleBody('.bot-collapsed-chrome-bar .bot-util-btn');
  assert.match(collapsedButton, /width:\s*28px/);
  assert.match(collapsedButton, /height:\s*28px/);
  assert.match(collapsedButton, /margin-block-start:\s*0/);
  assert.doesNotMatch(css, /\.bot-collapsed-chrome-bar \.bot-util-btn\s*\{[^}]*26px/);

  // 10px gutter + 74px inset = 84px, matching the collapsed rail's padding-left.
  // 8px + 28px / 2 = 22px, the traffic-light center for { x: 16, y: 14 }.
  assert.equal(10 + 74, 84);
  assert.equal(8 + 28 / 2, 22);
});

test('sidebar tool icons are one SVG size in both rail states', () => {
  assert.match(tools, /const iconSize = 15;/);
  const icons = [...tools.matchAll(/<PeerIcon name="(panelLeft|search|chevronLeft|chevronRight|plus)" size=\{iconSize\} \/>/g)]
    .map((match) => match[1]);
  assert.deepEqual(icons, ['panelLeft', 'search', 'chevronLeft', 'chevronRight', 'plus']);
  assert.equal((tools.match(/<button\b/g) ?? []).length, 5);
  assert.doesNotMatch(tools, /size=\{collapsed|size=\{14\}|size=\{16\}|bot-new-icon/);
  assert.doesNotMatch(tools, /\{['"][<+>]['"]\}|>\s*[<+>]\s*</);
  assert.match(ruleBody('.bot-util-nav'), /gap:\s*2px/);
  assert.match(ruleBody('.bot-collapsed-chrome-bar'), /gap:\s*2px/);
});
