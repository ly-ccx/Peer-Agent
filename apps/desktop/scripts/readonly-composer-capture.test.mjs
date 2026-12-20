import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import path from 'node:path';
import test from 'node:test';
import { openCraftFixture } from './craft-electron-fixture.mjs';

function installFixtureApi() {
  const off = () => () => {};
  const ok = () => Promise.resolve({});
  window.peerAgent = new Proxy({
    getShortcutStatus: async () => ({ bindings: {}, sendMessage: 'enter' }),
    getSettings: async () => ({}),
  }, {
    get(target, prop) {
      if (Object.prototype.hasOwnProperty.call(target, prop)) return target[prop];
      if (typeof prop === 'string' && prop.startsWith('on')) return off;
      return ok;
    },
  });
}

const fixture = `
import React from 'react';
import { createRoot } from 'react-dom/client';
import { createI18n } from '@peer-agent/i18n';
import { BotComposer } from './renderer/src/project-agent/conversation/BotComposer.tsx';
import { LockedConversationMenu } from './renderer/src/project-agent/conversation/ConversationRuntimeControls.tsx';
import './renderer/src/styles.css';
import './renderer/src/project-agent/styles/bot-list.css';
import './renderer/src/project-agent/styles/bot-conversation.css';
import './renderer/src/project-agent/styles/bot-model-controls.css';
import './renderer/src/project-agent/styles/conversation-runtime.css';
import './renderer/src/app/components/dropdown.css';

const params = new URLSearchParams(location.search);
document.documentElement.dataset.theme = params.get('theme') || 'light';
document.documentElement.lang = 'zh-CN';
const i18n = createI18n('zh-CN');
const thread = { conversationId: 'history-1', runtimeState: 'legacy_mixed_readonly', handoffDestinationId: 'carried-1' };
let sent = 0;
function Fixture() {
  return <div className="bot-shell">
    <main className="bot-main">
      <header className="bot-main-head"><strong>历史对话</strong></header>
      <div className="bot-main-thread">
        <div className="bot-convo">
          <div className="bot-thread">
            <div className="bot-thread-row"><p>这段对话已经交接，原文留在这里。</p></div>
          </div>
          <p className="bot-thread-error" role="status">此对话保留为只读历史</p>
          <BotComposer i18n={i18n} botName="Peer" ready waitingForModel readOnly
            draft={{ text: '', quote: null, attachments: [] }} quote=""
            onDraftChange={() => {}} onQuoteRemove={() => {}}
            onSend={() => { sent += 1; document.documentElement.dataset.sent = String(sent); }}
            modelControls={<div className="bot-model-toolbar"><div className="bot-composer-runtime">
              <LockedConversationMenu thread={thread} global zh onAction={() => {}} />
            </div></div>} />
        </div>
      </div>
    </main>
  </div>;
}
createRoot(document.getElementById('root')).render(<Fixture />);
`;

function measure() {
  const trigger = document.querySelector('.bot-locked-runtime .pa-dropdown-trigger');
  const send = document.querySelector('.bot-composer button[type="submit"]');
  const notice = document.querySelector('.bot-convo > .bot-thread-error');
  const composer = document.querySelector('.bot-composer');
  const dropdown = document.querySelector('.bot-composer-runtime .pa-dropdown');
  const textarea = document.querySelector('.bot-composer textarea');
  const triggerBox = trigger.getBoundingClientRect();
  const sendBox = send.getBoundingClientRect();
  const noticeBox = notice.getBoundingClientRect();
  const composerBox = composer.getBoundingClientRect();
  const dropdownBox = dropdown.getBoundingClientRect();
  return {
    gap: sendBox.left - triggerBox.right,
    dropdownSlack: dropdownBox.width - triggerBox.width,
    noticeDelta: Math.abs(noticeBox.left - composerBox.left),
    label: trigger.textContent,
    labelClipped: trigger.scrollWidth > trigger.clientWidth + 1,
    waiting: document.body.innerText.includes('等待模型就绪'),
    readOnly: textarea.readOnly,
    disabled: textarea.disabled,
    placeholder: textarea.getAttribute('placeholder'),
    sendDisabled: send.disabled,
    caret: getComputedStyle(textarea).caretColor,
    activeIsTextarea: document.activeElement === textarea,
    minWidth: getComputedStyle(dropdown).minWidth,
    sent: document.documentElement.dataset.sent ?? '0',
  };
}

