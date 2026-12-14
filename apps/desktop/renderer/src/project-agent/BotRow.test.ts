import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import * as react from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import * as jsxRuntime from 'react/jsx-runtime';
import { createI18n } from '@peer-agent/i18n';
import { generateAvatar, isGlobalBotProfile, type BotListItem } from '@peer-agent/protocol';
import ts from 'typescript';
import { botAvatarMood } from './state/botAvatarState.ts';
import { botPreview } from './state/botPreview.ts';

const { BotRow } = (() => {
  const exports = {} as typeof import('./BotRow');
  const imports: Record<string, unknown> = {
    react,
    'react/jsx-runtime': jsxRuntime,
    '@peer-agent/protocol': { isGlobalBotProfile },
    './botChannelCatalog': { useBotAvatarRuntime: () => ({}) },
    './BotAvatar': { BotAvatar: () => null },
    './BotAttentionBadge': { BotAttentionBadge: () => null },
    '../ui/icons': { PeerIcon: () => null },
    './SidebarSubtaskDisclosure': { SidebarSubtaskDisclosure: () => null },
    './state/botAvatarState': { botAvatarMood },
    './state/botPreview': { botPreview },
  };
  const source = readFileSync(new URL('./BotRow.tsx', import.meta.url), 'utf8');
  const compiled = ts.transpileModule(source, {
    compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX },
  }).outputText;
  runInNewContext(compiled, { exports, require(id: string) {
    assert.ok(Object.hasOwn(imports, id), `Unexpected import ${id}`);
    return imports[id];
  } });
  return exports;
})();

test('running work takes priority over a localized Matter failure preview', () => {
  for (const [locale, working, failed, title] of [
    ['zh-CN', '1 个工作中', '执行启动失败', '修复筛选'],
    ['en-US', '1 working', 'Execution failed to start', 'Repair filters'],
  ] as const) {
    const i18n = createI18n(locale);
    const row = (running: number) => {
      const item: BotListItem = {
        workspaceId: 'fixture',
        profile: { workspaceId: 'fixture', displayName: 'peer-dev', avatar: generateAvatar('fixture') },
        preview: 'Earlier message',
        lastPreviewCard: { kind: 'matter_run_failure', failureStage: 'preflight', transition: 'failed', number: 10, title },
        lastActiveAt: '',
        state: { needsYou: 0, unread: 1, running },
      };
      const html = renderToStaticMarkup(react.createElement(BotRow, {
        item, i18n, highlighted: false, opened: false, timeLabel: '', onOpen: () => {},
      }));
      return /<span class="bot-row-preview">([^<]*)<\/span>/.exec(html)?.[1];
    };
    assert.equal(row(1), working);
    assert.equal(row(0), `${failed} · #10 ${title}`);
  }
});

test('sidebar and home previews localize unavailable cards without echoing raw or bilingual text', () => {
  for (const locale of ['zh-CN', 'en-US'] as const) {
    const i18n = createI18n(locale);
    const preview = (lastPreviewCard: BotListItem['lastPreviewCard']) => {
      const text = botPreview({ lastPreviewCard, preview: 'ACP 暂时不可用。 / ACP is unavailable runtime_protocol_timeout' }, i18n);
      assert.doesNotMatch(text, /runtime_| \/ /);
      return text;
    };
    const timeout = { method: 'session/load', phase: 'response', elapsedMs: 15002, budgetMs: 15000 } as const;
    const card = { kind: 'agent_unavailable', errorCode: 'runtime_protocol_timeout' } as const;
    assert.equal(preview({ ...card, timeout }), locale === 'zh-CN'
      ? '外部执行引擎恢复会话超时（session/load，等待 15.0 秒，限时 15 秒）'
      : 'External engine timed out while resuming session (session/load, waited 15.0s, limit 15s)');
    assert.equal(preview({ ...card, restoreTimeout: timeout }), preview({ ...card, timeout }));
    for (const [errorCode, key] of [
      ['runtime_protocol_timeout', 'projectAgent.chat.timeoutUnknown'],
      ['runtime_acp_auth_required', 'projectAgent.chat.runtimeAuthRequired'],
      ['runtime_model_unavailable', 'projectAgent.chat.runtimeModelUnavailable'],
      ['runtime_transport_unavailable', 'projectAgent.chat.runtimeTransportUnavailable'],
      ['runtime_acp_transport_unavailable', 'projectAgent.chat.runtimeTransportUnavailable'],
      ['constructor', 'projectAgent.chat.unavailable'],
      ['runtime_unknown', 'projectAgent.chat.unavailable'],
    ] as const) {
      assert.equal(preview({ ...card, errorCode }), i18n.t(key));
    }
  }
});
