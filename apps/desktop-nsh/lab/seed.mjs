import { once } from 'node:events';
import { createInterface } from 'node:readline';
import assert from 'node:assert/strict';

import { setTimeout as wait } from 'node:timers/promises';
export async function seed(
  { launch, root },
  binary,
  prepare,
  populated = false,
) {
  const child = launch(binary, ['core', '--stdio']);
  const done = once(child, 'exit');
  const lines = createInterface({ input: child.stdout })[
    Symbol.asyncIterator
  ]();
  let id = 0;
  async function call(method, params = {}) {
    child.stdin.write(
      JSON.stringify({ jsonrpc: '2.0', id: ++id, method, params }) + '\n',
    );
    for (;;) {
      const frame = JSON.parse((await lines.next()).value);
      if (frame.id !== id) continue;
      assert.ok(
        frame.result &&
          (frame.result.ok !== false || frame.result.handled === true),
        JSON.stringify(frame),
      );
      return frame.result;
    }
  }
  try {
    await call('core.initialize', {
      protocolVersion: 1,
      client: { name: 'nsh-seed', version: '1' },
    });
    await call('project.bot.ensureGlobal');
    const profiles = [];
    for (const [path, name] of [
      ['garden', '设计手册'],
      ['studio', 'Peer Desktop'],
    ]) {
      const { profile } = await call('project.bot.create', {
        path: root + '/' + path,
        name,
        startFamiliarize: false,
      });
      profiles.push(profile);
    }
    await call('project.bot.hostConfigure', { enabled: true });
    for (const { workspaceId, agentConversationId } of profiles) {
      const { policy } = await call('project.access.read', { workspaceId });
      await call('project.access.update', {
        workspaceId,
        accessLevel: 'ask_before_local',
        expectedRevision: policy.revision,
      });
      await call('project.conversation.setRuntime', {
        workspaceId,
        conversationId: agentConversationId,
        runtimeBinding: {
          kind: 'peer',
          instanceId: 'peer-builtin',
          model: 'local-demo',
          effort: 'high',
        },
      });
    }
    if (prepare) return await prepare(call, profiles[1], profiles);
    if (populated) await historyTurns(call, profiles);
    for (const [title, goal, doneMeans] of [
      [
        '原生对话体验',
        '验证本机流式回复和审批。',
        '从发送到收到第一段文字，全程保持输入框可用。',
      ],
      [
        '双主题验收',
        '检查浅色与深色主题下的对比度。',
        '在同一窗口切换主题，保留当前会话和草稿。',
      ],
    ])
      await call('project.matter.create', {
        workspaceId: profiles[1].workspaceId,
        operationId: crypto.randomUUID(),
        brief: { title, goal, doneMeans },
      });
    return profiles;
  } finally {
    if (child.exitCode === null) await call('core.shutdown');
    child.stdin.end();
    assert.equal((await done)[0], 0);
  }
}

export async function historyTurns(call, profiles) {
  for (const p of profiles) {
    const scope = {
      workspaceId: p.workspaceId,
      conversationId: p.agentConversationId,
    };
    for (let i = 1; i <= 13; i++) {
      const inputId = crypto.randomUUID();
      await call('project.bot.submitInput', {
        ...scope,
        inputId,
        surface: 'desktop',
        text: '历史验收第 ' + i + ' 轮，请检查索引更新。',
      });
      let complete = false;
      for (let n = 0; n < 250; n++) {
        await wait(30);
        const page = await call('project.bot.readConversation', {
          ...scope,
          latest: true,
          limit: 3,
        });
        if (
          page.messages.some(
            (m) =>
              m.replyTo?.includes('input-' + inputId) &&
              m.kind === 'agent_reply',
          )
        ) {
          complete = true;
          break;
        }
      }
      assert(complete);
    }
  }
}
