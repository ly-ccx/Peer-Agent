import assert from 'node:assert/strict';
import test from 'node:test';
import { readFileSync } from 'node:fs';
import { checkUiSource, checkUiTree } from './check-ui-conventions.mjs';

test('rejects hardcoded CSS, Tailwind and inline radii and legacy aliases', () => {
  for (const source of ['.button { border-radius: 9px; }', '.x { @apply rounded-lg; }', '.x { border-radius: var(--za-radius); }'])
    assert.ok(checkUiSource('view.css', source).length);
  assert.ok(checkUiSource('View.tsx', '<button style={{ borderRadius: 10 }} className="rounded-[12px]" />').length);
});
test('permits semantic geometry, joined edges and nested borders', () => {
  assert.deepEqual(checkUiSource('view.css', '.panel { border-radius: var(--ui-radius-panel); } .x { border-radius: calc(var(--ui-radius-panel) - 1px) calc(var(--ui-radius-panel) - 1px) 0 0; } .edge { border-radius: 0; }'), []);
  assert.deepEqual(checkUiSource('View.tsx', '<button style={{ borderRadius: "var(--ui-radius-control)" }} className="rounded-[var(--ui-radius-control)]" />'), []);
});
test('rejects glyph, CSS, font and native disclosure stand-ins', () => {
  for (const source of ['<button>×</button>', '<button>{"×"}</button>', '<button><span>×</span></button>',
    '<button>{active ? "✓" : "×"}</button>', '<button>🔍</button>', '<button>{`⚙️`}</button>',
    '<span className="icon">→</span>', '<details><summary>Preview</summary></details>'])
    assert.ok(checkUiSource('View.tsx', source).length);
  for (const source of ['.chevron { border-right: 1px solid; transform: rotate(45deg); }', '.spinner { border: 2px solid currentColor; }',
    '.bot-spin { border: 1.5px solid currentColor; border-right-color: transparent; }',
    '.chat-thread-loading-mark { border: 2px solid gray; border-top-color: blue; animation: motion-spin 0.8s linear infinite; }',
    '.icon { font-family: "Material Icons"; }'])
    assert.ok(checkUiSource('view.css', source).length);
});
test('rejects undefined semantic radius tokens in CSS and inline styles', () => {
  assert.ok(checkUiSource('View.tsx', '<button style={{ borderRadius: "var(--ui-radius-missing)" }} />').length);
  assert.ok(checkUiSource('view.css', '.panel { border-radius: var(--ui-radius-missing); }').length);
});
test('does not mistake keyboard notation, diff signs, prose or user data for icons', () => {
  assert.deepEqual(checkUiSource('View.tsx', '<><kbd>↑</kbd><code>+ −</code><span>10:00 → 11:00</span><div>{userContent}</div><button>Next step</button><summary><PeerIcon name="chevronRight" />Preview</summary></>'), []);
  assert.deepEqual(checkUiSource('view.css', '.diff-add::before { content: "+ "; } .status-dot { border-radius: var(--ui-radius-circle); } .tooltip-arrow { border: 1px solid; }'), []);
  assert.deepEqual(checkUiSource('View.tsx', '<><button aria-label="×"><kbd>{"↑"}</kbd><code>+</code>Wait…</button><span>{"🔍"}</span><button>{userContent}</button></>'), []);
  assert.deepEqual(checkUiSource('View.tsx', '<button><span>+{additions}</span>{!label.includes("→") ? <PeerIcon name="arrowRight" /> : null}</button>'), []);
  assert.deepEqual(checkUiSource('view.css', '.tool-progress-spinner { background: currentColor; border-radius: var(--ui-radius-circle); animation: motion-pulse 1s infinite; }'), []);
});
test('renderer satisfies the shared radius and SVG rules', () => assert.deepEqual(checkUiTree(), []));

