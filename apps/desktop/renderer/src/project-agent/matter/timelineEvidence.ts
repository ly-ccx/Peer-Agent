const COMMON_FILE_EXTENSIONS = new Set([
  'md', 'markdown', 'mdx', 'txt', 'rst', 'adoc', 'org', 'rtf', 'pdf',
  'doc', 'docx', 'xls', 'xlsx', 'ppt', 'pptx', 'csv', 'tsv', 'log',
  'ts', 'tsx', 'mts', 'cts', 'js', 'jsx', 'mjs', 'cjs', 'py', 'pyi',
  'rs', 'go', 'java', 'kt', 'kts', 'swift', 'c', 'cc', 'cpp', 'cxx',
  'h', 'hpp', 'cs', 'rb', 'php', 'lua', 'r', 'scala', 'dart', 'zig',
  'sh', 'bash', 'zsh', 'fish', 'ps1', 'bat', 'cmd', 'sql', 'graphql',
  'gql', 'vue', 'svelte', 'astro',
  'html', 'htm', 'css', 'scss', 'sass', 'less', 'json', 'jsonc', 'jsonl',
  'yaml', 'yml', 'toml', 'xml', 'ini', 'cfg', 'conf', 'env', 'properties', 'lock',
  'diff', 'patch',
  'png', 'jpg', 'jpeg', 'gif', 'webp', 'svg', 'bmp', 'ico', 'avif',
  'tif', 'tiff', 'mp4', 'webm', 'mov', 'mp3', 'wav',
  'zip', 'tar', 'gz', 'tgz', 'bz2', 'xz', '7z',
]);

/** Human Matter timeline projection. Keep aligned with `is_human_timeline_evidence_ref` in execution.rs. */
export function isHumanTimelineEvidenceRef(reference: string): boolean {
  const value = reference.trim();
  return value.length > 0
    && !processTimelineScheme(value)
    && !machineToolArchive(value)
    && !machineCacheBasename(value)
    && !machineProcessId(value);
}

export function filterHumanTimelineEvidenceRefs(refs: readonly string[]): string[] {
  const kept: string[] = [];
  for (const reference of refs) {
    const value = reference.trim();
    if (!value || !isHumanTimelineEvidenceRef(value) || kept.includes(value)) continue;
    kept.push(value);
  }
  return kept;
}

export function isHttpEvidenceUrl(reference: string): boolean {
  return /^https?:\/\/\S+/i.test(reference.trim());
}

export function hasCommonEvidenceFileExtension(reference: string): boolean {
  const clean = reference.trim().split(/[?#]/, 1)[0] ?? '';
  const dot = clean.lastIndexOf('.');
  if (dot <= 0 || dot === clean.length - 1) return false;
  return COMMON_FILE_EXTENSIONS.has(clean.slice(dot + 1).toLowerCase());
}

/** Whether a ref identifies a human-readable file path, filename with common extension, or HTTP(S) URL. */
export function isReadableEvidencePathOrUrl(reference: string): boolean {
  const value = reference.trim();
  if (!value) return false;
  if (isHttpEvidenceUrl(value)) return true;
  const schemeIndex = value.indexOf('://');
  const body = schemeIndex >= 0 ? value.slice(schemeIndex + 3) : value;
  return body.includes('/') || body.includes('\\') || hasCommonEvidenceFileExtension(body);
}

function processTimelineScheme(reference: string): boolean {
  const index = reference.indexOf('://');
  if (index <= 0) return false;
  const scheme = reference.slice(0, index).toLowerCase();
  return scheme === 'tool-result'
    || scheme === 'tool-attempt'
    || scheme === 'tool-call'
    || scheme === 'working-plan'
    || scheme === 'goal-plan'
    || scheme === 'mcp'
    || scheme === 'mcp-tool'
    || (scheme.startsWith('local-') && scheme.endsWith('-artifact'));
}

function machineToolArchive(reference: string): boolean {
  const lowered = reference.toLowerCase();
  return lowered.includes('.tool-results/') || lowered.includes('.tool-results\\');
}

function machineCacheBasename(reference: string): boolean {
  const name = reference.split(/[/\\]/).at(-1)?.toLowerCase() ?? '';
  const stem = name.endsWith('.json') || name.endsWith('.txt') ? name.slice(0, name.lastIndexOf('.')) : name;
  return prefixedUuidBasename(stem, 'call-') || prefixedUuidBasename(stem, 'mcp-') || hexCacheBasename(stem);
}

function machineProcessId(reference: string): boolean {
  if (reference.includes('/') || reference.includes('\\') || reference.includes('://')) return false;
  const lowered = reference.toLowerCase();
  if (hasCommonEvidenceFileExtension(lowered)) return false;
  return /^(?:mcp-|call-|call_|toolu_|fc_)[a-z0-9][a-z0-9_-]*$/.test(lowered);
}

function prefixedUuidBasename(stem: string, prefix: string): boolean {
  const rest = stem.startsWith(prefix) ? stem.slice(prefix.length) : '';
  const parts = rest.split('-');
  const widths = [8, 4, 4, 4, 12];
  return rest.length > 0 && parts.length === widths.length
    && parts.every((part, index) => part.length === widths[index] && /^[0-9a-f]+$/.test(part));
}

function hexCacheBasename(stem: string): boolean {
  return stem.length >= 32 && stem.length <= 64 && /^[0-9a-f]+$/.test(stem);
}
