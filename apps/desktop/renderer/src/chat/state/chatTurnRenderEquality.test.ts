import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import type { ChatMsg } from './types.ts';
import { groupMessagesIntoTurns } from './chatTurns.ts';
import {
  areChatTurnRenderPropsEqual,
  type ChatTurnRenderIdentity,
} from './chatTurnRenderEquality.ts';

const callback = () => undefined;
const runtime = {};

function message(id: string, role: ChatMsg['role']): ChatMsg {
  return { id, role, content: id };
}

function identity(turn: ChatTurnRenderIdentity['turn']): ChatTurnRenderIdentity {
  return {
    conversationId: 'conversation-1',
    turn,
    isLive: false,
    streamStartedAt: null,
    isZh: true,
    i18n: runtime,
    onMessageAction: callback,
    onBeginEdit: callback,
    onRegenerate: callback,
    onPreviewImage: callback,
    turnIndex: 0,
    onMeasure: callback,
    readOnly: false,
    highlightedMessageId: null,
  };
}

describe('chat turn render equality', () => {
  it('keeps a settled turn isolated when the parent renders with a new wrapper object', () => {
    const [turn] = groupMessagesIntoTurns([
      message('user', 'user'),
      message('assistant', 'assistant'),
    ]);
    assert.ok(turn);

    assert.equal(
      areChatTurnRenderPropsEqual(identity(turn), identity({ ...turn })),
      true,
    );
  });

  it('rerenders the active turn when its streaming message reference changes', () => {
    const [turn] = groupMessagesIntoTurns([
      message('user', 'user'),
      message('assistant', 'assistant'),
    ]);
    assert.ok(turn);
    const changed = {
      ...turn,
      messages: [
        turn.messages[0]!,
        { ...turn.messages[1]!, msg: { ...turn.messages[1]!.msg, content: 'delta' } },
      ],
    };

    assert.equal(areChatTurnRenderPropsEqual(identity(turn), identity(changed)), false);
  });

  it('rerenders when a behavior-bearing callback changes', () => {
    const [turn] = groupMessagesIntoTurns([message('user', 'user')]);
    assert.ok(turn);
    const previous = identity(turn);
    const next = { ...identity(turn), onMessageAction: () => undefined };

    assert.equal(areChatTurnRenderPropsEqual(previous, next), false);
  });

  it('rerenders when read-only viewing or the highlighted task message changes', () => {
    const [turn] = groupMessagesIntoTurns([message('user', 'user')]);
    assert.ok(turn);
    const previous = identity(turn);

    assert.equal(
      areChatTurnRenderPropsEqual(previous, { ...previous, readOnly: true }),
      false,
    );
    assert.equal(
      areChatTurnRenderPropsEqual(previous, { ...previous, highlightedMessageId: 'user' }),
      false,
    );
  });

  it('rerenders when transcriptContext changes and stays stable when structurally equal', () => {
    const [turn] = groupMessagesIntoTurns([message('user', 'user')]);
    assert.ok(turn);
    const base = identity(turn);
    const subtask = {
      ...base,
      transcriptContext: {
        kind: 'subtask' as const,
        leadBotName: 'Bot',
        workerLabel: 'Sub-agent · opus',
      },
    };

    assert.equal(areChatTurnRenderPropsEqual(base, subtask), false);
    assert.equal(
      areChatTurnRenderPropsEqual(subtask, {
        ...subtask,
        transcriptContext: { ...subtask.transcriptContext },
      }),
      true,
    );
    assert.equal(
      areChatTurnRenderPropsEqual(subtask, {
        ...subtask,
        transcriptContext: { ...subtask.transcriptContext, workerLabel: 'Sub-agent' },
      }),
      false,
    );
  });
});
