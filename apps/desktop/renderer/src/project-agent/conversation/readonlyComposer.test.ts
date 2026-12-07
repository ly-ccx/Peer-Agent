import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import { createElement } from 'react';
import * as jsxRuntime from 'react/jsx-runtime';
import * as react from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import ts from 'typescript';
import { createI18n } from '@peer-agent/i18n';

const desktopRequire = createRequire(new URL('../../../../package.json', import.meta.url));
const shortcuts = desktopRequire('./electron/shared/desktop-shortcuts.mjs');

function loadComponent<T>(file: string, imports: Record<string, unknown>): T {
  const exports = {};
  const compiled = ts.transpileModule(readFileSync(new URL(file, import.meta.url), 'utf8'), {
    compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX, target: ts.ScriptTarget.ES2022 },
  }).outputText;
  runInNewContext(compiled, {
    exports,
    require(id: string) {
      if (id === 'react/jsx-runtime') return jsxRuntime;
      if (id === 'react') return react;
      assert.ok(Object.hasOwn(imports, id), `Unexpected import ${id} in ${file}`);
      return imports[id];
    },
  });
  return exports as T;
}

const { BotComposer } = loadComponent<typeof import('./BotComposer')>('./BotComposer.tsx', {
  '../../app/state/desktopShortcuts': {
    displayShortcut: (accelerator: string) => accelerator,
    isMacShortcuts: false,
    useDesktopShortcuts: () => ({ sendMessage: 'enter' }),
    useStopReplyShortcut: () => {},
  },
  '../../../../electron/shared/desktop-shortcuts.mjs': shortcuts,
  '../../chat/hooks/useInputPrediction': {
    useInputPrediction: ({ text }: { text: string }) => ({
      editorText: text,
      isPresented: false,
      onChange: () => {},
      onKeyDown: () => false,
      invalidate: () => {},
      isEditingComposition: () => false,
    }),
  },
  '../../chat/components/ComposerInputSuggestion': { ComposerInputSuggestion: () => null },
  './ResourceFeedbackCards': { ResourceFeedbackCards: () => null },
  './QuoteChip': { QuoteChip: () => null },
  '../../ui/icons': { PeerIcon: () => createElement('svg') },
  '../../app/hooks/useCompositionGuard': {
    useCompositionGuard: () => ({
      active: () => false,
      start: () => {},
      end: () => {},
      keyUp: () => {},
      keyDown: () => false,
      reset: () => {},
    }),
  },
  '../../chat/state/quickChatAttachments': { getClipboardFiles: () => [] },
  './useComposerAttachments': {
    useComposerAttachments: () => ({
      attachments: [],
      add: () => {},
      remove: () => {},
      error: null,
      reading: false,
      isReading: () => false,
    }),
  },
  './BotAttachments': { BotAttachments: () => null },
});

const i18n = createI18n('zh-CN');
const draft = { text: '还想补一句', quote: null, attachments: [] as const };

function markup(extra: { waitingForModel?: boolean; readOnly?: boolean; unavailable?: boolean; sendLocked?: boolean }) {
  return renderToStaticMarkup(createElement(BotComposer, {
    i18n,
    botName: 'Peer',
    draft,
    onDraftChange: () => {},
    ready: true,
    quote: '',
    onQuoteRemove: () => {},
    onSend: () => {},
    ...extra,
  }));
}

function tag(html: string, pattern: RegExp) {
  const match = html.match(pattern);
  assert.ok(match, html);
  return match[0];
}

test('read-only and unavailable history never render the model-wait status', () => {
  const readOnly = markup({ readOnly: true, waitingForModel: true });
  const textarea = tag(readOnly, /<textarea\b[^>]*>/);
  const send = tag(readOnly, /<button\b[^>]*type="submit"[^>]*>/);
  assert.doesNotMatch(readOnly, /等待模型就绪/);
  assert.match(textarea, /readOnly=""/);
  assert.match(textarea, /disabled=""/);
  assert.match(textarea, /此对话已保留为只读历史，可从上方打开承接对话或从右下角新开对话/);
  assert.match(send, /disabled=""/);

  const unavailable = markup({ unavailable: true, waitingForModel: true });
  assert.doesNotMatch(unavailable, /等待模型就绪/);
  assert.match(tag(unavailable, /<textarea\b[^>]*>/), /disabled=""/);
  assert.doesNotMatch(tag(unavailable, /<textarea\b[^>]*>/), /readOnly=""/);
  assert.match(tag(unavailable, /<button\b[^>]*type="submit"[^>]*>/), /disabled=""/);

  const waiting = markup({ waitingForModel: true });
  assert.match(waiting, /等待模型就绪/);
  assert.match(tag(waiting, /<button\b[^>]*type="submit"[^>]*>/), /disabled=""/);

  const open = markup({});
  assert.doesNotMatch(open, /等待模型就绪/);
  assert.doesNotMatch(tag(open, /<button\b[^>]*type="submit"[^>]*>/), /disabled/);
  assert.doesNotMatch(tag(open, /<textarea\b[^>]*>/), /disabled|readOnly/);

  const legacy = markup({ sendLocked: true, waitingForModel: true });
  const legacyInput = tag(legacy, /<textarea\b[^>]*>/);
  assert.doesNotMatch(legacyInput, /disabled|readOnly/);
  assert.doesNotMatch(legacy, /等待模型就绪/);
  assert.match(tag(legacy, /<button\b[^>]*type="submit"[^>]*>/), /disabled=""/);
});

test('composer runtime dropdown drops the global 200px floor and the read-only notice shares the composer column', () => {
  const runtime = readFileSync(new URL('../styles/conversation-runtime.css', import.meta.url), 'utf8');
  const conversation = readFileSync(new URL('../styles/bot-conversation.css', import.meta.url), 'utf8');
  const dropdown = readFileSync(new URL('../../app/components/dropdown.css', import.meta.url), 'utf8');
  const composer = readFileSync(new URL('./BotConversationComposer.tsx', import.meta.url), 'utf8');
  const rule = runtime.match(/\.bot-composer-runtime \.pa-dropdown\s*\{[^}]*\}/);
  assert.ok(rule, runtime);
  assert.match(rule[0], /min-width:\s*0\s*;/);
  assert.match(rule[0], /width:\s*auto\s*;/);
  assert.match(dropdown, /\.pa-dropdown\s*\{[^}]*min-width:\s*200px/);
  assert.match(conversation, /\.bot-convo > \.bot-thread-error\s*\{[^}]*align-self:\s*center;[^}]*width:\s*var\(--bot-column-width\)/);
  assert.match(composer, /className="bot-composer-runtime"[\s\S]*?<RuntimeEnginePicker/);
  const awaiting = composer.match(/const awaitingModel = (!historyLocked && \([\s\S]*?\));/);
  assert.ok(awaiting, composer);
  assert.doesNotMatch(awaiting[1], /\breadOnly\b|\bunavailable\b/);
  assert.match(composer, /waitingForModel=\{awaitingModel\}/);
  assert.match(composer, /const readOnly = handedOff/);
  assert.match(composer, /sendLocked=\{legacyReadonly\}/);
  assert.match(composer, /readOnly=\{readOnly\}/);
  assert.match(composer, /unavailable=\{unavailable\}/);
});
