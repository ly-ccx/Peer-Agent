/** 超过该字符数的代码块不做高亮，保护流式渲染性能。 */
export const MAX_HIGHLIGHT_CHARS = 20_000;
/** LRU 上限：聊天视图同时可见的代码块量级远小于此。 */
export const HIGHLIGHT_CACHE_LIMIT = 240;

export interface HighlightedCode {
  /** highlight.js 生成的、已转义的 HTML 片段；null 表示未高亮。 */
  readonly html: string | null;
  /** 实际命中的语言 id；未识别时为 null。 */
  readonly language: string | null;
}

const ALIASES: Record<string, string> = {
  js: 'javascript', jsx: 'javascript', mjs: 'javascript', cjs: 'javascript', node: 'javascript',
  ts: 'typescript', tsx: 'typescript', mts: 'typescript', cts: 'typescript',
  sh: 'bash', zsh: 'bash', shellsession: 'bash', console: 'bash',
  yml: 'yaml', py: 'python',
  html: 'xml', xhtml: 'xml', svg: 'xml', vue: 'xml',
  patch: 'diff', udiff: 'diff',
  md: 'markdown', text: 'plaintext', txt: 'plaintext', log: 'plaintext',
  rs: 'rust', kt: 'kotlin', rb: 'ruby', cs: 'csharp',
  'c++': 'cpp', cc: 'cpp', hpp: 'cpp', h: 'cpp',
  objc: 'objectivec', 'obj-c': 'objectivec', toml: 'ini',
};

/** 围栏语言标记收敛成缓存键用的规范 id。不加载 highlight.js。 */
export function canonicalHighlightLanguage(raw: string | undefined): string | null {
  if (!raw) return null;
  const token = raw.trim().toLowerCase().split(/[\s:,{]/, 1)[0];
  if (!token) return null;
  return ALIASES[token] ?? token;
}

/**
 * 缓存键不用整段源码做 Map 键。长度、双哈希、首尾采样一起挡碰撞。
 */
export function highlightCacheKey(language: string, code: string): string {
  let fnv = 0x811c9dc5;
  let djb = 5381;
  for (let index = 0; index < code.length; index += 1) {
    const char = code.charCodeAt(index);
    fnv ^= char;
    fnv = Math.imul(fnv, 0x01000193);
    djb = (Math.imul(djb, 33) ^ char) >>> 0;
  }
  const head = code.slice(0, 24);
  const tail = code.length > 24 ? code.slice(-24) : '';
  return `${language}\u0000${code.length}\u0000${(fnv >>> 0).toString(16)}\u0000${djb.toString(16)}\u0000${head}\u0000${tail}`;
}

const cache = new Map<string, HighlightedCode>();

export function readHighlightCache(key: string): HighlightedCode | undefined {
  const hit = cache.get(key);
  if (!hit) return undefined;
  cache.delete(key);
  cache.set(key, hit);
  return hit;
}

export function writeHighlightCache(key: string, value: HighlightedCode): void {
  cache.set(key, value);
  if (cache.size <= HIGHLIGHT_CACHE_LIMIT) return;
  const oldest = cache.keys().next();
  if (!oldest.done) cache.delete(oldest.value);
}

export type ClosedHighlightPlan =
  | { readonly action: 'skip' }
  | { readonly action: 'ready'; readonly key: string; readonly value: HighlightedCode }
  | { readonly action: 'dispatch'; readonly key: string; readonly language: string };

/** 未闭合、无语言或超预算的代码块不派发高亮。命中缓存则同步返回。 */
export function planClosedCodeHighlight(code: string, rawLanguage: string | undefined, closed: boolean): ClosedHighlightPlan {
  if (!closed) return { action: 'skip' };
  const language = canonicalHighlightLanguage(rawLanguage);
  if (!language || code.length > MAX_HIGHLIGHT_CHARS) return { action: 'skip' };
  const key = highlightCacheKey(language, code);
  const value = readHighlightCache(key);
  if (value) return { action: 'ready', key, value };
  return { action: 'dispatch', key, language };
}
