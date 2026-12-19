import assert from 'node:assert/strict';
import test from 'node:test';
import { openCraftFixture } from './craft-electron-fixture.mjs';

const fixture = `
import React, { useState } from 'react';
import { createRoot } from 'react-dom/client';
import { createI18n } from '@peer-agent/i18n';
import { generateAvatar } from '@peer-agent/protocol';
import { BotMessageList } from './renderer/src/project-agent/conversation/BotMessageList.tsx';
import { normalizeBotMessage } from './renderer/src/project-agent/state/botConversationState.ts';
import { indexBotWork } from './renderer/src/project-agent/state/botWorkState.ts';
import './renderer/src/styles.css';
import './renderer/src/project-agent/styles/bot-conversation.css';
import './renderer/src/project-agent/styles/bot-reply-presence.css';

const query = new URLSearchParams(location.search);
document.documentElement.dataset.theme = query.get('theme') || 'light';
const variant = query.get('view');
const workspaceId = 'scroll-fixture';
const i18n = createI18n('en');
const noop = () => {};
const message = (raw) => ({ type: 'message', message: normalizeBotMessage(raw) });
const rows = variant === 'long' ? Array.from({ length: 75 }, (_, i) =>
  message({ id: 'input-' + i, kind: 'user_input', role: 'user', content: 'Conversation history entry ' + i }))
  : [message({ id: 'fallback', kind: 'system_card', role: 'assistant',
      cards: [{ cardId: 'fallback', kind: 'agent_unavailable' }] })];
function Fixture() {
  const [detached, setDetached] = useState(variant === 'detached');
  return <div className="bot-convo" style={{ display: 'flex', flexDirection: 'column', height: '100vh' }}>
    <BotMessageList workspaceId={workspaceId} workIndex={indexBotWork([], true)}
      avatar={generateAvatar(workspaceId)} label="Peer" avatarMood="idle" rows={rows} ready
      locateMessage={async () => false} highlightedId={null} i18n={i18n}
      onJump={noop} onRetry={noop} onLocateSession={noop}
      detached={detached} onFollowLatest={() => setDetached(false)} />
  </div>;
}
createRoot(document.getElementById('root')).render(<Fixture />);
`;

test('Bot history only offers a reachable latest position in both hidden Electron themes', { timeout: 120_000 }, async t => {
  const oldVisibility = process.env.PEER_ELECTRON_SHOW_WINDOW;
  process.env.PEER_ELECTRON_SHOW_WINDOW = '0';
  t.after(() => {
    if (oldVisibility === undefined) delete process.env.PEER_ELECTRON_SHOW_WINDOW;
    else process.env.PEER_ELECTRON_SHOW_WINDOW = oldVisibility;
  });
  const { app, page, open } = await openCraftFixture(t, fixture, () => {}, { width: 900, height: 520 });
  const thread = page.locator('.bot-thread');
  const latest = page.locator('.bot-thread-latest');
  const isAtBottom = () => {
    const node = document.querySelector('.bot-thread');
    return Boolean(node?.clientHeight) && node.scrollHeight - node.clientHeight - node.scrollTop <= 2;
  };

  for (const theme of ['light', 'dark']) {
    await open('short', theme, 'en');
    await thread.waitFor();
    await page.locator('[data-card-id="fallback"]').waitFor();
    await page.waitForFunction(isAtBottom);
    assert.equal(await thread.locator('[data-conversation-row]').count(), 1);
    await thread.evaluate(node => {
      node.dispatchEvent(new WheelEvent('wheel', { deltaY: -800, bubbles: true }));
      node.dispatchEvent(new TouchEvent('touchstart', { bubbles: true }));
    });
    await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
    assert.equal(await latest.count(), 0, theme + ' short history');

    await open('long', theme, 'en');
    await thread.waitFor();
    await page.waitForFunction(() => {
      const node = document.querySelector('.bot-thread');
      return node?.scrollTop > node?.clientHeight && node.scrollHeight - node.clientHeight - node.scrollTop <= 2;
    });
    await thread.evaluate(node => {
      node.dispatchEvent(new WheelEvent('wheel', { deltaY: -1200, bubbles: true }));
      node.scrollTop = 0;
    });
    await latest.waitFor();
    assert.ok(await thread.evaluate(node => node.scrollHeight - node.clientHeight - node.scrollTop > node.clientHeight));
    await latest.evaluate(button => button.click());
    await latest.waitFor({ state: 'detached' });
    await page.waitForFunction(isAtBottom);

    await open('detached', theme, 'en');
    await latest.waitFor();
    await page.waitForFunction(isAtBottom);
    await latest.evaluate(button => button.click());
    await latest.waitFor({ state: 'detached' });
    assert.deepEqual(await app.evaluate(({ BrowserWindow }) => {
      const win = BrowserWindow.getAllWindows()[0];
      return { windowVisible: win.isVisible(), windowFocused: win.isFocused() };
    }), { windowVisible: false, windowFocused: false }, theme);
  }
});
