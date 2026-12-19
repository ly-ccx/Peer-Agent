import assert from 'node:assert/strict';
import test from 'node:test';
import { createProjectInputRecovery } from './projectInputRecovery.ts';
import { applyOptimistic, normalizeBotMessage, type BotChatMessage } from './botConversationState.ts';
import type { BotReplyRow } from './botReplyContinuity.ts';
import {
  formatReplyPreviewText,
  indexBotReplyThreads,
  replyThreadForMessage,
  replyThreadForRow,
  resolveReplyThreadOrigin,
} from './replyThreadState.ts';

function msg(
  id: string,
  kind: 'agent_reply' | 'user_input' | 'agent_turn' | 'system_card',
  content: string,
  extra: Partial<BotChatMessage> & Record<string, unknown> = {},
): BotChatMessage {
  const base = normalizeBotMessage({
    id,
    kind,
    role: kind === 'user_input' ? 'user' : 'assistant',
    content,
    createdAt: '2026-12-14T01:20:00.000Z',
    ...extra,
  })!;
  return {
    ...base,
    ...(extra.pending ? { pending: extra.pending } : {}),
    ...(extra.images ? { images: extra.images } : {}),
    ...(extra.attachments ? { attachments: extra.attachments } : {}),
    ...(extra.taskRefs ? { taskRefs: extra.taskRefs } : {}),
    ...(extra.resourceFeedback ? { resourceFeedback: extra.resourceFeedback } : {}),
  };
}

test('returns empty index when bot messages have zero quote replies', () => {
  const bot1 = msg('bot-1', 'agent_reply', '方案已经准备好了');
  const user1 = msg('user-1', 'user_input', '普通回复没有引用');
  const index = indexBotReplyThreads([bot1, user1]);
  assert.equal(index.byTargetId.size, 0);
  assert.equal(replyThreadForMessage(index, 'bot-1'), undefined);
  assert.equal(resolveReplyThreadOrigin(index, 'bot-1')?.id, 'bot-1');
});

test('indexes multiple chronological quote replies and pairs bot follow-ups by id, inputId, and input-prefix', () => {
  const bot1 = msg('bot-1', 'agent_reply', '建议一并修复三处硬伤', { createdAt: '2026-12-14T01:20:00.000Z' });
  const user1 = msg('msg-u1', 'user_input', '三处一起修', {
    inputId: 'inp-1',
    quoteRefs: ['bot-1', '建议一并修复三处硬伤'],
    createdAt: '2026-12-14T01:21:00.000Z',
  });
  const follow1a = msg('bot-f1a', 'agent_reply', '已派单启动 Matter #25', {
    replyTo: ['inp-1'],
    createdAt: '2026-12-14T01:21:20.000Z',
  });
  const quietFollow = msg('bot-quiet', 'agent_reply', 'NO_REPLY', {
    replyTo: ['input-inp-1'],
    createdAt: '2026-12-14T01:21:30.000Z',
  });
  const user2 = msg('msg-u2', 'user_input', '历史那 27 个终态目录能清多少空间？', {
    inputId: 'inp-2',
    quoteRefs: ['bot-1', '终态后没有自动回收'],
    createdAt: '2026-12-14T01:23:00.000Z',
  });
  const follow2 = msg('bot-f2', 'agent_reply', '预计可回收 78GB+', {
    replyTo: ['input-inp-2'],
    createdAt: '2026-12-14T01:23:10.000Z',
  });
  const follow2b = msg('bot-f2b', 'agent_reply', '已补充进验收清单', {
    replyTo: ['msg-u2'],
    createdAt: '2026-12-14T01:23:20.000Z',
  });

  const index = indexBotReplyThreads([bot1, user1, follow1a, quietFollow, user2, follow2, follow2b]);
  const summary = replyThreadForMessage(index, 'bot-1');
  assert.ok(summary);
  assert.equal(summary.targetMessageId, 'bot-1');
  assert.equal(summary.targetMessage.id, 'bot-1');
  assert.equal(summary.count, 2);
  assert.equal(summary.latestReply.id, 'msg-u2');
  assert.deepEqual(summary.entries.map((entry) => entry.userMessage.id), ['msg-u1', 'msg-u2']);
  assert.equal(summary.entries[0]!.quoteExcerpt, '建议一并修复三处硬伤');
  assert.deepEqual(summary.entries[0]!.botFollowups.map((item) => item.id), ['bot-f1a']);
  assert.equal(summary.entries[1]!.quoteExcerpt, '终态后没有自动回收');
  assert.deepEqual(summary.entries[1]!.botFollowups.map((item) => item.id), ['bot-f2', 'bot-f2b']);
});