test('hidden Electron captures the read-only composer in Paper and Obsidian', { timeout: 180_000 }, async t => {
  process.env.PEER_ELECTRON_SHOW_WINDOW = '0';
  const output = process.env.PEER_READONLY_COMPOSER_SHOTS;
  assert.ok(output, 'PEER_READONLY_COMPOSER_SHOTS is required');
  await mkdir(output, { recursive: true });
  const { app, page, open } = await openCraftFixture(t, fixture, installFixtureApi, { width: 1180, height: 780 });
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  const shots = [
    ['dark', '01-readonly-composer-obsidian.png', 'obsidian'],
    ['light', '02-readonly-composer-paper.png', 'paper'],
  ];
  const report = [];
  for (const [theme, file, name] of shots) {
    await open('composer', theme);
    await page.getByRole('button', { name: '历史对话 · 只读' }).waitFor();
    await page.getByText('此对话保留为只读历史', { exact: true }).waitFor();
    const windowState = await app.evaluate(({ BrowserWindow }) => {
      const win = BrowserWindow.getAllWindows()[0];
      return { visible: win.isVisible(), focused: win.isFocused() };
    });
    assert.deepEqual(windowState, { visible: false, focused: false });
    const metrics = await page.evaluate(measure);
    assert.equal(metrics.waiting, false, JSON.stringify(metrics));
    assert.equal(metrics.readOnly, true);
    assert.equal(metrics.disabled, true);
    assert.equal(metrics.sendDisabled, true);
    assert.equal(metrics.activeIsTextarea, false);
    assert.equal(metrics.labelClipped, false, JSON.stringify(metrics));
    assert.match(metrics.placeholder, /此对话已保留为只读历史/);
    assert.equal(metrics.minWidth, '0px', JSON.stringify(metrics));
    assert.ok(metrics.gap >= 0 && metrics.gap <= 12, JSON.stringify(metrics));
    assert.ok(metrics.dropdownSlack <= 2, JSON.stringify(metrics));
    assert.ok(metrics.noticeDelta <= 2, JSON.stringify(metrics));
    assert.equal(metrics.sent, '0');
    assert.equal(await page.locator('.bot-composer textarea').isEditable(), false);
    const target = path.join(output, file);
    await page.screenshot({ path: target, animations: 'disabled' });
    const submitted = await page.evaluate(() => {
      const form = document.querySelector('form.bot-composer');
      const button = form.querySelector('button[type="submit"]');
      button.disabled = false;
      form.requestSubmit(button);
      return document.documentElement.dataset.sent ?? '0';
    });
    assert.equal(submitted, '0');
    report.push({ name, theme, file: target, window: windowState, ...metrics });
  }
  assert.deepEqual(errors, []);
  const lines = [
    '# 只读历史对话底栏',
    '',
    '隐藏、无焦点 Electron 窗口（`visible=false`，`focused=false`）渲染生产组件 `BotComposer` 与 `LockedConversationMenu`，以及生产样式。',
    '',
  ];
  for (const row of report) {
    lines.push(
      `## ${row.name}`,
      '',
      `- 截图：\`${row.file}\``,
      `- 窗口：visible=${row.window.visible}，focused=${row.window.focused}`,
      `- 「历史对话 · 只读」右缘到发送按钮左缘：${row.gap.toFixed(2)}px（要求 <= 12）`,
      `- 下拉容器比触发器宽出：${row.dropdownSlack.toFixed(2)}px，min-width=${row.minWidth}`,
      `- 只读提示左缘与输入框左缘差值：${row.noticeDelta.toFixed(2)}px（要求 <= 2）`,
      `- 页面含「等待模型就绪」：${row.waiting}`,
      `- textarea readOnly=${row.readOnly} disabled=${row.disabled}，发送按钮 disabled=${row.sendDisabled}，提交次数=${row.sent}`,
      `- 占位：${row.placeholder}`,
      '',
    );
  }
  lines.push('量化断言已在采集时执行并通过。');
  await writeFile(path.join(output, 'evidence.md'), lines.join('\n') + '\n');
});
