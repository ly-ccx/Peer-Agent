import { RUNTIME_BRAND_MARKS, type RuntimeBrandMark } from './runtimeBrandMarks.ts';

/** Tokens the composer and settings already store. Official product ids may also pass through at runtime. */
export type ExecutorKind = 'peer' | 'claude-code' | 'codex' | 'opencode' | 'gemini-cli' | 'acp';

/** Official ACP registry ids vendored in assets/runtime-icons. */
export const RUNTIME_BRAND_IDS: readonly string[] = Object.keys(RUNTIME_BRAND_MARKS).sort();

const INK = { paper: '#18191B', obsidian: '#ECEEF2' } as const;

/** Official light-color marks. Everything else stays the sharp mono ink. */
const BRAND_INK: Readonly<Record<string, { readonly paper: string; readonly obsidian: string }>> = {
  'claude-acp': { paper: '#D97757', obsidian: '#E68A6B' },
  gemini: { paper: '#3B71E8', obsidian: '#7CA7FF' },
  'qwen-code': { paper: '#5C47E5', obsidian: '#9A8CFF' },
  'glm-acp-agent': { paper: '#2A5CE6', obsidian: '#759BFF' },
  'minimax-code': { paper: '#E13B5F', obsidian: '#F46D8A' },
  'amp-acp': { paper: '#D9483B', obsidian: '#F2796E' },
  kiro: { paper: '#7C4DFF', obsidian: '#AE8CFF' },
};

/**
 * Names the product already uses, plus the registry ids those names stand for.
 * Underscores and hyphens are both accepted before this table is consulted.
 */
const ALIASES: Readonly<Record<string, string>> = {
  codex: 'codex-acp',
  'codex-cli': 'codex-acp',
  openai: 'codex-acp',
  'claude-code': 'claude-acp',
  claude: 'claude-acp',
  anthropic: 'claude-acp',
  'cursor-agent': 'cursor',
  'gemini-cli': 'gemini',
  google: 'gemini',
  'kimi-cli': 'kimi-code',
  'qwen-code-cli': 'qwen-code',
  pi: 'pi-acp',
  copilot: 'github-copilot-cli',
  'github-copilot': 'github-copilot-cli',
  glm: 'glm-acp-agent',
  'glm-acp': 'glm-acp-agent',
  zhipu: 'glm-acp-agent',
  minimax: 'minimax-code',
  grok: 'grok-build',
  xai: 'grok-build',
  antigravity: 'antigravity-acp',
  amp: 'amp-acp',
  factory: 'factory-droid',
  droid: 'factory-droid',
};

const LABELS: Readonly<Record<string, string>> = {
  'claude-acp': 'Claude',
  'codex-acp': 'Codex',
  cursor: 'Cursor',
  gemini: 'Gemini',
  opencode: 'OpenCode',
  'opencode-v2': 'OpenCode',
  'github-copilot-cli': 'GitHub Copilot',
  'glm-acp-agent': 'GLM',
  'grok-build': 'Grok',
  'kimi-code': 'Kimi',
  kimi: 'Kimi',
  'qwen-code': 'Qwen',
  'minimax-code': 'MiniMax',
  'pi-acp': 'Pi',
  kiro: 'Kiro',
  cline: 'Cline',
  goose: 'Goose',
  kilo: 'Kilo',
  'amp-acp': 'Amp',
  'factory-droid': 'Factory',
  'antigravity-acp': 'Antigravity',
};

function candidates(raw: string): string[] {
  const trimmed = raw.trim().toLowerCase();
  const hyphenated = trimmed.replace(/_/g, '-');
  return trimmed === hyphenated ? [trimmed] : [trimmed, hyphenated];
}

/** Registry id for a manifest id, product id, or known alias. Peer and unknown custom engines return null. */
export function resolveRuntimeBrandId(raw: string | null | undefined): string | null {
  if (!raw) return null;
  for (const candidate of candidates(raw)) {
    if (candidate === 'peer' || candidate === 'custom-acp' || candidate === 'acp') return null;
    if (Object.hasOwn(RUNTIME_BRAND_MARKS, candidate)) return candidate;
    const alias = ALIASES[candidate];
    if (alias && Object.hasOwn(RUNTIME_BRAND_MARKS, alias)) return alias;
  }
  return null;
}

export function runtimeBrandMark(id: string | null | undefined): RuntimeBrandMark | null {
  const resolved = id ? resolveRuntimeBrandId(id) ?? (id && Object.hasOwn(RUNTIME_BRAND_MARKS, id) ? id : null) : null;
  return resolved ? RUNTIME_BRAND_MARKS[resolved] ?? null : null;
}

export function runtimeBrandInk(id: string, tone: 'brand' | 'mono' = 'brand') {
  if (tone === 'mono') return INK;
  return BRAND_INK[id] ?? INK;
}

export function runtimeBrandLabel(id: string): string {
  return LABELS[id] ?? id.split('-').filter(part => part !== 'acp').map(part =>
    part ? part[0]!.toUpperCase() + part.slice(1) : part).join(' ');
}

export function isRuntimeBrandId(id: string): boolean {
  return Object.hasOwn(RUNTIME_BRAND_MARKS, id);
}

/**
 * Collapse a runtime binding to the token ExecutorIcon can paint.
 * Known ACP product ids pass through so the official mark survives callers
 * that only forward this return value.
 */
export function executorKindFromRuntime(kind?: string | null, acpProductId?: string | null): ExecutorKind {
  if (kind === 'claude_code') return 'claude-code';
  if (kind === 'acp') {
    if (acpProductId && (resolveRuntimeBrandId(acpProductId) || acpProductId === 'opencode' || acpProductId === 'gemini-cli')) {
      // Official product ids pass through. The painter resolves aliases; the capsule still stores one kind token.
      return acpProductId as ExecutorKind;
    }
    return 'acp';
  }
  if (kind === 'peer' || kind === 'codex' || kind === 'opencode' || kind === 'gemini-cli' || kind === 'claude-code' || kind === 'acp') {
    return kind;
  }
  return (kind || 'peer') as ExecutorKind;
}
