import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import { createElement, type ReactNode } from 'react';
import * as react from 'react';
import * as jsxRuntime from 'react/jsx-runtime';
import { renderToStaticMarkup } from 'react-dom/server';
import { createI18n } from '@peer-agent/i18n';
import ts from 'typescript';

interface MemoryItemFixture {
  readonly id: string;
  readonly kind: string;
  readonly status: 'active' | 'forgotten' | 'expired' | 'conflicted';
  readonly trust: 'stated' | 'verified';
  readonly text: string;
  readonly scope: 'project' | 'user';
  readonly revision: string;
}

function renderMemoryTab(options: {
  readonly locale?: 'zh-CN' | 'en-US';
  readonly items?: readonly MemoryItemFixture[];
  readonly pendingCount?: number;
  readonly presentation?: 'personalization';
  readonly consolidateConfirmed?: boolean;
} = {}) {
  const {
    locale = 'zh-CN',
    items = [],
    pendingCount = 0,
    presentation,
    consolidateConfirmed = false,
  } = options;
  const source = readFileSync(new URL('./MemoryTab.tsx', import.meta.url), 'utf8');
  const compiled = ts.transpileModule(source, {
    compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX, target: ts.ScriptTarget.ES2022 },
  }).outputText;

  const resourceValue = {
    items,
    policy: {
      useMemory: true,
      autoCurate: true,
      learnPreferences: true,
      globalEnabled: true,
      projectEnabled: true,
      rawAutoCurate: true,
      rawLearnPreferences: true,
      reasonCodes: [],
      rootStatus: { readOnly: false },
      policyEpoch: 1,
      settingsRevision: 1,
      profileRevision: 1,
    },
    managed: false,
    pendingCount,
    candidates: [],
  };

  const exports: { MemoryTab?: (props: Record<string, unknown>) => ReactNode } = {};
  runInNewContext(compiled, {
    exports,
    require(id: string) {
      if (id === 'react') return { ...react, useLayoutEffect: react.useEffect };
      if (id === 'react/jsx-runtime') return jsxRuntime;
      if (id.endsWith('.css')) return {};
      if (id === './MemoryCandidates') return { MemoryCandidates: () => null };
      if (id === '../../app/components/MotionDetails') {
        return {
          MotionDetails: ({ children, ...rest }: Record<string, unknown>) => createElement('details', rest, children as ReactNode),
        };
      }
      if (id === '../../app/components/Dropdown') return { Dropdown: () => null };
      if (id === '../../clientApi') {
        return {
          clientApi: {
            onProjectAgentChanged: () => () => {},
            projectMemoryConsolidate: async () => ({ ok: true }),
          },
        };
      }
      if (id === '../../ui/boolean-controls') return { Switch: () => null };
      if (id === '../../ui/resources/ResourceFeedback') {
        return {
          ResourceFeedback: ({ action }: { action?: { confirmed?: boolean } }) => (
            action?.confirmed
              ? createElement('div', { className: 'ui-form-feedback', role: 'status' }, createElement('p', null, '操作已确认'))
              : null
          ),
        };
      }
      if (id === '../../ui/resources/ResourceEditor') return { ResourceEditor: () => null };
      if (id === '../../ui/resources/useResourceState') {
        return {
          useResourceRead: () => ({
            loaded: true,
            loading: false,
            error: false,
            value: resourceValue,
            reload: async () => {},
            accept: () => {},
            snapshot: () => ({ value: resourceValue }),
          }),
          useResourceActions: () => ({
            run: async () => true,
            get: (key: string) => ({
              pending: false,
              error: false,
              cancelled: false,
              confirmed: key === 'consolidate' && consolidateConfirmed,
            }),
          }),
        };
      }
      if (id === '../../ui/forms/UnsavedChanges') return { useGuardedNavigation: () => (fn: () => void) => fn() };
      if (id === '../../ui/icons') {
        return {
          PeerIcon: ({ name, size, className }: { name: string; size?: number; className?: string }) =>
            createElement('svg', {
              className: ['peer-icon', className].filter(Boolean).join(' '),
              'data-icon': name,
              width: size ?? 16,
              height: size ?? 16,
            }),
        };
      }
      if (id === '../state/memoryPage') {
        return {
          memoryPage: (rows: readonly unknown[]) => ({
            items: rows,
            page: 0,
            pages: 1,
            start: rows.length ? 1 : 0,
            end: rows.length,
            total: rows.length,
          }),
        };
      }
      if (id === '../state/drawerState') return { readMemoryRecords: (rows: unknown[]) => rows };
      throw new Error(`Unexpected import ${id}`);
    },
  });

  assert.equal(typeof exports.MemoryTab, 'function');
  return renderToStaticMarkup(createElement(exports.MemoryTab!, {
    workspaceId: 'bot-1',
    presentation,
    i18n: createI18n(locale),
  }));
}

