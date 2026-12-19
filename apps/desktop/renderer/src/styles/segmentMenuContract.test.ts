import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

const read = (path: string) => readFileSync(new URL(path, import.meta.url), 'utf8');

test('appearance segments and sliders stay solid, borderless, and neutral', () => {
  const css = read('../appearance/appearance.css');
  const segment = css.slice(css.indexOf('/* Unlayered so these beat .ui-choice-strip.'));
  assert.ok(segment.length > 0, 'unlayered appearance segment block');
  assert.match(segment, /\.ui-choice-strip\.appearance-segmented > button:is\(\.active, \[aria-checked='true'\], \[aria-selected='true'\]\) \{[^}]*border:\s*none/);
  assert.match(segment, /background:\s*var\(--segment-active-bg\)/);
  assert.match(segment, /accent-color:\s*var\(--slider-fill\)/);
  assert.match(segment, /width:\s*15px;\s*height:\s*15px;/);
  assert.match(segment, /border:\s*1px solid var\(--slider-thumb-border\)/);
  assert.doesNotMatch(segment, /azure-seal|chrome-keycap-border|#181A1F/);
});

test('overflow menu rows stay borderless even inside ancestor button frames', () => {
  const menu = read('../app/components/overflow-menu.css');
  const llm = read('./llm-settings.css');
  assert.match(menu, /\.pa-overflow-menu > button\[role='menuitem'\] \{[^}]*border:\s*0;/);
  assert.match(menu, /\.pa-overflow-menu > button\[role='menuitem'\] \{[^}]*box-shadow:\s*none;/);
  assert.match(menu, /\.pa-overflow-menu > button\[role='menuitem'\] \{[^}]*background:\s*transparent;/);
  assert.doesNotMatch(llm, /\.llm-group-actions button\b/);
  assert.match(llm, /\.llm-group-actions > button \{/);
});

test('segment and menu tokens exist for Paper and Obsidian', () => {
  const tokens = read('./tokens.css');
  const root = tokens.slice(tokens.indexOf(':root {'), tokens.indexOf('[data-theme="dark"]'));
  const dark = tokens.slice(tokens.indexOf('[data-theme="dark"] {'));
  for (const block of [root, dark]) {
    for (const token of ['--segment-track', '--segment-active-bg', '--segment-active-shadow', '--menu-item-hover', '--slider-fill', '--slider-thumb']) {
      assert.match(block, new RegExp(`${token}\\s*:`), token);
    }
  }
  assert.match(root, /--segment-active-bg:\s*var\(--paper-raised\)/);
  assert.doesNotMatch(root, /--slider-fill:\s*var\(--azure-seal\)/);
  assert.doesNotMatch(dark, /--slider-thumb:\s*var\(--azure-seal\)/);
});