test('message/composer and their insets have explicit role relationships', () => {
  const css = readFileSync(new URL('../apps/desktop/renderer/src/styles/tokens.css', import.meta.url), 'utf8');
  const expected = { detail: '4px', sm: '6px', chip: '8px', 'control-compact': '8px', control: '10px', row: '10px', panel: '16px',
    modal: 'var(--ui-radius-popover)', inset: '12px', sheet: '14px', message: '16px', composer: 'var(--ui-radius-popover)',
    popover: 'calc(var(--ui-radius-row) + var(--space-2))', dialog: 'calc(var(--ui-radius-inset) + var(--space-2))',
    pill: '999px', circle: '50%', avatar: '28%' };
  for (const [role, value] of Object.entries(expected)) assert.ok(css.includes(`--ui-radius-${role}: ${value};`));
  for (const alias of ['radius-', 'za-radius', 'control-radius', 'surface-radius', 'composer-radius']) {
    for (const match of css.matchAll(new RegExp(`--${alias}[\\w-]*:\\s*([^;]+);`, 'g')))
      assert.match(match[1], /^var\(--ui-radius-/);
  }
});

test('rejects blue focus outlines, borders and shadows in CSS rules', () => {
  for (const [selector, declaration] of [
    ['button:focus-visible', 'outline: 2px solid var(--azure-seal)'],
    ['label:focus-within', 'border-color: var(--state-info)'],
    ['summary:focus', 'outline-color: var(--state-confirm)'],
    ['.trigger:is(:hover, :focus-visible)', 'box-shadow: 0 0 0 2px var(--ink, var(--ui-accent))'],
    ['.field:focus', 'border: 1px solid #48c9'],
    ['.field:focus', 'border-inline-color: rgb(25% 65% 85% / 0.5)'],
    ['.field:focus', 'box-shadow: 0 0 0 2px rgba(78, 163, 217, 0.3)'],
    ['.field:focus', 'outline-color: hsl(200 45% 65%)'],
  ]) {
    assert.match(checkUiSource('view.css', `@media (width > 20px) { ${selector} { ${declaration}; } }`)[0],
      /neutral --ui-focus/);
  }
});

test('keeps neutral focus and preserves independent status and selection marks', () => {
  const source = `
    .button:focus-visible { outline: 2px solid var(--ui-focus-color); box-shadow: 0 0 0 3px var(--ui-focus-glow); }
    .field:focus-within { border-color: rgba(26, 27, 30, .56); }
    .button:focus-visible .status-dot { background: var(--state-info); }
    input:checked + .peer-checkbox-box { border: 1px solid var(--azure-seal); }
    @media (forced-colors: active) { .button:focus-visible { outline-color: Highlight; } }
  `;
  assert.deepEqual(checkUiSource('view.css', source), []);
});

test('rejects strokes on segmented tracks and active segments', () => {
  for (const source of [
    '.appearance-segmented button.active { border: 1px solid var(--chrome-keycap-border); }',
    '.mcp-segment__btn.is-active { border-color: var(--chrome-hairline); border-style: solid; border-width: 1px; }',
    '.workbench-diff-segmented { border: 1px solid transparent; }',
  ]) assert.match(checkUiSource('view.css', source)[0], /solid fill without a stroke/);
  assert.deepEqual(checkUiSource('view.css', '.appearance-segmented button.active { border: none; background: var(--segment-active-bg); }'), []);
});

test('rejects visible borders on menu items, quiet actions and audited badges', () => {
  for (const [selector, declaration] of [
    ['.llm-catalog-item.is-selected', 'border-color: var(--chrome-hairline)'],
    ['.pa-dropdown-item:hover', 'border: 1px solid currentColor'],
    ['.custom[role="menuitem"]', 'border-inline: 1px solid'],
    ['.pa-overflow-menu > button', 'border: solid 1px'],
    ['.toolbar :is(.other, button.bot-new)', 'border-width: 1px'],
    ['.settings .mcp-row__remove', 'border-style: solid'],
    ['.matter-badge[data-status="failed"]', 'border-color: var(--state-danger)'],
    ['.llm-metadata-state.is-partial', 'border: 1px solid var(--chrome-hairline)'],
  ]) {
    assert.match(checkUiSource('view.css', `${selector} { ${declaration}; }`)[0], /borderless/);
  }
});

test('allows layout reservation, independent child marks, focus and system borders', () => {
  const source = `
    .bot-new { border: 0; }
    .matter-badge { border: 1px solid transparent; }
    .llm-catalog-item .peer-checkbox-box { border: 1px solid var(--chrome-hairline); }
    .llm-catalog-item:focus-visible { outline: 2px solid var(--ui-focus-color); }
    .pa-dropdown-item:focus-visible { border-color: var(--ui-focus-color); }
    @media (forced-colors: active) { .matter-badge { border: 1px solid CanvasText; } }
  `;
  assert.deepEqual(checkUiSource('view.css', source), []);
});

test('prevents focus token overrides from bypassing neutral focus rules', () => {
  const file = 'apps/desktop/renderer/src/styles/tokens.css';
  const source = ':root { --ui-focus-color: rgba(26, 27, 30, .56); }';
  assert.deepEqual(checkUiSource(file, source), []);
  assert.match(checkUiSource('component.css', source)[0], /styles\/tokens\.css/);
  for (const token of ['--ui-focus-color', '--ui-focus-glow', '--ui-focus-ring', '--za-focus']) {
    assert.match(checkUiSource(file, `[data-theme="dark"] { ${token}: var(--azure-seal); }`)[0],
      /must stay neutral/);
  }
});
