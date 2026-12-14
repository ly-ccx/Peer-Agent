import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { describe, it } from 'node:test';
import { runInNewContext } from 'node:vm';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import ts from 'typescript';
import { createI18n } from '@peer-agent/i18n';
import { groupMessagesIntoTurns } from '../../state/chatTurns.ts';
import type { ChatMsg, ChatTranscriptContext } from '../../state/types.ts';

function loadChatTurn() {
  const exports: Record<string, React.ComponentType<Record<string, unknown>>> = {};
  const source = readFileSync(new URL('./ChatTurn.tsx', import.meta.url), 'utf8');
  const transpiled = ts.transpileModule(source, {
    compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX },
  }).outputText;
  return { exports, transpiled };
}

const react = await import('react');
const jsx = await import('react/jsx-runtime');
const { PeerIcon } = await (async () => {
  const iconMod: Record<string, unknown> = {};
  const iconSrc = readFileSync(new URL('../../../ui/icons/PeerIcon.tsx', import.meta.url), 'utf8');
  runInNewContext(
    ts.transpileModule(iconSrc, {
      compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX },
    }).outputText,
    {
      exports: iconMod,
      require(id: string) {
        if (id === 'react/jsx-runtime') return jsx;
        if (id === './LUCIDE-LICENSE?raw') return 'ISC';
        throw new Error(`Unexpected icon import: ${id}`);
      },
    },
  );
  return iconMod as { PeerIcon: React.ComponentType<{ name: string; size?: number; className?: string }> };
})();

const { exports: chatTurnExports, transpiled } = loadChatTurn();
const imports: Record<string, unknown> = {
  react,
  'react/jsx-runtime': jsx,
  '../../../app/state/visibleClock': { subscribeVisibleClock: () => () => {} },
  '../../../ui/icons': { PeerIcon },
  '../../state/format': await import('../../state/format.ts'),
  '../../state/chatTurnRenderEquality': await import('../../state/chatTurnRenderEquality.ts'),
  '../../state/subtaskMessageIdentity': await import('../../state/subtaskMessageIdentity.ts'),
  './AssistantContent': {
    AssistantContent: ({ content, segments }: { content: string; segments?: Array<{ type: string; tool?: string }> }) =>
      createElement(
        'div',
        { className: 'assistant-content-stub' },
        content || (segments?.map((s) => s.tool || s.type).join(',') ?? ''),
      ),
    CompactionSummaryCard: () => null,
  },
  '../../state/composerQuote': await import('../../state/composerQuote.ts'),
  './AttachmentStrip': { AttachmentStrip: () => null },
  './interactionContext': {
    InteractionAnsweredContext: react.createContext<string | null>(null),
  },
  './MessageActionBar': { MessageActionBar: () => null },
};
runInNewContext(transpiled, {
  exports: chatTurnExports,
  require(id: string) {
    assert.ok(Object.hasOwn(imports, id), `Missing mock import: ${id}`);
    return imports[id];
  },
});

const ChatTurn = chatTurnExports.ChatTurn!;

function renderMessages(
  messages: ChatMsg[],
  options: { readonly locale?: 'zh-CN' | 'en-US'; readonly transcriptContext?: ChatTranscriptContext } = {},
) {
  const locale = options.locale ?? 'zh-CN';
  const i18n = createI18n(locale);
  const turns = groupMessagesIntoTurns(messages);
  return turns
    .map((turn, turnIndex) =>
      renderToStaticMarkup(
        createElement(ChatTurn, {
          conversationId: 'conv-1',
          turn,
          isLive: false,
          streamStartedAt: null,
          isZh: locale === 'zh-CN',
          i18n,
          readOnly: Boolean(options.transcriptContext),
          turnIndex,
          transcriptContext: options.transcriptContext,
        }),
      ),
    )
    .join('');
}

