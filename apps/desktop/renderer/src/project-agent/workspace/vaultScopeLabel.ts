/** Approval cards can contain scope variants from a newer core. Only display recognized fields. */
export function vaultScopeLabel(scope: unknown, zh: boolean): string | undefined {
  if (typeof scope === 'string') {
    try {
      scope = JSON.parse(scope);
    } catch {
      return;
    }
  }
  if (!scope || typeof scope !== 'object' || !('kind' in scope)) return;
  if (scope.kind === 'page_id' && 'pageId' in scope && typeof scope.pageId === 'string')
    return (zh ? '页面' : 'Page') + ' · ' + scope.pageId;
  if (
    (scope.kind === 'exact_path' || scope.kind === 'subtree') &&
    'path' in scope &&
    typeof scope.path === 'string'
  ) {
    const label = scope.kind === 'subtree' ? (zh ? '子目录' : 'Subtree') : zh ? '路径' : 'Path';
    return label + ' · ' + scope.path;
  }
  const repository = 'repository' in scope && scope.repository;
  if (
    !repository ||
    typeof repository !== 'object' ||
    !('path' in repository) ||
    typeof repository.path !== 'string'
  )
    return;
  if (scope.kind === 'repo_identity') return (zh ? '仓库' : 'Repository') + ' · ' + repository.path;
  if (
    scope.kind === 'structured_command' &&
    'command' in scope &&
    scope.command === 'git_query' &&
    'argumentPrefix' in scope &&
    Array.isArray(scope.argumentPrefix) &&
    scope.argumentPrefix.every((arg) => typeof arg === 'string')
  )
    return [repository.path, scope.command, ...scope.argumentPrefix].join(' · ');
}
