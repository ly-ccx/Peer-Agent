// Run only in the hidden host. No global keystrokes, IME switching or AX permissions.
import { once } from 'node:events';
import { setTimeout as wait } from 'node:timers/promises';
import assert from 'node:assert/strict';
import { isolated } from './isolate.mjs';
import { seed } from './seed.mjs';
import { app } from './companion.mjs';
import { save } from './s3-hosts.mjs';
const { CORE, F } = process.env;
const cases = {
  pinyin: [
    ['preedit ni'],
    ['preedit nihao'],
    ['enter', 'nihao'],
    ['replace 你好世界'],
    ['shift', '你好世界\n'],
  ],
  japanese: [['preedit にほんご'], ['preedit 日本語'], ['enter', '日本語']],
  hangul: [
    ['preedit ㅎ'],
    ['preedit 하'],
    ['preedit 한'],
    ['preedit 한글'],
    ['insert 한글'],
  ],
  emoji: [
    ['insert 🐱'],
    ['insert 👨‍👩‍👧‍👦', '🐱👨‍👩‍👧‍👦'],
    ['erase', '🐱'],
    ['erase', ''],
    ['insert 🐱👨‍👩‍👧‍👦'],
  ],
};
const matrix = {};
for (const [language, steps] of Object.entries(cases))
  await isolated(async (box) => {
    await seed(box, CORE);
    await app(box, async (ui) => {
      const submits = () =>
        ui.events.filter((e) => e.rpc === 'project.bot.submitInput');
      const trace = [];
      for (const [cmd, text = cmd.slice(cmd.indexOf(' ') + 1)] of steps) {
        const key = await ui.until((e) => e.ime === cmd, cmd);
        await wait(110);
        const state = await ui.until((e) => e.ime === 'inspect', 'inspect');
        assert.equal(state.marked, cmd.startsWith('preedit '));
        assert.equal(state.text, text);
        assert.equal(state.utf16, text.length);
        assert.equal(state.cursor, text.length);
        assert.equal(submits().length, 0);
        trace.push({ cmd: key.ime, ...state, submits: 0 });
      }
      const draft = await ui.until(
        (e) => e.draft !== undefined,
        'inspect-editor',
      );
      assert.equal(draft.draft, trace.at(-1).text);
      assert(!draft.marked);
      const result = await ui.until(
        (e) => e.rpc === 'project.bot.submitInput',
        'enter',
      );
      assert(result.ok);
      await ui.until((e) => e.history === 2);
      assert.equal(submits().length, 1);
      assert.equal(box.posts(), 1);
      matrix[language] = {
        trace,
        draft,
        submits: 1,
        ready: ui.events.find((e) => e.ready),
      };
    });
  });
save('ime-matrix', { matrix });
const screens = {},
  keys = {};
await isolated(async (box) => {
  await seed(box, CORE);
  await app(box, async (ui) => {
    async function audit(cmd) {
      if (cmd) ui.send(cmd);
      await wait(130);
      const row = await ui.until((e) => e.accessibility, 'audit');
      assert(!row.windowVisible && !row.windowFocused && row.webViews === 0);
      return row.accessibility.filter((e) => e.element);
    }
    async function screen(name, labels, cmd) {
      const nodes = await audit(cmd);
      for (const label of labels)
        assert(
          nodes.some((e) => e.label === label && e.role),
          name + ' ' + label + ' ' + JSON.stringify(nodes),
        );
      screens[name] = nodes;
    }
    async function cycle(name, first, initial) {
      const focus = async (cmd) =>
        (await audit(cmd)).find((e) => e.focused)?.label;
      const sequence = [await focus(initial)];
      assert.equal(sequence[0], first);
      for (let i = 0; i < 60; i++) {
        const label = await focus('tab');
        assert(label);
        sequence.push(label);
        if (label === first) break;
      }
      assert.equal(sequence.at(-1), first);
      const reverse = [first];
      for (let i = 1; i < sequence.length; i++)
        reverse.push(await focus('backtab'));
      assert.deepEqual(reverse, [...sequence].reverse());
      keys[name] = { sequence, reverse };
    }
    const chat = [
      'Peer Desktop',
      '设计手册',
      '给 Peer 发消息',
      '发送',
      '添加附件',
      '选择执行引擎、模型与思考强度',
      '工作现场',
      '额度',
      '设置',
    ];
    await screen('chat', chat);
    await cycle('chat', '给 Peer 发消息', 'focus-editor');
    assert(chat.every((s) => keys.chat.sequence.includes(s)));
    await screen(
      'usage',
      ['额度与用量', '用量总览', '每日活动', '订阅日志', '重试', '关闭'],
      'usage',
    );
    await cycle('usage', '用量总览');
    assert.equal(keys.usage.sequence.length, 6);
    await ui.shot('s3-paper-focus');
    ui.send('theme');
    await ui.shot('s3-obsidian-focus');
    ui.send('theme');
    await wait(180);
    keys.esc = (await audit('esc')).find((e) => e.focused)?.label;
    assert.equal(keys.esc, '额度');
    await screen(
      'settings',
      ['按引擎来源筛选', '全部', '内置', '外部'],
      'settings',
    );
    await screen('work', ['工作现场'], 'panel');
    ui.send('panel');
    await wait(250);
    await ui.until((e) => e.stream > 10, 'chat');
    await screen('stream', ['停止']);
    await ui.until((e) => e.history === 2);
    await wait(500);
    await ui.shot('s3-paper-companion-beta');
    ui.send('theme');
    await ui.shot('s3-obsidian-companion-beta');
  });
});
await isolated(async (box) => {
  await seed(box, CORE, async () => {});
  const fixture = box.launch(F, ['dirty']);
  fixture.stdout.resume();
  assert.deepEqual(await once(fixture, 'exit'), [0, null]);
  await app(box, async (ui) => {
    await ui.until((e) => e.handoff);
    await ui.until((e) => e.approval, 'review');
    await wait(300);
    const audit = await ui.until((e) => e.accessibility, 'audit');
    const actions = audit.accessibility.filter(
      (e) => e.role === 'AXButton' && e.element,
    );
    for (const name of ['拒绝', '允许一次', '查看任务', '合回基线分支'])
      assert(
        actions.some((e) => e.label === name),
        JSON.stringify(actions),
      );
    screens.approvalAndHandoff = actions;
    await ui.until((e) => e.rpc === 'project.bot.decideApproval', 'reject');
    await ui.until((e) => e.history === 2);
  });
});
save('a11y-audit', { screens, keys });
