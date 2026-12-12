/**
 * 会话富媒体的纯策略：围栏升级、沙箱文档、高度、消息、公式与并发池。
 * 不接触文件系统，也不创建 iframe。宿主只消费这里的判定结果。
 */

export const CANVAS_BYTE_LIMIT = 512 * 1024;
export const CANVAS_MIN_HEIGHT = 80;
export const CANVAS_MAX_HEIGHT = 1600;
export const INLINE_CANVAS_POOL_LIMIT = 6;

export const INLINE_CANVAS_CSP =
  "default-src 'none'; connect-src 'none'; img-src data: blob:; style-src 'unsafe-inline'; script-src 'unsafe-inline'; font-src data:; base-uri 'none'; form-action 'none'; object-src 'none'; frame-src 'none'";

export const INLINE_CANVAS_SANDBOX = 'allow-scripts';

export const FORBIDDEN_SANDBOX_TOKENS = [
  'allow-same-origin',
  'allow-top-navigation',
  'allow-top-navigation-by-user-activation',
  'allow-popups',
  'allow-forms',
  'allow-modals',
  'allow-pointer-lock',
] as const;

export const KATEX_RENDER_OPTIONS = {
  throwOnError: false,
  strict: false,
  trust: false,
} as const;

export interface PeerCanvasDirective {
  readonly file: string;
  readonly title?: string;
  readonly height: 'auto' | number;
}

export type CodePresentation =
  | { readonly kind: 'code' }
  | { readonly kind: 'streaming'; readonly language: 'html' | 'svg' | 'mermaid' }
  | { readonly kind: 'oversize'; readonly language: string; readonly bytes: number }
  | { readonly kind: 'canvas'; readonly language: 'html' | 'svg'; readonly bytes: number }
  | { readonly kind: 'mermaid'; readonly bytes: number };

export interface InlineMathSpan {
  readonly start: number;
  readonly end: number;
  readonly tex: string;
}

export function utf8ByteLength(value: string): number {
  return new TextEncoder().encode(value).length;
}

export function parsePeerCanvasDirective(line: string): PeerCanvasDirective | null {
  const match = line.trim().match(/^::peer-canvas\{([\s\S]*)\}$/);
  if (!match) return null;
  const body = match[1] ?? '';
  const attrs: Record<string, string> = {};
  const pattern = /([A-Za-z_][\w:.-]*)\s*=\s*(?:"([^"]*)"|'([^']*)')/g;
  let cursor = 0;
  for (const found of body.matchAll(pattern)) {
    if (body.slice(cursor, found.index ?? 0).trim()) return null;
    attrs[found[1] ?? ''] = found[2] ?? found[3] ?? '';
    cursor = (found.index ?? 0) + found[0].length;
  }
  if (body.slice(cursor).trim()) return null;
  const file = attrs.file?.trim() ?? '';
  if (!file) return null;
  let height: 'auto' | number = 'auto';
  if (attrs.height && attrs.height !== 'auto') {
    const pixels = attrs.height.match(/^(\d+)(?:px)?$/);
    if (pixels) height = Number(pixels[1]);
  }
  const title = attrs.title?.trim();
  return title ? { file, title, height } : { file, height };
}

export function singleRootSvg(source: string): boolean {
  const text = source.replace(/<!--[\s\S]*?-->/g, '').trim();
  if (!text) return false;
  if (/^<svg\b[^>]*\/>\s*$/i.test(text)) return true;
  const open = text.match(/^<svg\b[^>]*>/i);
  if (!open) return false;
  if (!/<\/svg>\s*$/i.test(text)) return false;
  const inner = text.slice(open[0].length, text.search(/<\/svg>\s*$/i));
  return !/<svg\b|<\/svg>/i.test(inner);
}

function promotesToCanvas(language: 'html' | 'svg', info: string | undefined, content: string): boolean {
  if (info?.split(/\s+/).includes('canvas')) return true;
  if (language === 'html') return /^(?:<!doctype\s+html\b|<html\b|<svg\b)/i.test(content.trimStart());
  return singleRootSvg(content);
}

export function presentCodeFence(block: {
  readonly language?: string;
  readonly info?: string;
  readonly content: string;
  readonly closed: boolean;
}): CodePresentation {
  const language = block.language?.toLowerCase() ?? '';
  if (language !== 'html' && language !== 'svg' && language !== 'mermaid') return { kind: 'code' };
  if (!block.closed) return { kind: 'streaming', language };
  const bytes = utf8ByteLength(block.content);
  if (bytes > CANVAS_BYTE_LIMIT) return { kind: 'oversize', language, bytes };
  if (language === 'mermaid') return { kind: 'mermaid', bytes };
  if (promotesToCanvas(language, block.info, block.content)) return { kind: 'canvas', language, bytes };
  return { kind: 'code' };
}

