export const BOT_GIT_REFRESH = 'peer:bot-git-refresh';

export function refreshBotGit(workspaceId: string) {
  window.dispatchEvent(new CustomEvent(BOT_GIT_REFRESH, { detail: workspaceId }));
}
