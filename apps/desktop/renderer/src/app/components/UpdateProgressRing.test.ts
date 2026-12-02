import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import { renderToStaticMarkup } from 'react-dom/server';
import ts from 'typescript';

const exports = {} as typeof import('./UpdateProgressRing');
const source = readFileSync(new URL('./UpdateProgressRing.tsx', import.meta.url), 'utf8');
runInNewContext(ts.transpileModule(source, {
  compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX },
}).outputText, { exports, require: createRequire(import.meta.url) });

test('centered ring uses a transparent 28px SVG and hides the zero-percent cap', () => {
  const markup = renderToStaticMarkup(exports.UpdateProgressRing({ size: 'md', percent: 0 }));
  assert.match(markup, /viewBox="0 0 28 28" fill="none"/);
  assert.match(markup, /r="11.5" stroke-width="2.75" stroke-linecap="round"/);
  assert.match(markup, /transform="rotate\(-90 14 14\)"/);
  assert.match(markup, /opacity="0"/);
  assert.match(markup, /data-digits="1">0<\/span>/);
});

test('38% displays the matching dash and 100% verification closes the arc', () => {
  const markup = renderToStaticMarkup(exports.UpdateProgressRing({ size: 'md', percent: 38 }));
  const offset = Number(markup.match(/stroke-dashoffset="([^"]+)"/)?.[1]);
  assert.ok(Math.abs(offset - 2 * Math.PI * 11.5 * 0.62) < 0.00001);
  assert.match(markup, /data-digits="2">38<\/span>/);
  const verifying = renderToStaticMarkup(exports.UpdateProgressRing({ size: 'md', percent: 99, stage: 'verifying' }));
  assert.match(verifying, /motion-pulse-soft/);
  assert.match(verifying, /stroke-dashoffset="0" opacity="1"/);
  assert.match(verifying, /data-digits="3">100<\/span>/);
});

test('settings and classic ring sizes use their own radii without center numerals', () => {
  const settings = renderToStaticMarkup(exports.UpdateProgressRing({ size: 'sm', percent: 38 }));
  assert.match(settings, /viewBox="0 0 16 16".*r="6.25".*rotate\(-90 8 8\)/);
  const classic = renderToStaticMarkup(exports.UpdateProgressRing({ size: 'xs', percent: 38 }));
  assert.match(classic, /viewBox="0 0 14 14".*r="5.25".*rotate\(-90 7 7\)/);
  assert.doesNotMatch(settings + classic, /bot-upgrade-value/);
});
