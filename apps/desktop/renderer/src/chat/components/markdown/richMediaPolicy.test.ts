import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import test from 'node:test';
import { parseMarkdownBlocks } from './markdownParser.ts';
import { advanceMarkdownOpenSlot } from '../../state/streamingMarkdownSlot.ts';
import {
  CANVAS_BYTE_LIMIT,
  FORBIDDEN_SANDBOX_TOKENS,
  INLINE_CANVAS_CSP,
  INLINE_CANVAS_SANDBOX,
  KATEX_RENDER_OPTIONS,
  InlineCanvasPool,
  buildInlineCanvasSrcdoc,
  canvasBootSource,
  canvasResizeHeight,
  clampCanvasHeight,
  findInlineMath,
  parsePeerCanvasDirective,
  presentCodeFence,
  renderKatexHtml,
  sanitizeMermaidSvg,
  utf8ByteLength,
} from './richMediaPolicy.ts';

const cspDirectives = [
  "default-src 'none'",
  "connect-src 'none'",
  "img-src data: blob:",
  "style-src 'unsafe-inline'",
  "script-src 'unsafe-inline'",
  "font-src data:",
  "base-uri 'none'",
  "form-action 'none'",
  "object-src 'none'",
  "frame-src 'none'",
];

test('peer-canvas accepts any attribute order and either quote style', () => {
  const directive = parsePeerCanvasDirective(`::peer-canvas{title='对比' height="auto" file="notes/perf.html"}`);
  assert.deepEqual(directive, { file: 'notes/perf.html', title: '对比', height: 'auto' });
  const blocks = parseMarkdownBlocks('::peer-canvas{height="240" file=\'board.svg\'}\n');
  assert.equal(blocks[0]?.type, 'canvas_file');
  if (blocks[0]?.type === 'canvas_file') {
    assert.equal(blocks[0].file, 'board.svg');
    assert.equal(blocks[0].height, 240);
  }
});

test('unclosed math stays plain text until the closer arrives', () => {
  const partial = advanceMarkdownOpenSlot(undefined, '$$\nE=mc^2');
  assert.equal(partial.closed.some((block) => block.type === 'math_block'), false);
  const closed = parseMarkdownBlocks('$$\nE=mc^2\n$$\n');
  assert.equal(closed.some((block) => block.type === 'math_block'), true);
});

test('a peer-canvas line stays unmounted until it is complete and terminated', () => {
  const partial = advanceMarkdownOpenSlot(undefined, '::peer-canvas{file="a.html"');
  assert.equal(partial.closed.some((block) => block.type === 'canvas_file'), false);
  const held = parseMarkdownBlocks('::peer-canvas{file="a.html"}', { holdTrailingRich: true });
  assert.equal(held.some((block) => block.type === 'canvas_file'), false);
  const ready = advanceMarkdownOpenSlot(partial, '::peer-canvas{file="a.html"}\n');
  assert.equal(ready.closed.some((block) => block.type === 'canvas_file'), true);
});

test('closed html and svg fences promote only when the heuristic matches', () => {
  const document = presentCodeFence({ language: 'html', content: '<!DOCTYPE html><html></html>', closed: true });
  assert.equal(document.kind, 'canvas');
  const marked = presentCodeFence({ language: 'svg', info: 'canvas', content: '<rect />', closed: true });
  assert.equal(marked.kind, 'canvas');
  const fragment = presentCodeFence({ language: 'html', content: '<div>hello</div>', closed: true });
  assert.equal(fragment.kind, 'code');
  const svg = presentCodeFence({ language: 'svg', content: '<svg viewBox="0 0 10 10"><rect /></svg>', closed: true });
  assert.equal(svg.kind, 'canvas');
  const streaming = presentCodeFence({ language: 'html', content: '<!doctype html>', closed: false });
  assert.equal(streaming.kind, 'streaming');
  const mermaid = presentCodeFence({ language: 'mermaid', content: 'graph TD;A-->B', closed: true });
  assert.equal(mermaid.kind, 'mermaid');
  const huge = 'x'.repeat(CANVAS_BYTE_LIMIT + 1);
  const oversize = presentCodeFence({ language: 'html', content: `<!doctype html>${huge}`, closed: true });
  assert.equal(oversize.kind, 'oversize');
  if (oversize.kind === 'oversize') assert.equal(oversize.bytes, utf8ByteLength(`<!doctype html>${huge}`));
});

