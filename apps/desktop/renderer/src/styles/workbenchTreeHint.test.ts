import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

const stylesDir = dirname(fileURLToPath(import.meta.url));
const workbenchCss = readFileSync(join(stylesDir, 'workbench.css'), 'utf8');
const filesViewTsx = readFileSync(join(stylesDir, '../workbench/views/FilesView.tsx'), 'utf8');

function ruleBody(css: string, selector: string): string {
  const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const pattern = new RegExp(`(?:^|[\\n,])\\s*${escaped}\\s*\\{([^}]*)\\}`);
  const match = css.match(pattern);
  assert.ok(match, `Expected CSS rule for ${selector}`);
  return match[1];
}

test('.workbench-tree-hint aligns with child icon column via --tree-depth and avoids synthetic CJK italic', () => {
  const hint = ruleBody(workbenchCss, '.workbench-tree-hint');
  const row = ruleBody(workbenchCss, '.workbench-tree-row');
  const twisty = ruleBody(workbenchCss, '.workbench-tree-twisty');

  // Lock the row geometry invariant: 8px base padding + 14px twisty + 6px gap = 28px icon column.
  assert.match(row, /padding-left:\s*calc\(8px \+ \(var\(--tree-depth, 0\) \* 14px\)\);/);
  assert.match(row, /gap:\s*6px;/);
  assert.match(twisty, /width:\s*14px;/);

  // Hint row must align with the icon column at its own --tree-depth.
  assert.match(
    hint,
    /padding:\s*0 8px 0 calc\(28px \+ \(var\(--tree-depth, 0\) \* 14px\)\);/,
    '.workbench-tree-hint must indent by 28px + (--tree-depth * 14px)',
  );
  assert.match(hint, /min-height:\s*28px;/);
  assert.match(hint, /margin:\s*1px 0;/);
  assert.match(hint, /line-height:\s*1\.4;/);
  assert.match(hint, /user-select:\s*none;/);

  // Forbid synthetic italic on CJK copy and low-contrast --graphite-mute.
  assert.match(hint, /font-style:\s*normal;/);
  assert.doesNotMatch(hint, /font-style:\s*italic\b/);
  assert.match(hint, /color:\s*var\(--graphite-muted\);/);
  assert.doesNotMatch(hint, /color:\s*var\(--graphite-mute\);/);
});

test('every .workbench-tree-hint in FilesView supplies --tree-depth', () => {
  const matches = [...filesViewTsx.matchAll(/className="workbench-tree-hint"([^>]*)>/g)];
  assert.ok(matches.length >= 4, `expected at least 4 tree hint nodes in FilesView, found ${matches.length}`);
  for (const [, attrs] of matches) {
    assert.match(attrs, /--tree-depth/, 'every .workbench-tree-hint must pass --tree-depth');
  }
});