function insideInlineCode(text: string, index: number): boolean {
  let open = false;
  for (let cursor = 0; cursor < index; cursor += 1) {
    if (text[cursor] === '`') open = !open;
  }
  return open;
}

export function findInlineMath(text: string, from = 0): InlineMathSpan | null {
  for (let index = text.indexOf('$', from); index >= 0; index = text.indexOf('$', index + 1)) {
    if (insideInlineCode(text, index)) continue;
    if (text[index - 1] === '\\') continue;
    if (text[index + 1] === '$') {
      index += 1;
      continue;
    }
    const opening = text[index + 1];
    if (!opening || /\s/.test(opening)) continue;
    let close = index + 1;
    while (close < text.length) {
      if (text[close] === '\\') {
        close += 2;
        continue;
      }
      if (text[close] === '$' && text[close + 1] !== '$') {
        const before = text[close - 1] ?? '';
        const after = text[close + 1] ?? '';
        if (before && !/\s/.test(before) && !/\d/.test(after)) {
          const tex = text.slice(index + 1, close);
          if (tex) return { start: index, end: close + 1, tex };
        }
      }
      close += 1;
    }
  }
  return null;
}

export function clampCanvasHeight(height: unknown): number | null {
  if (typeof height !== 'number' || !Number.isFinite(height)) return null;
  if (height < CANVAS_MIN_HEIGHT) return CANVAS_MIN_HEIGHT;
  if (height > CANVAS_MAX_HEIGHT) return CANVAS_MAX_HEIGHT;
  return height;
}

export function canvasResizeHeight(data: unknown, token: string): number | null {
  if (!data || typeof data !== 'object') return null;
  const message = data as { type?: unknown; token?: unknown; height?: unknown };
  if (message.type !== 'peer-canvas:resize' || message.token !== token) return null;
  return clampCanvasHeight(message.height);
}

export function canvasBootSource(token: string): string {
  const literal = JSON.stringify(token);
  return `(()=>{const token=${literal};const post=()=>{const h=Math.max(document.documentElement.scrollHeight||0,document.body?document.body.scrollHeight:0);parent.postMessage({type:"peer-canvas:resize",token,height:h},"*")};let frame=0;const tick=()=>{if(frame)return;frame=requestAnimationFrame(()=>{frame=0;post()})};addEventListener("message",event=>{const data=event.data;if(!data||data.type!=="peer-canvas:theme"||data.token!==token||typeof data.cssText!=="string")return;const node=document.querySelector("style[data-peer-theme]");if(node)node.textContent=data.cssText});const watch=new ResizeObserver(tick);const arm=()=>{watch.observe(document.documentElement);if(document.body)watch.observe(document.body);tick()};if(document.body)arm();else addEventListener("DOMContentLoaded",arm,{once:true})})();`;
}

function escapeStyleText(css: string): string {
  return css.replace(/<\/style/gi, '<\\/style');
}

export function stripHostileCanvasHeaders(html: string): string {
  return html
    .replace(/<meta\b[^>]*http-equiv\s*=\s*(?:"[^"]*content-security-policy[^"]*"|'[^']*content-security-policy[^']*'|content-security-policy\b)[^>]*>/gi, '')
    .replace(/<base\b[^>]*>/gi, '');
}

export function buildInlineCanvasSrcdoc(html: string, token: string, themeCss: string): string {
  const cleaned = stripHostileCanvasHeaders(html);
  const head = `<meta http-equiv="Content-Security-Policy" content="${INLINE_CANVAS_CSP}"><style data-peer-theme>${escapeStyleText(themeCss)}</style><style>html,body{margin:0;background:var(--paper,var(--background));color:var(--ink,var(--foreground))}</style><script>${canvasBootSource(token)}</script>`;
  // Skip leading whitespace and HTML comments before/between <!doctype>, <html>, and <head>
  // so comments like `<!-- <head> -->` can never trap the injected CSP meta tag or boot script.
  const leadingComments = /^(?:\s|<!--[\s\S]*?-->)*/;
  const prefixMatch = cleaned.match(leadingComments);
  const prefixLen = prefixMatch ? prefixMatch[0].length : 0;
  const bodyAfterComments = cleaned.slice(prefixLen);
  const headMatch = /^(?:<!doctype\b[^>]*>(?:\s|<!--[\s\S]*?-->)*)?(?:<html\b[^>]*>(?:\s|<!--[\s\S]*?-->)*)?<head\b[^>]*>/i.exec(bodyAfterComments);
  if (headMatch) {
    const insertAt = prefixLen + headMatch[0].length;
    return `${cleaned.slice(0, insertAt)}${head}${cleaned.slice(insertAt)}`;
  }
  const htmlMatch = /^(?:<!doctype\b[^>]*>(?:\s|<!--[\s\S]*?-->)*)?<html\b[^>]*>/i.exec(bodyAfterComments);
  if (htmlMatch) {
    const insertAt = prefixLen + htmlMatch[0].length;
    return `${cleaned.slice(0, insertAt)}<head>${head}</head>${cleaned.slice(insertAt)}`;
  }
  return `<!doctype html><html><head>${head}</head><body>${cleaned}</body></html>`;
}

