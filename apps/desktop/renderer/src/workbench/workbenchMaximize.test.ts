import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { describe, it } from 'node:test';

const contextSource = readFileSync(new URL('./WorkbenchContext.tsx', import.meta.url), 'utf8');
const resizeSource = readFileSync(new URL('../app/hooks/usePointerResize.ts', import.meta.url), 'utf8');
const panelSource = readFileSync(new URL('./WorkbenchPanel.tsx', import.meta.url), 'utf8');
const workbenchStyles = readFileSync(new URL('../styles/workbench.css', import.meta.url), 'utf8');
const drawerStyles = readFileSync(new URL('./resource-workspace.css', import.meta.url), 'utf8');

function withoutLayerBlocks(css: string): string {
  const source = css.replace(/\/\*[\s\S]*?\*\//g, '');
  let out = '';
  let i = 0;
  while (i < source.length) {
    const layer = source.indexOf('@layer', i);
    if (layer < 0) {
      out += source.slice(i);
      break;
    }
    out += source.slice(i, layer);
    const brace = source.indexOf('{', layer);
    if (brace < 0) break;
    let depth = 1;
    let j = brace + 1;
    while (j < source.length && depth > 0) {
      if (source[j] === '{') depth += 1;
      else if (source[j] === '}') depth -= 1;
      j += 1;
    }
    i = j;
  }
  return out;
}

describe('workbench maximize behavior', () => {
  it('owns one transient maximize state in Workbench Context and preserves the stored width', () => {
    assert.match(contextSource, /const \[maximized, setMaximizedState\] = useState\(false\)/);
    assert.match(contextSource, /setMaximized: \(maximized: boolean\) => void/);
    assert.match(contextSource, /document\.documentElement\.dataset\.workbenchMaximized/);
    assert.doesNotMatch(contextSource, /maximized[\s\S]{0,80}schedulePersist\(\)/);
  });

  it('renders an accessible maximize and restore toggle and keeps the resizer while maximized', () => {
    assert.match(panelSource, /aria-label=\{maximized \?/);
    assert.match(panelSource, /aria-pressed=\{maximized\}/);
    assert.match(panelSource, /onClick=\{\(\) => setMaximized\(!maximized\)\}/);
    assert.match(panelSource, /const resizer = open \? \(/);
    assert.match(panelSource, /\{resourceMode \? resizer : null\}/);
    assert.match(panelSource, /\{!resourceMode \? resizer : null\}/);
    assert.match(panelSource, /maximized \? '100%' : `\$\{displayedWidth\}px`/);
    assert.match(panelSource, /const displayedWidth = resourceMode \|\| browserPanel \? Math\.min\(preferredWidth, resizeLimit\) : width/);
    assert.match(panelSource, /\[browserWidth, setBrowserWidth\] = useState\(400\)/);
    assert.match(panelSource, /const minWidth = browserPanel \? 340 : WORKBENCH_MIN_WIDTH/);
    assert.match(panelSource, /const resizeLimit = browserPanel \? Math\.min\(560, layoutLimit\) : layoutLimit/);
  });

  it('captures the workbench resizer pointer and clears the drag session on cancel', () => {
    assert.match(panelSource, /usePointerResize\(\)/);
    assert.match(panelSource, /resize\.start\(event/);
    assert.match(resizeSource, /setPointerCapture\(pointerId\)/);
    assert.match(resizeSource, /addEventListener\('pointercancel', abortPointer\)/);
    assert.match(resizeSource, /addEventListener\('lostpointercapture', abort\)/);
    assert.match(panelSource, /dataset\.workbenchResizing = 'true'/);
    assert.match(panelSource, /delete document\.documentElement\.dataset\.workbenchResizing/);
    assert.match(panelSource, /delete resizer\.dataset\.active/);
    assert.match(workbenchStyles, /data-workbench-resizing='true'\] \.workbench-panel/);
    assert.match(workbenchStyles, /data-workbench-resizing='true'\] \.browser-webview/);
  });

  it('keeps the Goal portal scroll chain unlayered so goal-panel.css cannot collapse the overflow port', () => {
    const unlayeredWorkbench = withoutLayerBlocks(workbenchStyles);

    assert.match(
      unlayeredWorkbench,
      /\.workbench-view--goal\s*\{[\s\S]*?overflow:\s*hidden;[\s\S]*?display:\s*flex;/,
    );
    assert.match(
      unlayeredWorkbench,
      /\.workbench-view--goal > \.goal-panel-body\s*\{[\s\S]*?min-height:\s*0;[\s\S]*?overflow-y:\s*auto;/,
    );
    assert.match(
      unlayeredWorkbench,
      /\.workbench-view--goal\[data-active='false'\]\s*\{\s*display:\s*none;/,
    );

    const goalPanelStyles = readFileSync(new URL('../chat/styles/goal-panel.css', import.meta.url), 'utf8');
    assert.match(
      goalPanelStyles,
      /\.goal-panel--docked \.goal-panel-body\s*\{[\s\S]*?max-height:\s*min\(55vh,\s*520px\);[\s\S]*?min-height:\s*0;[\s\S]*?overflow-y:\s*auto;/,
    );
  });

  it('applies the same yielding behavior inside conversation drawers', () => {
    assert.match(drawerStyles, /conversation-chat-drawer-shell:has\(> \.workbench-panel--maximized\)/);
    assert.match(drawerStyles, /conversation-chat-drawer__body[\s\S]*display:\s*none/);
    assert.match(drawerStyles, /\.workbench-panel--maximized[\s\S]*flex:\s*1 1 100%/);
  });

  it('keeps a visible left radius on the conversation drawer outline', () => {
    assert.match(
      drawerStyles,
      /\.conversation-chat-drawer \{[\s\S]*?border-radius:\s*var\(--ui-radius-modal\) 0 0 var\(--ui-radius-modal\);/,
    );
  });
});