test('unclosed rich fences do not render an iframe, and a closed canvas does', () => {
  const streamingSlot = advanceMarkdownOpenSlot(undefined, '```html\n<!doctype html><html></html>\n');
  assert.equal(streamingSlot.openKind, 'fence');
  assert.equal(streamingSlot.closed.some((block) => block.type === 'code'), false);
  const svgSlot = advanceMarkdownOpenSlot(undefined, '```svg\n<svg></svg>\n');
  assert.equal(svgSlot.closed.some((block) => block.type === 'code'), false);
  const mermaidSlot = advanceMarkdownOpenSlot(undefined, '```mermaid\ngraph TD;A-->B\n');
  assert.equal(mermaidSlot.closed.some((block) => block.type === 'code'), false);
  const source = readFileSync(new URL('./RichMediaBlocks.tsx', import.meta.url), 'utf8');
  const message = readFileSync(new URL('./MarkdownMessage.tsx', import.meta.url), 'utf8');
  const streaming = source.slice(source.indexOf('function StreamingFenceNotice'), source.indexOf('function OversizeFence'));
  const oversize = source.slice(source.indexOf('function OversizeFence'), source.indexOf('function SandboxSurface'));
  assert.equal(streaming.includes('iframe'), false);
  assert.equal(oversize.includes('iframe'), false);
  assert.match(streaming, /正在生成中/);
  assert.match(message, /StreamingFenceNotice/);
  assert.equal(source.includes('<webview'), false);
  assert.equal(source.includes('allow-same-origin'), false);
  assert.match(source, /sandbox=\{INLINE_CANVAS_SANDBOX\}/);
  assert.match(source, /referrerPolicy="no-referrer"/);
  const preview = renderToStaticMarkup(createElement('iframe', {
    sandbox: INLINE_CANVAS_SANDBOX,
    referrerPolicy: 'no-referrer',
    srcDoc: buildInlineCanvasSrcdoc('<!doctype html><html><body>Hi</body></html>', 'token-1', ':root{color-scheme:light}'),
  }));
  assert.match(preview, /sandbox="allow-scripts"/);
  const decoded = preview.replaceAll('&#x27;', "'").replaceAll('&quot;', '"').replaceAll('&amp;', '&');
  for (const token of FORBIDDEN_SANDBOX_TOKENS) assert.equal(decoded.includes(token), false);
  for (const directive of cspDirectives) assert.ok(decoded.includes(directive), directive);
  assert.equal(INLINE_CANVAS_SANDBOX, 'allow-scripts');
});

test('srcdoc keeps the canonical policy first and drops a forged policy', () => {
  const boot = canvasBootSource('token-1');
  assert.ok(utf8ByteLength(boot) < 1024);
  const srcdoc = buildInlineCanvasSrcdoc(
    '<html><head><meta http-equiv="Content-Security-Policy" content="default-src *"><base href="https://evil.example"></head><body>Hi</body></html>',
    'token-1',
    ':root{color-scheme:light}',
  );
  assert.ok(srcdoc.indexOf(INLINE_CANVAS_CSP) < srcdoc.indexOf('<body'));
  assert.equal(srcdoc.includes('default-src *'), false);
  assert.equal(srcdoc.includes('<base'), false);
  assert.equal(INLINE_CANVAS_CSP.split(';').length, cspDirectives.length);
});

test('resize messages must carry the instance token and a finite height', () => {
  assert.equal(clampCanvasHeight(12), 80);
  assert.equal(clampCanvasHeight(400), 400);
  assert.equal(clampCanvasHeight(4000), 1600);
  assert.equal(clampCanvasHeight(Number.NaN), null);
  assert.equal(clampCanvasHeight(Number.POSITIVE_INFINITY), null);
  assert.equal(canvasResizeHeight({ type: 'peer-canvas:resize', token: 'a', height: 200 }, 'a'), 200);
  assert.equal(canvasResizeHeight({ type: 'peer-canvas:resize', token: 'forged', height: 200 }, 'a'), null);
  assert.equal(canvasResizeHeight({ type: 'peer-canvas:navigate', token: 'a', height: 200 }, 'a'), null);
  assert.equal(canvasResizeHeight({ type: 'peer-canvas:resize', token: 'a', height: Number.NaN }, 'a'), null);
});