describe('ChatTurn transcript rendering', () => {
  it('keeps standalone single chat labels unchanged (你 / Peer Agent and You / Peer Agent)', () => {
    const msgs: ChatMsg[] = [
      { id: 'u1', role: 'user', content: 'Hello' },
      { id: 'a1', role: 'assistant', content: 'Hi there' },
    ];
    const zh = renderMessages(msgs, { locale: 'zh-CN' });
    assert.match(zh, /class="chat-msg-role-label">你<\/span>/);
    assert.match(zh, /class="chat-msg-role-label">Peer Agent<\/span>/);
    assert.doesNotMatch(zh, /chat-msg-subtask-/);

    const en = renderMessages(msgs, { locale: 'en-US' });
    assert.match(en, /class="chat-msg-role-label">You<\/span>/);
    assert.match(en, /class="chat-msg-role-label">Peer Agent<\/span>/);
    assert.doesNotMatch(en, /chat-msg-subtask-/);
  });

  it('distinguishes dispatched task, guidance, user follow-up, and sub-agent reply in zh-CN', () => {
    const context: ChatTranscriptContext = {
      kind: 'subtask',
      leadBotName: '主助手',
      workerLabel: '子 Agent · gpt-6.3-astra',
      taskTitle: '修复登录跳转',
    };
    const markup = renderMessages(
      [
        {
          id: 'brief-session-1',
          role: 'user',
          senderRole: 'parent_bot',
          senderKind: 'task_brief',
          content: 'Delegated Task: 修复登录跳转\n\nObjective:\nCarry out the Matter goal.\n',
        },
        {
          id: 'a-tools',
          role: 'assistant',
          content: '',
          segments: [{ type: 'tool-call', tool: 'read_file', args: { path: 'src/auth.ts' }, result: 'ok' }],
        },
        {
          id: 'worker-input-1',
          role: 'user',
          senderRole: 'parent_bot',
          senderKind: 'parent_steer',
          content: '顺便检查刷新令牌分支。',
        },
        {
          id: 'worker-followup-1',
          role: 'user',
          senderRole: 'user',
          senderKind: 'user_followup',
          content: '请补充深色模式截图。',
        },
        {
          id: 'a-final',
          role: 'assistant',
          content: '已完成修复并通过全部单测。',
          segments: [{ type: 'text', content: '已完成修复并通过全部单测。' }],
        },
      ],
      { locale: 'zh-CN', transcriptContext: context },
    );

    assert.match(markup, /data-subtask-role="parent_brief"[^>]*chat-msg-subtask-dispatch/);
    assert.match(markup, /主助手 · 派发任务/);
    assert.match(markup, /chat-subtask-brief-title">修复登录跳转<\/div>/);
    assert.match(markup, /按当前事项规格执行并交付结果/);
    assert.doesNotMatch(markup, /Delegated Task:|Carry out the Matter goal\./);

    assert.match(markup, /data-subtask-role="parent_steer"[^>]*chat-msg-subtask-steer/);
    assert.match(markup, /主助手 · 补充指引/);

    assert.match(markup, /data-subtask-role="user_followup"[^>]*chat-msg-subtask-user/);
    assert.match(markup, /chat-msg-role-badge--user_followup[^>]*>.*<span>你<\/span>/);

    assert.match(markup, /data-subtask-role="subagent"[^>]*chat-msg-subtask-agent chat-msg-subtask-process/);
    assert.match(markup, /子 Agent · gpt-6\.3-astra/);
    assert.doesNotMatch(markup, />Peer Agent</);
  });

  it('renders localized English labels and collapsible toggle for long Delegated Task briefs', () => {
    const context: ChatTranscriptContext = {
      kind: 'subtask',
      leadBotName: 'Lead Bot',
      workerLabel: 'Sub-agent · Claude Opus 4.6',
    };
    const markup = renderMessages(
      [
        {
          id: 'message-legacy-1',
          role: 'user',
          content: [
            'Delegated Task: Ship role distinction',
            '',
            'Objective:',
            'Implement structured sender metadata and clear role headers across light and dark themes.',
            '',
            'Success Criteria:',
            '- [command] cargo test passes',
            '- [command] pnpm ui:check passes',
            '- [manual] Verified light and dark themes',
            '',
            'Turn budget: 10 turns.',
          ].join('\n'),
        },
        {
          id: 'a-1',
          role: 'assistant',
          content: 'All checks passed.',
        },
      ],
      { locale: 'en-US', transcriptContext: context },
    );

    assert.match(markup, /Lead Bot · Dispatched task/);
    assert.match(markup, /chat-subtask-brief-title">Ship role distinction<\/div>/);
    assert.match(markup, /Success criteria/);
    assert.match(markup, /chat-subtask-brief-toggle"[^>]*aria-expanded="false"[^>]*>.*Show full instructions/);
    assert.match(markup, /Sub-agent · Claude Opus 4\.6/);
    assert.doesNotMatch(markup, /Delegated Task:|>You<|>Peer Agent</);
  });
});
