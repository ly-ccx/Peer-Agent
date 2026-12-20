export async function navigateToNotificationConversation(
  input: {
    conversationId: string;
    workspacePath: string;
  },
  navigation: {
    openChatPage: () => void;
    activateWorkspace: (workspacePath: string) => Promise<void>;
    refreshConversations: (workspacePath: string) => Promise<void>;
    selectConversation: (conversationId: string) => void;
  },
): Promise<void> {
  navigation.openChatPage();
  if (input.workspacePath) {
    await navigation.activateWorkspace(input.workspacePath);
    await navigation.refreshConversations(input.workspacePath);
  }
  navigation.selectConversation(input.conversationId);
}