const THEME_SOURCES: Readonly<Record<string, readonly string[]>> = {
  '--paper': ['--paper', '--paper-base', '--paper-sheet'],
  '--paper-raised': ['--paper-raised'],
  '--paper-subtle': ['--paper-subtle', '--paper-sunken'],
  '--ink': ['--ink', '--graphite-base'],
  '--ink-muted': ['--ink-muted', '--graphite-soft'],
  '--ink-subtle': ['--ink-subtle', '--graphite-mute'],
  '--border': ['--border', '--graphite-hairline'],
  '--border-soft': ['--border-soft', '--chrome-glass-row-border'],
  '--segment-track': ['--segment-track'],
  '--segment-active-bg': ['--segment-active-bg'],
  '--ui-focus-color': ['--ui-focus-color'],
  '--font-sans': ['--font-sans'],
  '--font-mono': ['--font-mono'],
  '--background': ['--background', '--paper-base'],
  '--foreground': ['--foreground', '--graphite-base'],
  '--card': ['--card', '--paper-raised'],
  '--muted': ['--muted', '--paper-sunken'],
  '--muted-foreground': ['--muted-foreground', '--graphite-soft'],
};

export function themeCssFromComputed(read: (name: string) => string, colorScheme: string): string {
  const decls: string[] = [];
  for (const [name, sources] of Object.entries(THEME_SOURCES)) {
    let value = '';
    for (const source of sources) {
      value = read(source).trim();
      if (value) break;
    }
    if (value) decls.push(`${name}:${value}`);
  }
  return `:root{color-scheme:${colorScheme === 'dark' ? 'dark' : 'light'};${decls.join(';')}}`;
}

export function readHostThemeCss(doc: Document = document): string {
  const view = doc.defaultView;
  const style = view?.getComputedStyle(doc.documentElement);
  const scheme = doc.documentElement.dataset.theme === 'dark' ? 'dark' : 'light';
  return themeCssFromComputed((name) => style?.getPropertyValue(name) ?? '', scheme);
}