test('twenty inline canvases keep at most six iframes and remember offscreen height', () => {
  const pool = new InlineCanvasPool();
  for (let index = 0; index < 20; index += 1) pool.observe(String(index), index < 6, index);
  assert.equal(pool.mountedIds().length, 6);
  pool.rememberHeight('0', 240);
  pool.observe('0', false, 100);
  pool.observe('6', true, 101);
  assert.equal(pool.mountedIds().includes('0'), false);
  assert.equal(pool.mountedIds().includes('6'), true);
  assert.equal(pool.mountedIds().length, 6);
  assert.equal(pool.heightOf('0'), 240);
  for (let index = 7; index < 20; index += 1) pool.observe(String(index), true, 200 + index);
  assert.ok(pool.mountedIds().length <= 6);
});

test('mermaid sanitizer strips scripts, handlers, and external urls', () => {
  const clean = sanitizeMermaidSvg('<svg><script>alert(1)</script><foreignObject><div>会话</div><script>alert(2)</script></foreignObject><rect onload="alert(1)" /><a href="javascript:alert(1)">x</a><image href="https://evil.example/a.png" /></svg>');
  assert.match(clean, /<svg/);
  assert.match(clean, /会话/);
  assert.equal(clean.includes('<script'), false);
  assert.equal(clean.includes('onload'), false);
  assert.equal(clean.includes('javascript:'), false);
  assert.equal(clean.includes('https://'), false);
});

test('inline math ignores currency, escapes, and code spans', async () => {
  assert.equal(KATEX_RENDER_OPTIONS.trust, false);
  assert.equal(KATEX_RENDER_OPTIONS.throwOnError, false);
  assert.equal(findInlineMath('$5 到 $10'), null);
  assert.equal(findInlineMath('价格 $19.9'), null);
  assert.equal(findInlineMath('skip \\$not$'), null);
  assert.equal(findInlineMath('cost $O(N^2)$ today')?.tex, 'O(N^2)');
  const mixed = 'use `$O(N^2)$` and $O(N^2)$';
  const visible = findInlineMath(mixed);
  assert.equal(visible?.tex, 'O(N^2)');
  assert.equal(visible?.start, mixed.lastIndexOf('$O(N^2)$'));
  const inlineSource = readFileSync(new URL('./InlineMarkdown.tsx', import.meta.url), 'utf8');
  const codeBranch = inlineSource.slice(inlineSource.indexOf("next.type === 'code'"), inlineSource.indexOf("next.type === 'strong'"));
  assert.equal(codeBranch.includes('InlineMathView'), false);
  assert.equal(codeBranch.includes('renderInlineMarkdown'), false);
  const inline = await renderKatexHtml('O(N^2)', false);
  const block = await renderKatexHtml('\\frac{a}{b}', true);
  assert.match(inline ?? '', /katex/);
  assert.match(block ?? '', /katex/);
  const hostile = await renderKatexHtml('\\href{javascript:alert(1)}{x}', false);
  assert.equal(hostile, null);
  assert.equal(await renderKatexHtml('\\htmlClass{x}{y}', false), null);
});

test('canvas toolbar copy stays on one row and the work panel does not nest another card', () => {
  const css = readFileSync(new URL('../../styles/rich-media.css', import.meta.url), 'utf8');
  const action = css.slice(css.indexOf('.peer-canvas-action {'), css.indexOf('.peer-canvas-action:hover'));
  assert.match(action, /display:\s*inline-flex/);
  assert.match(action, /flex-direction:\s*row/);
  assert.match(action, /align-items:\s*center/);
  assert.match(action, /gap:\s*4px/);
  assert.match(action, /white-space:\s*nowrap/);
  assert.match(action, /flex-shrink:\s*0/);
  const blocks = readFileSync(new URL('./RichMediaBlocks.tsx', import.meta.url), 'utf8');
  const preview = blocks.slice(blocks.indexOf('export function CanvasPreview'), blocks.indexOf('function useCanvasFile'));
  assert.match(preview, /inWorkPanel \? null : <button/);
  assert.match(preview, /data-peer-canvas-embed/);
  const popout = blocks.slice(blocks.indexOf('export function InlineCanvasPopout'));
  assert.match(popout, /inWorkPanel \/>/);
  assert.equal(popout.includes('peer-canvas-card'), false);
});

test('the desktop window policy stays local for workers, fonts, and frames', () => {
  const html = readFileSync(new URL('../../../../../index.html', import.meta.url), 'utf8');
  assert.match(html, /worker-src 'self' blob:/);
  assert.match(html, /font-src 'self' data:/);
  assert.match(html, /img-src 'self' data: blob:/);
  assert.match(html, /frame-src 'self' about: blob: data:/);
  assert.match(html, /base-uri 'none'/);
  assert.match(html, /object-src 'none'/);
});
