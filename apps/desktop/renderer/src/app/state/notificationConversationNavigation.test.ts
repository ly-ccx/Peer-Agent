import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import { navigateToNotificationConversation } from './notificationConversationNavigation.ts';

describe('navigateToNotificationConversation', () => {
  it('opens chat before switching workspace and selecting the conversation', async () => {
    const calls: string[] = [];

    await navigateToNotificationConversation(
      { conversationId: 'conversation-1', workspacePath: '/workspace/a' },
      {
        openChatPage: () => { calls.push('open-chat'); },
        activateWorkspace: async (workspacePath) => { calls.push(`activate:${workspacePath}`); },
        refreshConversations: async (workspacePath) => { calls.push(`refresh:${workspacePath}`); },
        selectConversation: (conversationId) => { calls.push(`select:${conversationId}`); },
      },
    );

    assert.deepEqual(calls, [
      'open-chat',
      'activate:/workspace/a',
      'refresh:/workspace/a',
      'select:conversation-1',
    ]);
  });
});