test('resolves BotReplyRow aliases, segment message IDs, and canonical row.message ID', () => {
  const turn = msg('turn-1', 'agent_turn', '');
  const reply = msg('reply-canonical', 'agent_reply', '最终结论', { turnId: 'turn-1' });
  const row: BotReplyRow = {
    type: 'reply',
    id: 'row-reply-1',
    replyTo: ['u0'],
    aliases: ['turn-1', 'legacy-alias', 'reply-canonical'],
    messages: [turn, reply],
    paragraphs: [{ id: 'turn-1:conclusion', text: '最终结论' }],
    message: reply,
  };
  const quoteByAlias = msg('u-alias', 'user_input', '按别名引用', { quoteRefs: ['legacy-alias', '片段摘录'] });
  const quoteByTurn = msg('u-turn', 'user_input', '按 turnId 引用', { quoteRefs: ['turn-1'] });
  const quoteByCanonical = msg('u-canon', 'user_input', '按规范 ID 引用', { quoteRefs: ['reply-canonical', '最终结论'] });

  const index = indexBotReplyThreads([turn, reply, quoteByAlias, quoteByTurn, quoteByCanonical], [row]);

  const byRow = replyThreadForRow(index, row);
  assert.ok(byRow);
  assert.equal(byRow.targetMessageId, 'reply-canonical');
  assert.equal(byRow.count, 3);
  assert.deepEqual(byRow.entries.map((entry) => entry.userMessage.id), ['u-alias', 'u-turn', 'u-canon']);
  assert.equal(byRow.entries[1]!.quoteExcerpt, '');
  assert.equal(replyThreadForMessage(index, 'legacy-alias')?.targetMessageId, 'reply-canonical');
  assert.equal(replyThreadForMessage(index, 'turn-1')?.targetMessageId, 'reply-canonical');
  assert.equal(replyThreadForMessage(index, 'row-reply-1')?.targetMessageId, 'reply-canonical');
});

test('includes optimistic/pending inputs and filters failed, rejected, or invalid quote records', () => {
  const bot1 = msg('bot-1', 'agent_reply', '确认一下范围');
  const sending = msg('input-opt-1', 'user_input', '正在发送中的引用', {
    inputId: 'opt-1',
    quoteRefs: ['bot-1', '确认一下范围'],
    pending: 'sending',
  });
  const received = msg('input-opt-2', 'user_input', '已收到的引用', {
    inputId: 'opt-2',
    quoteRefs: ['bot-1', '确认一下范围'],
    pending: 'received',
  });
  const unknown = msg('input-opt-3', 'user_input', '待确认的引用', {
    inputId: 'opt-3',
    quoteRefs: ['bot-1', '确认一下范围'],
    pending: 'unknown',
  });
  const failed = msg('input-bad-1', 'user_input', '失败记录', {
    inputId: 'bad-1',
    quoteRefs: ['bot-1', '确认一下范围'],
    pending: 'failed',
  });
  const rejected = msg('input-bad-2', 'user_input', '被拒记录', {
    inputId: 'bad-2',
    quoteRefs: ['bot-1', '确认一下范围'],
    pending: 'rejected',
  });
  const emptyRef = msg('u-empty', 'user_input', '空引用', { quoteRefs: ['   '] });
  const missingTarget = msg('u-missing', 'user_input', '目标不在窗口', { quoteRefs: ['unloaded-bot'] });

  const index = indexBotReplyThreads([bot1, sending, received, unknown, failed, rejected, emptyRef, missingTarget]);
  const summary = replyThreadForMessage(index, 'bot-1');
  assert.ok(summary);
  assert.equal(summary.count, 3);
  assert.deepEqual(summary.entries.map((entry) => entry.userMessage.id), ['input-opt-1', 'input-opt-2', 'input-opt-3']);
  assert.equal(summary.latestReply.id, 'input-opt-3');
});

test('strips pure quiet NO_REPLY follow-ups (including markdown wrapped) and preserves turn-anchored follow-ups', () => {
  const bot1 = msg('bot-1', 'agent_reply', '等待指令');
  const user1 = msg('u-1', 'user_input', '继续执行', { inputId: 'in-1', quoteRefs: ['bot-1', '等待指令'] });
  const quietWrapped = msg('bot-q1', 'agent_reply', '`NO_REPLY`', { replyTo: ['u-1'] });
  const turn = msg('turn-2', 'agent_turn', '', { replyTo: ['input-in-1'] });
  const turnAnchoredFollow = msg('bot-f2', 'agent_reply', '收到，已开始推进', { turnId: 'turn-2', replyTo: [] });

  const index = indexBotReplyThreads([bot1, user1, quietWrapped, turn, turnAnchoredFollow]);
  const summary = replyThreadForMessage(index, 'bot-1');
  assert.ok(summary);
  assert.equal(summary.entries.length, 1);
  assert.deepEqual(summary.entries[0]!.botFollowups.map((item) => item.id), ['bot-f2']);
});

