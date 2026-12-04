export type CraftedObjectKind = 'markdown' | 'diff' | 'terminal' | 'pr' | 'screenshot' | 'canvas' | 'matter' | 'browser';

const kinds: Readonly<Record<string, CraftedObjectKind>> = {
  markdown: 'markdown', diff: 'diff', code: 'diff', 'code-change': 'diff', commit: 'diff',
  terminal: 'terminal', command: 'terminal', shell: 'terminal', bash: 'terminal', log: 'terminal',
  pr: 'pr', pull_request: 'pr', screenshot: 'screenshot', image: 'screenshot',
  canvas: 'canvas', html_canvas: 'canvas', interactive: 'canvas', browser: 'browser',
  matter: 'matter', matter_dossier: 'matter', branch: 'pr', worktree: 'diff',
};

export function resolveCraftedObjectKind(name = '', kind = ''): CraftedObjectKind {
  const explicit = Object.hasOwn(kinds, kind.toLowerCase()) && kinds[kind.toLowerCase()];
  if (explicit) return explicit;
  if (/^(?:local[.-])?(?:shell|bash|command|run_command)(?:$|[._-])/i.test(kind)) return 'terminal';
  if (/^(?:local[.-])?browser[._-]/i.test(kind)) return 'browser';
  const ext = name.split(/[?#]/, 1)[0].toLowerCase().split('.').pop();
  if (ext && ['diff', 'patch', 'ts', 'tsx', 'rs', 'py', 'js', 'json', 'css'].includes(ext)) return 'diff';
  if (ext && ['png', 'jpg', 'jpeg', 'webp', 'gif'].includes(ext)) return 'screenshot';
  if (ext === 'html' || ext === 'htm') return 'canvas';
  if (ext === 'log' || /^(?:local[.-])?(?:shell|bash|command)\b/i.test(name)) return 'terminal';
  return Object.hasOwn(kinds, name.toLowerCase()) ? kinds[name.toLowerCase()] : 'markdown';
}
