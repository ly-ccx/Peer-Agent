import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

const read = (path: string) => readFileSync(new URL(path, import.meta.url), 'utf8');

test('MCP list actions do not style nested triggers or menu rows', () => {
  const mcp = read('./mcp-settings.css');
  const menu = read('./overflow-menu.css');
  assert.doesNotMatch(mcp, /\.mcp-server-list\s+(?!>)button/);
  assert.match(mcp, /\.mcp-server-list\s*>\s*li\s*>\s*button\s*\{[^}]*border:\s*0;/);
  for (const selector of ['\\.pa-overflow-trigger', '\\.pa-overflow-menu button']) {
    const rule = menu.match(new RegExp(selector + '\\s*\\{([^}]+)\\}'))?.[1] ?? '';
    assert.match(rule, /border:\s*0;/);
    assert.match(rule, /background:\s*transparent;/);
  }
  assert.match(mcp, /\.mcp-health::before\s*\{[^}]*width:\s*6px;/);
  assert.doesNotMatch(mcp, /\.mcp-health\s*\{[^}]*(?:border|background):/);
});

test('focused Dropdown keeps its active descendant and highlight without an inner outline', () => {
  assert.match(read('./dropdown.css'), /\.pa-dropdown-menu \.pa-dropdown-list\[role="listbox"\]:focus\s*\{\s*outline:\s*none;/);
  assert.match(read('./Dropdown.tsx'), /aria-activedescendant=\{activeIndex/);
});
