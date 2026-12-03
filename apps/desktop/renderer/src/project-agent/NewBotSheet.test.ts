import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

function read(relativePath: string) {
  return readFileSync(new URL(relativePath, import.meta.url), 'utf8');
}

test('overlay dismiss buttons use the square control without generic button sizing', () => {
  const overlays = [
    './NewBotSheet.tsx',
    './matter/MatterWorkList.tsx',
    './conversation/BotWorkMaterials.tsx',
    '../capabilities/components/SkillDetailDialog.tsx',
  ];
  for (const file of overlays) {
    const closeMarkup = read(file).match(/<button\b([^>]*)>\s*<PeerIcon name="close" size=\{(?:14|16)\}\s*\/>\s*<\/button>/g);
    assert.ok(closeMarkup?.some(markup =>
      /className="pa-overlay-close"/.test(markup) &&
      /aria-label=/.test(markup) &&
      /onClick=\{requestClose\}/.test(markup)), file);
  }
});

test('overlay close keeps a 28px square, a theme hover fill and a keyboard focus ring', () => {
  const css = read('../styles/overlay.css');
  const rule = css.match(/\.pa-overlay-close\s*\{([^}]+)\}/)?.[1];
  assert.ok(rule);
  for (const dimension of ['width', 'height', 'min-width', 'min-height']) {
    assert.match(rule, new RegExp(`^\\s*${dimension}: 28px;`, 'm'));
  }
  assert.match(rule, /padding: 0;/);
  assert.match(rule, /aspect-ratio: 1 \/ 1;/);
  assert.match(rule, /flex-shrink: 0;/);
  assert.match(rule, /border-radius: var\(--ui-radius-control-compact\);/);
  assert.match(rule, /background: transparent;/);
  assert.match(css, /\.pa-overlay-close:hover:not\(:disabled\)\s*\{[^}]*background: var\(--paper-hover\);/);
  assert.match(css, /\.pa-overlay-close:focus-visible\s*\{[^}]*outline: var\(--ui-focus-width\) solid var\(--ui-focus-color\);/);
});