export function sanitizeMermaidSvg(svg: string): string {
  if (!/<svg[\s/>]/i.test(svg)) return '';
  let cleaned = svg
    .replace(/<script\b[\s\S]*?<\/script>/gi, '')
    .replace(/<iframe\b[\s\S]*?<\/iframe>/gi, '')
    .replace(/<object\b[\s\S]*?<\/object>/gi, '')
    .replace(/<embed\b[^>]*>/gi, '');
  // Match attributes preceded by whitespace OR `/` (HTML5 parses `<svg/onload=...>` as attribute separator).
  let prev = '';
  while (prev !== cleaned) {
    prev = cleaned;
    cleaned = cleaned
      .replace(/([\s/])on[a-z]+\s*=\s*(?:"[^"]*"|'[^']*'|[^\s/>]+)/gi, '$1')
      .replace(/([\s/])(?:href|xlink:href|src)\s*=\s*(?:"\s*(?:javascript:|vbscript:|data:|https?:|\/\/)[^"]*"|'\s*(?:javascript:|vbscript:|data:|https?:|\/\/)[^']*'|(?:\s*(?:javascript:|vbscript:|data:|https?:|\/\/)[^\s/>]+))/gi, '$1')
      .replace(/url\(\s*(?:"\s*(?:https?:|\/\/|javascript:|data:)[^"]*"|'\s*(?:https?:|\/\/|javascript:|data:)[^']*'|(?:https?:|\/\/|javascript:|data:)[^)]*)\)/gi, 'none');
  }
  return /<svg[\s/>]/i.test(cleaned) ? cleaned : '';
}

export interface MermaidPaint {
  readonly background: string;
  readonly primaryColor: string;
  readonly primaryTextColor: string;
  readonly primaryBorderColor: string;
  readonly lineColor: string;
  readonly fontFamily: string;
}

let mermaidSequence = 0;

export async function renderKatexHtml(tex: string, displayMode: boolean): Promise<string | null> {
  try {
    const katex = await import('katex');
    if (typeof document !== 'undefined') await import('katex/dist/katex.min.css');
    const html = katex.renderToString(tex, { ...KATEX_RENDER_OPTIONS, displayMode });
    if (!html || html.includes('katex-error') || /#cc0000/i.test(html) || /href\s*=\s*["']?\s*javascript:/i.test(html)) return null;
    return html;
  } catch {
    return null;
  }
}

export async function renderMermaidSvg(source: string, paint: MermaidPaint): Promise<string | null> {
  try {
    const mermaid = (await import('mermaid')).default;
    const fontFamily = paint.fontFamily || 'sans-serif';
    mermaid.initialize({
      startOnLoad: false,
      securityLevel: 'strict',
      theme: 'base',
      fontFamily,
      themeVariables: {
        background: paint.background,
        primaryColor: paint.primaryColor,
        primaryTextColor: paint.primaryTextColor,
        primaryBorderColor: paint.primaryBorderColor,
        lineColor: paint.lineColor,
        secondaryColor: paint.primaryColor,
        tertiaryColor: paint.background,
        fontFamily,
        clusterBkg: paint.primaryColor,
        clusterBorder: paint.primaryBorderColor,
        edgeLabelBackground: paint.background,
      },
    });
    const rendered = await mermaid.render(`peer-mermaid-${mermaidSequence += 1}`, source);
    const clean = sanitizeMermaidSvg(rendered.svg);
    return clean || null;
  } catch (error) {
    console.error(error);
    return null;
  }
}

interface PoolEntry {
  inView: boolean;
  lastSeen: number;
  height: number | null;
  mounted: boolean;
  priority: boolean;
}

/**
 * 同时活着的内联沙箱不超过 6 个。离屏实例让出名额，占位保留上次高度。
 */
export class InlineCanvasPool {
  readonly limit: number;
  private readonly entries = new Map<string, PoolEntry>();
  private readonly listeners = new Set<() => void>();
  private snapshotVersion = 0;

  constructor(limit = INLINE_CANVAS_POOL_LIMIT) {
    this.limit = limit;
  }

  subscribe = (listener: () => void) => {
    this.listeners.add(listener);
    return () => { this.listeners.delete(listener); };
  };

  get version(): number {
    return this.snapshotVersion;
  }

  private emit() {
    this.snapshotVersion += 1;
    for (const listener of this.listeners) listener();
  }

  observe(id: string, inView: boolean, now: number, priority = false) {
    const previous = this.entries.get(id);
    const current = previous ?? { inView: false, lastSeen: 0, height: null, mounted: false, priority: false };
    const beforeMounted = new Map<string, boolean>();
    for (const [k, v] of this.entries) beforeMounted.set(k, v.mounted);
    const nextEntry: PoolEntry = {
      ...current,
      inView,
      priority,
      lastSeen: inView ? now : current.lastSeen,
    };
    this.entries.set(id, nextEntry);
    this.rebalance();
    const stateChanged = !previous
      || previous.inView !== nextEntry.inView
      || previous.priority !== nextEntry.priority
      || [...this.entries].some(([k, v]) => beforeMounted.get(k) !== v.mounted);
    if (stateChanged) this.emit();
  }

  rememberHeight(id: string, height: number) {
    const current = this.entries.get(id);
    if (!current || current.height === height) return;
    this.entries.set(id, { ...current, height });
    this.emit();
  }

  release(id: string) {
    const current = this.entries.get(id);
    if (!current) return;
    // Remove released entries so the shared pool cannot leak unboundedly over app lifetime.
    this.entries.delete(id);
    this.rebalance();
    this.emit();
  }

  isMounted(id: string): boolean {
    return this.entries.get(id)?.mounted ?? false;
  }

  heightOf(id: string): number | null {
    return this.entries.get(id)?.height ?? null;
  }

  mountedIds(): readonly string[] {
    return [...this.entries.entries()].filter(([, entry]) => entry.mounted).map(([id]) => id);
  }

  private rebalance() {
    const waiting = [...this.entries.values()]
      .filter((entry) => entry.inView && !entry.mounted)
      .sort((left, right) => right.lastSeen - left.lastSeen || Number(right.priority) - Number(left.priority));
    for (const entry of waiting) {
      const live = [...this.entries.values()].filter((item) => item.mounted);
      if (live.length < this.limit) {
        entry.mounted = true;
        continue;
      }
      const offscreen = live.filter((item) => !item.inView).sort((left, right) => left.lastSeen - right.lastSeen);
      const victim = offscreen[0] ?? (entry.priority
        ? live.filter((item) => !item.priority).sort((left, right) => left.lastSeen - right.lastSeen)[0]
        : undefined);
      if (!victim) break;
      victim.mounted = false;
      entry.mounted = true;
    }
  }
}

export const sharedInlineCanvasPool = new InlineCanvasPool();
