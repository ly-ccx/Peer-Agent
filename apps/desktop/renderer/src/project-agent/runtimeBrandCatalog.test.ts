import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

import { resolveBotChannelBadge } from './botChannelBadge.ts';
import {
  RUNTIME_BRAND_IDS,
  executorKindFromRuntime,
  resolveRuntimeBrandId,
  runtimeBrandInk,
  runtimeBrandMark,
} from './runtimeBrandCatalog.ts';
import { RUNTIME_BRAND_MARKS } from './runtimeBrandMarks.ts';

const iconDirectory = fileURLToPath(new URL('../assets/runtime-icons/', import.meta.url));
const FAKE_PATHS = [
  'M8 2v12M2 8h12M3.8 3.8l8.4 8.4',
  'M8 5a3 3 0 1 0-3 5h3',
  'm4 5 3 3-3 3m4 0h4',
  'M8 1.5A8 8 0 0 0 14.5 8',
];

function svgBody(source: string) {
  const viewBox = source.match(/\bviewBox="([^"]+)"/)?.[1] ?? '';
  const open = source.indexOf('>');
  const close = source.lastIndexOf('</svg>');
  const inner = source.slice(open + 1, close).replace(/\s+/g, ' ').trim();
  const root = source.slice(0, open);
  const paint: Record<string, string> = {};
  for (const name of ['fill', 'fill-rule', 'stroke', 'stroke-width', 'stroke-linecap', 'stroke-linejoin', 'clip-rule']) {
    const match = root.match(new RegExp(`\\b${name}="([^"]+)"`));
    if (match) paint[name] = match[1]!;
  }
  return { viewBox, inner, paint };
}

test('every official registry SVG is embedded without XML, titles, or the old drawn marks', () => {
  const files = readdirSync(iconDirectory).filter(name => name.endsWith('.svg'));
  const ids = files.map(name => name.replace(/\.svg$/, '')).sort();
  assert.equal(ids.length, 47);
  assert.deepEqual(RUNTIME_BRAND_IDS, ids);
  const joined = Object.values(RUNTIME_BRAND_MARKS).map(mark => mark.inner).join('\n');
  for (const fake of FAKE_PATHS) assert.equal(joined.includes(fake), false, fake);
  for (const file of files) {
    const source = readFileSync(`${iconDirectory}${file}`, 'utf8');
    assert.equal(source.includes('<?xml'), false, file);
    assert.equal(/<title[\s>]/i.test(source), false, file);
    assert.equal(/<script[\s>]/i.test(source), false, file);
    const parsed = svgBody(source);
    const mark = RUNTIME_BRAND_MARKS[file.replace(/\.svg$/, '')];
    assert.ok(mark, file);
    assert.equal(mark.viewBox, parsed.viewBox, file);
    assert.equal(mark.inner.replace(/\s+/g, ' ').trim(), parsed.inner, file);
    assert.deepEqual(mark.root ?? {}, parsed.paint, file);
    assert.match(`${mark.inner}\n${JSON.stringify(mark.root ?? {})}`, /currentColor/, file);
  }
});

