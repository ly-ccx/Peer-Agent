import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import { createI18n } from '@peer-agent/i18n';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import * as jsx from 'react/jsx-runtime';
import ts from 'typescript';
import type {
  SettingsLoadingSkeleton as SkeletonComponent,
  SettingsReadErrorCard as ReadErrorComponent,
} from './SettingsLoadingSkeleton';

const source = readFileSync(new URL('./SettingsLoadingSkeleton.tsx', import.meta.url), 'utf8');
const exports: {
  SettingsLoadingSkeleton?: typeof SkeletonComponent;
  SettingsReadErrorCard?: typeof ReadErrorComponent;
} = {};
runInNewContext(ts.transpileModule(source, {
  compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX },
}).outputText, {
  exports,
  require(id: string) {
    if (id === 'react/jsx-runtime') return jsx;
    if (id === '../icons') return { PeerIcon: ({ name }: { name: string }) => createElement('svg', { 'data-icon': name }) };
    throw Error(id);
  },
});

const SettingsLoadingSkeleton = exports.SettingsLoadingSkeleton!;
const SettingsReadErrorCard = exports.SettingsReadErrorCard!;
const frostCss = readFileSync(new URL('./frost-settings.css', import.meta.url), 'utf8');

test('routing skeleton renders 4 tier cards + 1 list card with status aria-label and no floating loading text', () => {
  const i18n = createI18n('zh-CN');
  const label = i18n.t('forms.loading');
  const html = renderToStaticMarkup(createElement(SettingsLoadingSkeleton, { variant: 'routing', label }));

  assert.match(html, /role="status"/);
  assert.match(html, new RegExp(`aria-label="${label.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}"`));
  assert.equal((html.match(/data-settings-skeleton-card="tier"/g) ?? []).length, 4);
  assert.equal((html.match(/data-settings-skeleton-card="list"/g) ?? []).length, 1);
  // Visible text content inside the skeleton must be empty (no floating "正在读取设置...").
  assert.equal(html.replace(/<[^>]+>/g, '').trim(), '');
});

test('engines skeleton renders list and detail cards without bare loading text', () => {
  const html = renderToStaticMarkup(createElement(SettingsLoadingSkeleton, { variant: 'engines', label: 'Loading' }));
  assert.match(html, /role="status"/);
  assert.equal((html.match(/data-settings-skeleton-card="list"/g) ?? []).length, 1);
  assert.equal((html.match(/data-settings-skeleton-card="detail"/g) ?? []).length, 1);
  assert.equal(html.replace(/<[^>]+>/g, '').trim(), '');
});

test('read error card renders alert role, SVG warning icon and retry button', () => {
  const i18n = createI18n('zh-CN');
  const html = renderToStaticMarkup(createElement(SettingsReadErrorCard, { i18n, onRetry() {} }));
  assert.match(html, /role="alert"/);
  assert.match(html, /data-icon="warning"/);
  assert.ok(html.includes(i18n.t('forms.loadFailed')));
  assert.ok(html.includes(`>${i18n.t('forms.retry')}</button>`));
});

test('skeleton CSS follows Frost v2 paper card tokens, centralized motion, and reduced-motion fallback', () => {
  assert.doesNotMatch(frostCss, /@keyframes\s/);
  assert.match(frostCss, /\.settings-skeleton-card\s*\{[\s\S]*?background:\s*var\(--paper-raised\)/);
  assert.match(frostCss, /\.settings-skeleton-card\s*\{[\s\S]*?border:\s*1px solid var\(--chrome-hairline\)/);
  assert.match(frostCss, /\.settings-skeleton-card\s*\{[\s\S]*?border-radius:\s*var\(--ui-radius-sheet\)/);
  assert.match(frostCss, /\.settings-skeleton-card\s*\{[\s\S]*?box-shadow:\s*var\(--shadow-row\)/);
  assert.match(frostCss, /\.settings-skeleton-card\s*\{[\s\S]*?padding:\s*16px/);
  assert.match(frostCss, /\.settings-skeleton-bar\s*\{[\s\S]*?background:\s*var\(--control-fill\)/);
  assert.match(frostCss, /\.settings-skeleton-bar\s*\{[\s\S]*?animation:\s*motion-pulse-soft/);
  assert.match(frostCss, /@media \(prefers-reduced-motion: reduce\)\s*\{\s*\.settings-skeleton-bar\s*\{\s*animation:\s*none;\s*\}\s*\}/);
});