test('MemoryTab renders restrained health bar metadata, compact consolidate action, and non-color conflict cue', () => {
  const calmHtml = renderMemoryTab({
    locale: 'zh-CN',
    items: [
      { id: 'm1', kind: 'fact', status: 'active', trust: 'verified', text: 'Uses pnpm', scope: 'project', revision: 'r1' },
    ],
    pendingCount: 2,
    consolidateConfirmed: true,
  });
  assert.match(calmHtml, /class="bot-memory-health"/);
  assert.doesNotMatch(calmHtml, /data-has-conflicts="true"/);
  assert.match(calmHtml, /class="bot-memory-health-summary">活跃 1 · 待确认 2 · 冲突 0<\/span>/);
  assert.doesNotMatch(calmHtml, /bot-memory-health-warn-icon/);
  assert.match(calmHtml, /class="ui-button bot-memory-health-action"/);
  assert.match(calmHtml, /class="ui-form-feedback"[^>]*><p>操作已确认<\/p>/);

  const conflictHtml = renderMemoryTab({
    locale: 'en-US',
    items: [
      { id: 'm1', kind: 'fact', status: 'active', trust: 'verified', text: 'Uses pnpm', scope: 'project', revision: 'r1' },
      { id: 'm2', kind: 'fact', status: 'conflicted', trust: 'stated', text: 'Uses yarn', scope: 'project', revision: 'r2' },
    ],
    pendingCount: 1,
  });
  assert.match(conflictHtml, /class="bot-memory-health" data-has-conflicts="true"/);
  assert.match(conflictHtml, /bot-memory-health-warn-icon" data-icon="warning"/);
  assert.match(conflictHtml, /class="bot-memory-health-summary">1 active · 1 pending · 1 conflicts<\/span>/);
});

test('memory-health.css enforces Frost typography, divider, compact button, and restrained feedback tokens', () => {
  const css = readFileSync(new URL('../styles/memory-health.css', import.meta.url), 'utf8');
  const settingsCss = readFileSync(new URL('../styles/bot-settings.css', import.meta.url), 'utf8');

  assert.match(
    css,
    /\.bot-memory-health\s*\{[^}]*padding:\s*2px 0 12px;[^}]*border-bottom:\s*1px solid color-mix\(in srgb, var\(--chrome-hairline\) 75%, transparent\);/,
  );
  assert.match(
    css,
    /\.bot-memory-health-summary\s*\{[^}]*color:\s*var\(--graphite-soft\);[^}]*font-size:\s*12px;[^}]*font-weight:\s*500;[^}]*font-variant-numeric:\s*tabular-nums;/,
  );
  assert.match(
    css,
    /\.bot-memory-health\[data-has-conflicts='true'\] \.bot-memory-health-summary\s*\{[^}]*color:\s*var\(--state-danger-text\);/,
  );
  assert.match(
    css,
    /\.bot-memory-health > \.bot-memory-health-action\s*\{[^}]*height:\s*28px;[^}]*min-height:\s*28px;[^}]*padding:\s*0 10px;[^}]*font-size:\s*12px;/,
  );
  assert.match(
    css,
    /\.bot-memory-section > \.ui-form-feedback\s*\{[^}]*font-size:\s*12px;[^}]*color:\s*var\(--graphite-soft\);/,
  );
  assert.match(settingsCss, /\.bot-drawer-body \.bot-memory-section\s*\{[^}]*padding:\s*10px 14px 12px;/);
  assert.doesNotMatch(css, /#[0-9a-fA-F]{3,8}\b/);
  assert.doesNotMatch(css, /--azure-trace/);
});