test('aliases and official light colors resolve to the publisher mark', () => {
  assert.equal(resolveRuntimeBrandId('codex'), 'codex-acp');
  assert.equal(resolveRuntimeBrandId('claude_code'), 'claude-acp');
  assert.equal(resolveRuntimeBrandId('claude-code'), 'claude-acp');
  assert.equal(resolveRuntimeBrandId('cursor_agent'), 'cursor');
  assert.equal(resolveRuntimeBrandId('gemini_cli'), 'gemini');
  assert.equal(resolveRuntimeBrandId('gemini-cli'), 'gemini');
  assert.equal(resolveRuntimeBrandId('kimi_cli'), 'kimi-code');
  assert.equal(resolveRuntimeBrandId('qwen_code'), 'qwen-code');
  assert.equal(resolveRuntimeBrandId('pi'), 'pi-acp');
  assert.equal(resolveRuntimeBrandId('github-copilot-cli'), 'github-copilot-cli');
  assert.equal(resolveRuntimeBrandId('opencode'), 'opencode');
  assert.equal(resolveRuntimeBrandId('grok'), 'grok-build');
  assert.equal(resolveRuntimeBrandId('peer'), null);
  assert.equal(resolveRuntimeBrandId('custom_acp'), null);
  assert.equal(resolveRuntimeBrandId('unregistered'), null);
  assert.match(runtimeBrandMark('codex')?.inner ?? '', /M22\.282 9\.821/);
  assert.match(runtimeBrandMark('claude-acp')?.inner ?? '', /M 233\.959793/);
  assert.equal(runtimeBrandMark('cursor')?.viewBox, '0 0 466.73 532.09');
  assert.match(runtimeBrandMark('opencode')?.inner ?? '', /M13 14H3V2H13V14Z/);
  assert.match(runtimeBrandMark('gemini')?.inner ?? '', /M11\.04 19\.32/);
  assert.deepEqual(runtimeBrandInk('claude-acp'), { paper: '#D97757', obsidian: '#E68A6B' });
  assert.deepEqual(runtimeBrandInk('gemini'), { paper: '#3B71E8', obsidian: '#7CA7FF' });
  assert.deepEqual(runtimeBrandInk('qwen-code'), { paper: '#5C47E5', obsidian: '#9A8CFF' });
  assert.deepEqual(runtimeBrandInk('glm-acp-agent'), { paper: '#2A5CE6', obsidian: '#759BFF' });
  assert.deepEqual(runtimeBrandInk('minimax-code'), { paper: '#E13B5F', obsidian: '#F46D8A' });
  assert.deepEqual(runtimeBrandInk('amp-acp'), { paper: '#D9483B', obsidian: '#F2796E' });
  assert.deepEqual(runtimeBrandInk('kiro'), { paper: '#7C4DFF', obsidian: '#AE8CFF' });
  assert.deepEqual(runtimeBrandInk('codex-acp'), { paper: '#18191B', obsidian: '#ECEEF2' });
  assert.deepEqual(runtimeBrandInk('claude-acp', 'mono'), { paper: '#18191B', obsidian: '#ECEEF2' });
  assert.equal(executorKindFromRuntime('claude_code'), 'claude-code');
  assert.equal(executorKindFromRuntime('acp', 'cursor_agent'), 'cursor_agent');
  assert.equal(executorKindFromRuntime('acp', 'gemini-cli'), 'gemini-cli');
  assert.equal(executorKindFromRuntime('acp', 'opencode'), 'opencode');
  assert.equal(executorKindFromRuntime('acp', 'unregistered'), 'acp');
  assert.equal(executorKindFromRuntime('acp', 'custom_acp'), 'acp');
  assert.equal(executorKindFromRuntime('codex'), 'codex');
  assert.equal(executorKindFromRuntime(undefined), 'peer');
});

test('avatar badges prefer the engine mark, then the connected model channel', () => {
  assert.deepEqual(resolveBotChannelBadge({ executorKind: 'codex', runtimeManifestId: 'codex' }), {
    kind: 'engine', manifestId: 'codex', executorKind: 'codex',
  });
  assert.deepEqual(resolveBotChannelBadge({
    executorKind: 'acp', runtimeManifestId: 'cursor',
  }), { kind: 'engine', manifestId: 'cursor', executorKind: 'acp' });
  assert.deepEqual(resolveBotChannelBadge({
    executorKind: 'peer', providerBrandHints: { channelId: 'openai', modelId: 'gpt-5' },
  }), { kind: 'engine', manifestId: 'codex-acp', executorKind: 'peer' });
  const anthropic = resolveBotChannelBadge({
    executorKind: 'peer', providerBrandHints: { brand: 'anthropic' },
  });
  assert.equal(anthropic?.kind, 'engine');
  if (anthropic?.kind === 'engine') assert.equal(anthropic.manifestId, 'claude-acp');
  const deepseek = resolveBotChannelBadge({
    executorKind: 'peer', providerBrandHints: { channelId: 'deepseek', baseUrl: 'https://api.deepseek.com' },
  });
  assert.equal(deepseek?.kind, 'raster');
  if (deepseek?.kind === 'raster') assert.equal(deepseek.brand, 'deepseek');
  assert.equal(resolveBotChannelBadge({ executorKind: 'peer' }), null);
  assert.equal(resolveBotChannelBadge({
    executorKind: 'codex', runtimeManifestId: 'codex', providerBrandHints: { channelId: 'deepseek' },
  })?.kind, 'engine');
});
