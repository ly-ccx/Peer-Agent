import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import { renderToStaticMarkup } from 'react-dom/server';
import * as jsxRuntime from 'react/jsx-runtime';
import ts from 'typescript';

const rawGlyph = /[↻↺⟳\u21bb\u21ba\u27f3]/;

function read(path: string) {
  return readFileSync(new URL(path, import.meta.url), 'utf8');
}

function load<T>(file: string, imports: Record<string, unknown>): T {
  const exports = {};
  runInNewContext(ts.transpileModule(read(file), {
    compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX },
  }).outputText, {
    exports,
    require(id: string) {
      if (id === 'react/jsx-runtime') return jsxRuntime;
      assert.ok(Object.hasOwn(imports, id), `Unexpected ${id} in ${file}`);
      return imports[id];
    },
  });
  return exports as T;
}

const peerIcon = load<typeof import('../../ui/icons/PeerIcon')>('../../ui/icons/PeerIcon.tsx', {
  './LUCIDE-LICENSE?raw': 'license',
});
const meta = load<typeof import('./quotaCardMeta')>('./quotaCardMeta.tsx', {
  '../../ui/icons/PeerIcon': peerIcon,
});

test('quota card reset metadata renders a fine clock svg and no raw refresh glyph', () => {
  const html = renderToStaticMarkup(meta.QuotaCardMeta({
    status: '余量有限',
    reset: '2h 30m',
    resetTitle: '距离额度重置剩余时间',
  }));
  assert.equal(rawGlyph.test(html), false);
  assert.match(html, /data-quota-meta="statusDot"/);
  assert.match(html, /data-quota-meta="statusText"/);
  assert.match(html, /余量有限/);
  assert.match(html, /data-quota-meta="resetTimeText"/);
  assert.match(html, /2h 30m/);
  assert.match(html, /title="距离额度重置剩余时间"/);
  assert.match(html, /<svg[^>]*data-quota-meta="resetIconSvg"[^>]*>/);
  assert.match(html, /width="12"/);
  assert.match(html, /height="12"/);
  assert.match(html, /stroke-width="1.5"/);
  assert.match(html, /stroke-linecap="round"/);
  assert.match(html, /stroke-linejoin="round"/);
  assert.match(html, /<circle[^>]*cx="12"[^>]*cy="12"[^>]*r="9"/);
  assert.match(html, /M12 7v5l3 2/);
  assert.doesNotMatch(html, /M20 4v6h-6/);
  const svg = html.match(/<svg\b[^>]*data-quota-meta="resetIconSvg"[^>]*>/i);
  assert.ok(svg);
  assert.match(svg[0], /^<svg\b/);
});

test('quota surfaces that show reset time do not keep a raw refresh glyph', () => {
  const sources = [
    './quotaCardMeta.tsx',
    './UsageQuotaModal.tsx',
    './usage-quota-modal.css',
    '../../settings/UsageAccountLayers.tsx',
    '../../settings/UsageStatsPanel.tsx',
    '../../settings/unified-usage.css',
    '../../settings/usage-settings.css',
  ].map(read).join('\n');
  assert.equal(rawGlyph.test(sources), false);
  assert.match(read('./quotaCardMeta.tsx'), /name="clock"/);
  assert.match(read('./UsageQuotaModal.tsx'), /name="refresh" size=\{12\}/);
  assert.match(read('./quota-channel-card.css'), /font-variant-numeric:\s*tabular-nums/);
  assert.doesNotMatch(read('./UsageQuotaModal.tsx'), /QuotaCardMeta/);
  assert.doesNotMatch(read('./UsageQuotaModal.tsx'), /name="refresh" size=\{10\}/);
});

test('quota card meta row centers the status and reset segments on one line', () => {
  const css = read('./usage-quota-modal.css');
  assert.match(css, /\.usage-quota-item-status\s*\{[^}]*display:\s*flex;[^}]*align-items:\s*center;[^}]*gap:\s*8px;[^}]*min-height:\s*16px;[^}]*font-size:\s*11\.5px;[^}]*line-height:\s*1;/s);
  assert.match(css, /\.usage-quota-state,\s*\.usage-quota-reset\s*\{[^}]*display:\s*inline-flex;[^}]*align-items:\s*center;[^}]*font-size:\s*11\.5px;[^}]*line-height:\s*1;[^}]*white-space:\s*nowrap;/s);
  assert.match(css, /\.usage-quota-state\s*\{[^}]*gap:\s*5px;/s);
  assert.match(css, /\.usage-quota-reset\s*\{[^}]*gap:\s*4px;[^}]*font-variant-numeric:\s*tabular-nums;/s);
  assert.match(css, /\.usage-quota-state > i\s*\{[^}]*width:\s*6px;[^}]*height:\s*6px;[^}]*margin:\s*0;/s);
  assert.match(css, /\.usage-quota-reset \.peer-icon\s*\{[^}]*display:\s*block;[^}]*flex-shrink:\s*0;[^}]*width:\s*12px;[^}]*height:\s*12px;[^}]*color:\s*var\(--graphite-soft\);/s);
  const metaRules = css.slice(css.indexOf('.usage-quota-item-status'), css.indexOf('.usage-quota-opt-in'));
  assert.doesNotMatch(metaRules, /align-items:\s*baseline|vertical-align:/);
});
