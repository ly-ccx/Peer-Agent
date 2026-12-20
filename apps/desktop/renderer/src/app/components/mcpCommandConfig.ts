/** A single local server can be pasted as a command configuration or a named mcpServers entry. */
export function readMcpCommandConfig(text: string) {
  const root = JSON.parse(text);
  const entries = root?.mcpServers && Object.entries(root.mcpServers);
  if (entries && entries.length !== 1) throw Error('请一次粘贴一个服务的配置。');
  const item = entries ? entries[0][1] : root;
  if (
    !item ||
    typeof item.command !== 'string' ||
    !item.command.trim() ||
    (item.args !== undefined &&
      (!Array.isArray(item.args) || !item.args.every((arg: unknown) => typeof arg === 'string'))) ||
    (item.env !== undefined &&
      (!item.env ||
        typeof item.env !== 'object' ||
        Array.isArray(item.env) ||
        !Object.values(item.env).every((v) => typeof v === 'string'))) ||
    (item.cwd !== undefined && typeof item.cwd !== 'string')
  )
    throw Error('请检查命令、参数与环境变量的格式。');
  return {
    name: entries?.[0][0] ?? '',
    command: item.command as string,
    cwd: (item.cwd ?? '') as string,
    args: (item.args ?? []) as string[],
    env: (item.env ?? {}) as Record<string, string>,
  };
}