test('replyThreadForRow handles message rows, separator rows, activity rows, and missing index safely', () => {
  const bot1 = msg('bot-1', 'agent_reply', '原消息');
  const user1 = msg('u-1', 'user_input', '同意', { quoteRefs: ['bot-1', '原消息'] });
  const index = indexBotReplyThreads([bot1, user1]);

  assert.equal(replyThreadForRow(index, { type: 'message', message: bot1 })?.count, 1);
  assert.equal(replyThreadForRow(index, { type: 'message', message: user1 }), undefined);
  assert.equal(
    replyThreadForRow(index, { type: 'separator', id: 'sep-1', at: '2026-12-14T01:20:00.000Z', proactive: false, label: '' }),
    undefined,
  );
  assert.equal(replyThreadForRow(null, { type: 'message', message: bot1 }), undefined);
  assert.equal(replyThreadForMessage(undefined, 'bot-1'), undefined);
});

test('formatReplyPreviewText normalizes whitespace and falls back cleanly for image or attachment only replies', () => {
  const labels = { image: '[图片]', attachment: '[附件]' };
  assert.equal(formatReplyPreviewText(msg('u1', 'user_input', '  第一行\n  第二行  '), labels), '第一行 第二行');
  assert.equal(
    formatReplyPreviewText(
      msg('u2', 'user_input', '', { images: [{ id: 'img-1', name: 'shot.png', dataUrl: 'data:image/png;base64,AA==' }] }),
      labels,
    ),
    '[图片]',
  );
  assert.equal(
    formatReplyPreviewText(
      msg('u3', 'user_input', '', {
        attachments: [{ id: 'a1', name: 'spec.md', mimeType: 'text/markdown', size: 120, kind: 'text' }],
      }),
      labels,
    ),
    '[附件]',
  );
  assert.equal(formatReplyPreviewText(msg('u4', 'user_input', '   '), labels), '');
});

test('sendQuotedReply via createProjectInputRecovery(useDraft: false) preserves main composer draft and updates reply thread index immediately', async () => {
  const submitted: Array<Record<string, unknown>> = [];
  let revision = 1;
  const session = createProjectInputRecovery({
    workspaceId: 'ws-1',
    surface: 'desktop',
    createId: () => 'quote-input-1',
    now: () => '2026-12-14T01:30:00.000Z',
    port: {
      read: async () => ({
        ok: true,
        snapshot: {
          revision,
          draft: { text: '主输入框未发送草稿', quote: { messageId: 'other-bot', text: '另一条引用' }, attachments: [] },
          pending: [],
        },
      }),
      write: async () => ({ ok: true, revision: ++revision }),
      submit: async (request) => {
        submitted.push(request as unknown as Record<string, unknown>);
        return {
          ok: true,
          input: {
            inputId: request.inputId,
            workspaceId: request.workspaceId,
            text: request.text,
            createdAt: request.createdAt,
            surface: request.surface,
            anchorRefs: [],
            quoteRefs: request.quoteRefs,
            attachmentRefs: [],
            attachments: [],
          },
        };
      },
    },
  });

  await session.load();
  const bot1 = msg('bot-1', 'agent_reply', '建议一并修复三处硬伤');
  const result = await session.send({
    text: '同意，顺便清理 target/',
    quoteRefs: ['bot-1', '建议一并修复三处硬伤'],
    useDraft: false,
  });

  assert.equal(result.ok, true);
  assert.equal(submitted.length, 1);
  assert.deepEqual(submitted[0]!.quoteRefs, ['bot-1', '建议一并修复三处硬伤']);
  assert.equal(submitted[0]!.text, '同意，顺便清理 target/');

  // Main composer draft must remain 100% intact
  const snapshot = session.getSnapshot();
  assert.equal(snapshot.draft.text, '主输入框未发送草稿');
  assert.deepEqual(snapshot.draft.quote, { messageId: 'other-bot', text: '另一条引用' });

  // Optimistic received item projects directly into the reverse reply-thread index
  const pending = snapshot.received.map((item) => ({ ...item, state: 'received' as const }));
  const optimisticMessages = applyOptimistic([bot1], pending);
  const summary = replyThreadForMessage(indexBotReplyThreads(optimisticMessages), 'bot-1');
  assert.ok(summary);
  assert.equal(summary.count, 1);
  assert.equal(summary.latestReply.content, '同意，顺便清理 target/');
});
