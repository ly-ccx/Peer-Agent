import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { join, relative } from 'node:path';
import { fileURLToPath } from 'node:url';
import test from 'node:test';
import ts from 'typescript';

// Scan parsed literals, not comments. Ordinary prose, math, shortcuts and diff data are content.
const iconGlyph = /[‹›⌄⌃⋯✓✔✗✘✕⚠★☆Ⅱ↛⌁☰✅❌❎❗❓⏳⌛⏸⏹⏵⏱⏲➜➔➤➕➖\u2580-\u25FF\u2B00-\u2BFF\uE000-\uF8FF\u{1F300}-\u{1FAFF}]/u;
const singleIconGlyph = /^(?:[→←↑↓↔↕↗↘↙↖×·•+−–—!?i<>^vxX…]|\.{3})$/u;
const iconClass = /(?:^|[-_\s"'`])(?:icon|glyph|signal|caret|chevron|check|mark|ellipsis)(?:$|[-_\s"'`])/;

function glyphsInSource(source: string): string[] {
  const file = ts.createSourceFile('view.tsx', source, ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX);
  const found: string[] = [];
  const inspect = (node: ts.Node) => {
    if (ts.isJsxText(node) || ts.isStringLiteralLike(node) || ts.isTemplateHead(node) || ts.isTemplateMiddle(node) || ts.isTemplateTail(node)) {
      const value = node.text.trim();
      let owner: ts.Node | undefined = node.parent;
      while (owner && !ts.isJsxElement(owner) && !ts.isSourceFile(owner)) owner = owner.parent;
      const classes = owner && ts.isJsxElement(owner)
        ? owner.openingElement.attributes.properties.find(attr => ts.isJsxAttribute(attr) && attr.name.getText(file) === 'className')?.getText(file) ?? ''
        : '';
      const parserLiteral = ts.isCallExpression(node.parent) && ts.isPropertyAccessExpression(node.parent.expression)
        && ['includes', 'replace', 'startsWith', 'endsWith'].includes(node.parent.expression.name.text);
      const control = owner && ts.isJsxElement(owner) && owner.openingElement.tagName.getText(file) === 'button'
        && owner.children.filter(child => !ts.isJsxText(child) || child.text.trim()).length === 1;
      const standaloneArrow = (ts.isJsxText(node) || ts.isStringLiteral(node)) && /^[→←↑↓↔↕↗↘↙↖]$/u.test(value);
      const placeholder = ts.isJsxText(node) && /^(?:…|\.{3})$/.test(value) && owner && ts.isJsxElement(owner)
        && owner.children.filter(child => !ts.isJsxText(child) || child.text.trim()).length === 1;
      if (iconGlyph.test(value) || (singleIconGlyph.test(value) && (iconClass.test(classes) || control || standaloneArrow || placeholder) && !parserLiteral)) {
        const line = file.getLineAndCharacterOfPosition(node.getStart(file)).line + 1;
        found.push(`${line}: ${value}`);
      }
    }
    ts.forEachChild(node, inspect);
  };
  inspect(file);
  return found;
}

function glyphsInCss(source: string): string[] {
  const css = source.replace(/\/\*[\s\S]*?\*\//g, '');
  return [...css.matchAll(/\bcontent\s*:\s*(['"])((?:\\.|(?!\1)[\s\S])*?)\1/g)].flatMap(match => {
    const value = match[2]!.replace(/\\([0-9a-f]{1,6})\s?/gi, (_, hex: string) => String.fromCodePoint(parseInt(hex, 16))).trim();
    return iconGlyph.test(value) || /^(?:[→←↑↓↔↕↗↘↙↖×…]|\.{3})$/u.test(value) ? [value] : [];
  });
}

test('icon scanner catches JSX, conditional state glyphs, emoji, ASCII icon labels and escaped CSS', () => {
  assert.equal(glyphsInSource('<button>‹</button>').length, 1);
  assert.equal(glyphsInSource("const state = ok ? '✓' : '✗';").length, 2);
  assert.equal(glyphsInSource('<div>⚠️</div><div>📎</div>').length, 2);
  assert.equal(glyphsInSource('<span className="streaming-cursor">▍</span>').length, 1);
  assert.equal(glyphsInSource('<span className="banner-icon">i</span>').length, 1);
  assert.equal(glyphsInSource('<span className="status-icon">{ok ? "!" : "?"}</span>').length, 2);
  assert.equal(glyphsInSource('<span className="pagination-ellipsis">…</span><button>{saving ? "..." : "Save"}</button>').length, 2);
  assert.deepEqual(glyphsInCss('summary::after { content: "⌄" } .close::after {content: "\\00d7"}'), ['⌄', '×']);
});

test('icon scanner preserves comments, SVG geometry, keyboard notation, prose and math/diff content', () => {
  assert.deepEqual(glyphsInSource('// ✓ comment\nconst view = <><kbd>⌘⇧N</kbd><p>System Settings → Privacy</p><span>证据 ×3</span><pre>+ file change</pre><svg><path d="M5 12h14" /></svg></>; const legacy = label.includes("→");'), []);
  assert.deepEqual(glyphsInSource('const view = <span>×{count}</span>; const range = `${start} → ${end}`; const size = `${width} × ${height}`;'), []);
  assert.deepEqual(glyphsInSource('const view = <p>{excerpt}…</p>;'), []);
  assert.deepEqual(glyphsInCss('/* content: "›" */ .diff::before {content: "+ "} .diff::after {content: "- "} .list::before {content: "— "}'), []);
});

test('desktop and shared UI use SVG icons instead of character glyphs', (t) => {
  const root = fileURLToPath(new URL('../../../../../../', import.meta.url));
  const roots = ['apps/desktop/renderer', 'packages/ui', 'packages/i18n'];
  const issues: string[] = [];
  let scanned = 0;
  const walk = (directory: string) => {
    for (const entry of readdirSync(directory, { withFileTypes: true })) {
      if (['node_modules', 'dist'].includes(entry.name)) continue;
      const path = join(directory, entry.name);
      if (entry.isDirectory()) { walk(path); continue; }
      if (!/\.(?:ts|tsx|css)$/.test(entry.name) || /\.(?:test|spec)\./.test(entry.name)) continue;
      scanned += 1;
      const source = readFileSync(path, 'utf8');
      const found = entry.name.endsWith('.css') ? glyphsInCss(source) : glyphsInSource(source);
      issues.push(...found.map(value => `${relative(root, path)}:${value}`));
    }
  };
  roots.forEach(directory => walk(join(root, directory)));
  assert.ok(scanned > 400, `unexpected scan scope: ${scanned} files`);
  t.diagnostic(`Scanned ${scanned} renderer, shared UI and locale source files`);
  assert.deepEqual(issues, [], `Use an SVG icon:\n${issues.join('\n')}`);
});

function iconMarkup(source: string, name: string): string {
  const match = source.match(new RegExp(`\\n  ${name}: <>([\\s\\S]*?)</>,`));
  assert.ok(match, `${name} markup missing`);
  return match[1]!;
}

function includePoint(bounds: { minX: number; minY: number; maxX: number; maxY: number }, x: number, y: number) {
  bounds.minX = Math.min(bounds.minX, x);
  bounds.minY = Math.min(bounds.minY, y);
  bounds.maxX = Math.max(bounds.maxX, x);
  bounds.maxY = Math.max(bounds.maxY, y);
}

function pathBounds(d: string) {
  const tokens = d.match(/[a-zA-Z]|-?\d*\.?\d+(?:e[-+]?\d+)?/gi);
  assert.ok(tokens, d);
  const bounds = { minX: Infinity, minY: Infinity, maxX: -Infinity, maxY: -Infinity };
  let index = 0;
  let command = '';
  let x = 0;
  let y = 0;
  let startX = 0;
  let startY = 0;
  const number = () => {
    const token = tokens[index++];
    assert.ok(token && !/[a-z]/i.test(token), d);
    return Number(token);
  };
  while (index < tokens.length) {
    const token = tokens[index]!;
    if (/[a-z]/i.test(token)) command = tokens[index++]!;
    const relative = command === command.toLowerCase();
    const kind = command.toUpperCase();
    if (kind === 'M') {
      x = (relative ? x : 0) + number();
      y = (relative ? y : 0) + number();
      startX = x;
      startY = y;
      includePoint(bounds, x, y);
      command = relative ? 'l' : 'L';
    } else if (kind === 'L') {
      x = (relative ? x : 0) + number();
      y = (relative ? y : 0) + number();
      includePoint(bounds, x, y);
    } else if (kind === 'H') {
      x = (relative ? x : 0) + number();
      includePoint(bounds, x, y);
    } else if (kind === 'V') {
      y = (relative ? y : 0) + number();
      includePoint(bounds, x, y);
    } else if (kind === 'Z') {
      x = startX;
      y = startY;
      includePoint(bounds, x, y);
    } else {
      assert.fail(`unsupported path command ${command} in ${d}`);
    }
  }
  return bounds;
}

function graphicBounds(markup: string) {
  const bounds = { minX: Infinity, minY: Infinity, maxX: -Infinity, maxY: -Infinity };
  for (const rect of markup.matchAll(/<rect\b([^>]*)\/>/g)) {
    const value = (name: string) => {
      const found = rect[1]!.match(new RegExp(`\\b${name}="([^"]+)"`));
      assert.ok(found, `${name} on ${rect[0]}`);
      return Number(found[1]);
    };
    const x = value('x');
    const y = value('y');
    includePoint(bounds, x, y);
    includePoint(bounds, x + value('width'), y + value('height'));
  }
  for (const path of markup.matchAll(/\bd="([^"]+)"/g)) {
    const pathBox = pathBounds(path[1]!);
    includePoint(bounds, pathBox.minX, pathBox.minY);
    includePoint(bounds, pathBox.maxX, pathBox.maxY);
  }
  assert.ok(Number.isFinite(bounds.minX), markup);
  return {
    ...bounds,
    width: bounds.maxX - bounds.minX,
    height: bounds.maxY - bounds.minY,
    centerX: (bounds.minX + bounds.maxX) / 2,
    centerY: (bounds.minY + bounds.maxY) / 2,
  };
}

test('chat header icons share a 16px control and an 18-unit optical box', () => {
  const here = fileURLToPath(new URL('.', import.meta.url));
  const icons = readFileSync(join(here, 'PeerIcon.tsx'), 'utf8');
  const workPanel = readFileSync(join(here, '../../project-agent/conversation/BotWorkPanel.tsx'), 'utf8');
  const bodies = {
    listPanel: iconMarkup(icons, 'listPanel'),
    panelRight: iconMarkup(icons, 'panelRight'),
    agentFacet: iconMarkup(icons, 'agentFacet'),
  };
  const boxes = {
    listPanel: graphicBounds(bodies.listPanel),
    panelRight: graphicBounds(bodies.panelRight),
    agentFacet: graphicBounds(bodies.agentFacet),
  };
  const stroke = 2;
  for (const [name, box] of Object.entries(boxes)) {
    assert.ok(box.minX - stroke / 2 >= 0 && box.minY - stroke / 2 >= 0, `${name} stroke leaves the 24 viewBox`);
    assert.ok(box.maxX + stroke / 2 <= 24 && box.maxY + stroke / 2 <= 24, `${name} stroke leaves the 24 viewBox`);
  }
  assert.deepEqual(
    [boxes.listPanel.minX, boxes.listPanel.minY, boxes.listPanel.width, boxes.listPanel.height],
    [boxes.panelRight.minX, boxes.panelRight.minY, boxes.panelRight.width, boxes.panelRight.height],
  );
  assert.deepEqual(
    [boxes.listPanel.width, boxes.listPanel.height, boxes.panelRight.width, boxes.panelRight.height],
    [18, 18, 18, 18],
  );
  assert.equal(boxes.listPanel.centerY, 12);
  assert.equal(boxes.panelRight.centerY, 12);
  assert.equal(boxes.agentFacet.width, 17);
  assert.equal(boxes.agentFacet.height, 19);
  assert.equal(boxes.agentFacet.centerX, 12);
  assert.equal(boxes.agentFacet.centerY, 12);
  const scale = 16 / 24;
  const cssHeight = (box: { height: number }) => box.height * scale;
  const cssCenter = (box: { centerY: number }) => box.centerY * scale;
  const heights = [cssHeight(boxes.listPanel), cssHeight(boxes.panelRight), cssHeight(boxes.agentFacet)];
  const centers = [cssCenter(boxes.listPanel), cssCenter(boxes.panelRight), cssCenter(boxes.agentFacet)];
  assert.ok(Math.max(...heights) - Math.min(...heights) <= 1.5, JSON.stringify(heights));
  assert.ok(Math.max(...centers) - Math.min(...centers) <= 0.5, JSON.stringify(centers));
  assert.match(bodies.listPanel, /<rect x="3" y="3" width="18" height="18" rx="2" \/>/);
  assert.match(bodies.listPanel, /<path d="M7\.5 9\.5h9m-9 5h6" \/>/);
  assert.match(bodies.panelRight, /<rect x="3" y="3" width="18" height="18" rx="2" \/>/);
  assert.match(icons, /strokeWidth=\{compactUsageIcon \? 1\.45 : 2\}/);
  const toggle = workPanel.match(/className="bot-profile is-icon bot-work-panel-toggle"[\s\S]*?<\/button>/);
  assert.ok(toggle, 'work panel header toggle missing');
  assert.match(toggle[0], /<PeerIcon name="listPanel" size=\{16\} \/>/);
  assert.doesNotMatch(toggle[0], /size=\{14\}|[\u2500-\u2BFF\u{1F300}-\u{1FAFF}]/u);
  assert.deepEqual([...workPanel.matchAll(/<PeerIcon name="listPanel" size=\{(\d+)\} \/>/g)].map(match => Number(match[1])), [16, 15]);
});

test('reply icon is registered with Lucide license metadata and corner-up-left paths', () => {
  const here = fileURLToPath(new URL('.', import.meta.url));
  const icons = readFileSync(join(here, 'PeerIcon.tsx'), 'utf8');
  assert.match(icons, /\|\s*'reply'/);
  assert.match(
    icons,
    /reply:\s*<g data-license=\{lucideLicense\}><path d="M9 14 4 9l5-5" \/><path d="M20 20v-7a4 4 0 0 0-4-4H4" \/><\/g>,/,
  );
});
