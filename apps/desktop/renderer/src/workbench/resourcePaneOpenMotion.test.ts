import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

const css = readFileSync(new URL('./resource-workspace.css', import.meta.url), 'utf8');
const context = readFileSync(new URL('./ResourceWorkspaceContext.tsx', import.meta.url), 'utf8');
const workbench = readFileSync(new URL('../styles/workbench.css', import.meta.url), 'utf8');

test('resource pane snaps width and only composites the paper', () => {
  assert.match(css, /\.workbench-panel\.resource-workspace \{ transition: none; \}/);
  assert.match(css, /animation: motion-enter-slide-inline 150ms cubic-bezier\(0\.22, 1, 0\.36, 1\) backwards;/);
  assert.match(css, /animation: motion-exit-slide-inline 120ms cubic-bezier\(0\.22, 1, 0\.36, 1\) both;/);
  assert.match(css, /\.resource-workspace \{[^}]*contain: layout style;/);
  assert.match(css, /\.resource-launcher \{[^}]*contain: content;/);
  assert.doesNotMatch(css, /\.bot-resource-primary \{[^}]*contain:/);
  assert.doesNotMatch(context, /motion-exit-collapse-inline/);
  assert.match(context, /resource-pane-exit/);
  assert.match(context, /duration: 120/);
  assert.match(workbench, /transition: width var\(--za-motion-medium, 200ms\)/);
});
