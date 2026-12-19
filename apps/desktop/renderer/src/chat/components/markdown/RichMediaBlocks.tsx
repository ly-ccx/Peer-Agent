import { useContext, useEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react';
import type { ReactNode } from 'react';
import { CopyButton } from '../../../ui/CopyButton';
import { CraftedObjectIcon } from '../../../ui/icons';
import { clientApi } from '../../../clientApi';
import { planClosedCodeHighlight, type HighlightedCode } from './highlightBudget.ts';
import { requestClosedCodeHighlight } from './codeHighlightWorkerClient.ts';
import { CanvasWorkspaceContext, openInlineCanvasRelay, type InlineCanvasRelayDocument } from './inlineCanvasRelay.ts';
import {
  CANVAS_MIN_HEIGHT,
  INLINE_CANVAS_SANDBOX,
  buildInlineCanvasSrcdoc,
  canvasResizeHeight,
  clampCanvasHeight,
  presentCodeFence,
  readHostThemeCss,
  renderKatexHtml,
  renderMermaidSvg,
  sharedInlineCanvasPool,
  utf8ByteLength,
  type CodePresentation,
  type MermaidPaint,
} from './richMediaPolicy.ts';

function useZh(explicit?: boolean) {
  if (explicit !== undefined) return explicit;
  return typeof document !== 'undefined' && document.documentElement.lang.startsWith('zh');
}

function formatKb(bytes: number) {
  const kb = bytes / 1024;
  if (kb < 10) return `${kb.toFixed(1)} KB`;
  return `${Math.ceil(kb - 1e-9)} KB`;
}

function stableId(value: string) {
  let hash = 0x811c9dc5;
  for (let index = 0; index < value.length; index += 1) hash = Math.imul(hash ^ value.charCodeAt(index), 0x01000193);
  return `canvas-${(hash >>> 0).toString(16)}`;
}

function FenceSource({ content, language, closed }: { readonly content: string; readonly language?: string; readonly closed: boolean }) {
  const plan = useMemo(() => planClosedCodeHighlight(content, language, closed), [content, language, closed]);
  const [paint, setPaint] = useState<{ key: string; value: HighlightedCode } | null>(null);
  useEffect(() => {
    if (plan.action !== 'dispatch') return undefined;
    return requestClosedCodeHighlight(content, language, (value) => {
      setPaint((current) => current?.key === plan.key && current.value === value ? current : { key: plan.key, value });
    });
  }, [plan, content, language]);
  const highlighted = plan.action === 'ready'
    ? plan.value
    : plan.action === 'dispatch' && paint?.key === plan.key ? paint.value : null;
  if (highlighted?.html) {
    return <code className="hljs" dangerouslySetInnerHTML={{ __html: highlighted.html }} />;
  }
  return <code>{content}</code>;
}

function Segmented({ label, value, options, onChange }: {
  readonly label: string;
  readonly value: string;
  readonly options: readonly { readonly id: string; readonly label: string }[];
  readonly onChange: (id: string) => void;
}) {
  return (
    <div className="peer-canvas-segments" role="group" aria-label={label} data-peer-segment>
      {options.map((option) => (
        <button key={option.id} type="button" className="peer-canvas-segment" aria-pressed={value === option.id} onClick={() => onChange(option.id)}>
          {option.label}
        </button>
      ))}
    </div>
  );
}

function CardChrome({ title, file, tools, children, footer }: {
  readonly title: string;
  readonly file?: string;
  readonly tools: ReactNode;
  readonly children: ReactNode;
  readonly footer?: ReactNode;
}) {
  return (
    <section className="peer-canvas-card" data-peer-canvas-card>
      <header className="peer-canvas-header">
        <div className="peer-canvas-heading">
          <CraftedObjectIcon kind="canvas" size={16} />
          <span className="peer-canvas-title">{title}</span>
          {file ? <span className="peer-canvas-file">{file}</span> : null}
        </div>
        <div className="peer-canvas-tools">{tools}</div>
      </header>
      {children}
      {footer}
    </section>
  );
}

export function StreamingFenceNotice({ code, zh }: { readonly code: string; readonly zh?: boolean }) {
  const chinese = useZh(zh);
  return (
    <section className="peer-canvas-card" data-peer-fence="streaming">
      <pre className="peer-canvas-source"><code>{code}</code></pre>
      <p className="peer-canvas-pending">{chinese ? '正在生成中 · 围栏闭合后自动提供预览' : 'Still generating · preview appears when the fence closes'}</p>
    </section>
  );
}

export function OversizeFence({ code, bytes, zh }: { readonly code: string; readonly bytes: number; readonly zh?: boolean }) {
  const chinese = useZh(zh);
  return (
    <section className="peer-canvas-card" data-peer-fence="oversize">
      <div className="peer-canvas-oversize">
        <span>{chinese
          ? `这份内容超过 512 KB（${formatKb(bytes)}），已改为只显示源码。`
          : `This document is larger than 512 KB (${formatKb(bytes)}), so only the source is shown.`}</span>
        <CopyButton text={code} zh={chinese} showLabel className="peer-canvas-action" />
      </div>
      <pre className="peer-canvas-source"><code>{code}</code></pre>
    </section>
  );
}

function SandboxSurface({ html, title, poolId, priority = false, mount = 'pool' }: {
  readonly html: string;
  readonly title: string;
  readonly poolId: string;
  readonly priority?: boolean;
  readonly mount?: 'pool' | 'always';
}) {
  const shellRef = useRef<HTMLDivElement>(null);
  const frameRef = useRef<HTMLIFrameElement>(null);
  const token = useRef(typeof crypto !== 'undefined' && 'randomUUID' in crypto ? crypto.randomUUID() : `peer-${Math.random().toString(36).slice(2)}`).current;
  const [inView, setInView] = useState(mount === 'always');
  const [height, setHeight] = useState(CANVAS_MIN_HEIGHT);
  const pool = sharedInlineCanvasPool;
  const version = useSyncExternalStore(pool.subscribe, () => pool.version, () => 0);
  const srcdoc = useMemo(
    () => buildInlineCanvasSrcdoc(html, token, typeof document === 'undefined' ? ':root{color-scheme:light}' : readHostThemeCss()),
    [html, token],
  );
  useEffect(() => {
    if (mount !== 'pool') return undefined;
    const node = shellRef.current;
    if (!node || typeof IntersectionObserver === 'undefined') {
      setInView(true);
      return undefined;
    }
    const observer = new IntersectionObserver(([entry]) => setInView(Boolean(entry?.isIntersecting)), { rootMargin: '400px 0px' });
    observer.observe(node);
    return () => observer.disconnect();
  }, [mount]);
  useEffect(() => {
    if (mount !== 'pool') return undefined;
    pool.observe(poolId, inView, Date.now(), priority);
    return undefined;
  }, [mount, pool, poolId, inView, priority]);
  useEffect(() => {
    if (mount !== 'pool') return undefined;
    return () => pool.release(poolId);
  }, [mount, pool, poolId]);
  useEffect(() => {
    const onMessage = (event: MessageEvent) => {
      if (event.source !== frameRef.current?.contentWindow) return;
      const next = canvasResizeHeight(event.data, token);
      if (next == null) return;
      setHeight(next);
      pool.rememberHeight(poolId, next);
    };
    window.addEventListener('message', onMessage);
    return () => window.removeEventListener('message', onMessage);
  }, [pool, poolId, token]);
  const pushTheme = () => {
    const frame = frameRef.current?.contentWindow;
    if (!frame || typeof document === 'undefined') return;
    frame.postMessage({
      type: 'peer-canvas:theme',
      token,
      theme: document.documentElement.dataset.theme === 'dark' ? 'dark' : 'light',
      cssText: readHostThemeCss(),
    }, '*');
  };
  useEffect(() => {
    if (typeof document === 'undefined') return undefined;
    const root = document.documentElement;
    const observer = new MutationObserver(pushTheme);
    observer.observe(root, { attributes: true, attributeFilter: ['data-theme'] });
    return () => observer.disconnect();
  }, [token, srcdoc]);
  const remembered = pool.heightOf(poolId);
  const shown = clampCanvasHeight(remembered ?? height) ?? CANVAS_MIN_HEIGHT;
  const showFrame = mount === 'always' || (version >= 0 && pool.isMounted(poolId));
  return (
    <div ref={shellRef} className="peer-canvas-viewport" style={{ height: shown }} data-peer-canvas-height={shown}>
      {showFrame ? (
        <iframe
          ref={frameRef}
          className="peer-canvas-frame"
          title={title}
          sandbox={INLINE_CANVAS_SANDBOX}
          referrerPolicy="no-referrer"
          srcDoc={srcdoc}
          data-peer-sandbox
          onLoad={pushTheme}
        />
      ) : <div className="peer-canvas-placeholder" style={{ height: shown }} />}
    </div>
  );
}

export function CanvasPreview({ html, title, file, bytes, poolId, priority = false, mount = 'pool', zh, inWorkPanel = false, onPopout }: {
  readonly html: string;
  readonly title: string;
  readonly file?: string;
  readonly bytes: number;
  readonly poolId?: string;
  readonly priority?: boolean;
  readonly mount?: 'pool' | 'always';
  readonly zh?: boolean;
  /** 右侧工作现场里平铺，不再套一层卡片顶栏。 */
  readonly inWorkPanel?: boolean;
  readonly onPopout?: () => void;
}) {
  const chinese = useZh(zh);
  const [mode, setMode] = useState<'preview' | 'source'>('preview');
  const id = poolId ?? stableId(`${title}\n${file ?? ''}\n${html.slice(0, 80)}`);
  const popout = () => {
    const relay: InlineCanvasRelayDocument = { id, title, file, html, bytes };
    openInlineCanvasRelay(relay);
    onPopout?.();
  };
  const tools = <>
    <Segmented
      label={chinese ? '预览或源码' : 'Preview or source'}
      value={mode}
      onChange={(next) => setMode(next === 'source' ? 'source' : 'preview')}
      options={[
        { id: 'preview', label: chinese ? '预览' : 'Preview' },
        { id: 'source', label: chinese ? '源码' : 'Source' },
      ]}
    />
    <CopyButton text={html} zh={chinese} showLabel className="peer-canvas-action" />
    {inWorkPanel ? null : <button type="button" className="peer-canvas-action" onClick={popout}>{chinese ? '全宽' : 'Full width'}</button>}
  </>;
  const stage = mode === 'preview'
    ? <SandboxSurface html={html} title={title} poolId={id} priority={priority} mount={mount} />
    : <pre className="peer-canvas-source"><FenceSource content={html} language={file?.endsWith('.svg') ? 'svg' : 'html'} closed /></pre>;
  const footer = mode === 'preview' ? (
    <footer className="peer-canvas-footer">
      <span className="peer-canvas-status"><i className="peer-canvas-dot" aria-hidden="true" />{chinese ? '独立隔离预览 · 离线无外网 · 主题实时同步' : 'Isolated offline preview · no network · theme stays in sync'}</span>
      <span>{chinese ? `自动适配高度 · ${formatKb(bytes)}` : `Height follows the content · ${formatKb(bytes)}`}</span>
    </footer>
  ) : null;
  if (inWorkPanel) {
    return (
      <div className="peer-canvas-embed" data-peer-canvas-embed>
        <div className="peer-canvas-tools">{tools}</div>
        {stage}
        {footer}
      </div>
    );
  }
  return (
    <CardChrome title={title} file={file} tools={tools} footer={footer}>
      {stage}
    </CardChrome>
  );
}

function useCanvasFile(file: string) {
  const workspaceId = useContext(CanvasWorkspaceContext);
  const [state, setState] = useState<{ status: 'loading' | 'ready' | 'oversize' | 'error'; html?: string; bytes?: number }>({ status: 'loading' });
  useEffect(() => {
    if (!workspaceId) {
      setState({ status: 'error' });
      return undefined;
    }
    let cancelled = false;
    clientApi.readInlineCanvas({ workspaceId, file }).then((result) => {
      if (cancelled) return;
      if (result.ok) setState({ status: 'ready', html: result.html, bytes: result.bytes });
      else if (result.code === 'OVERSIZE') setState({ status: 'oversize', bytes: result.bytes });
      else setState({ status: 'error' });
    }).catch(() => {
      if (!cancelled) setState({ status: 'error' });
    });
    return () => { cancelled = true; };
  }, [workspaceId, file]);
  return state;
}

export function CanvasFileBlock({ file, title, zh, inWorkPanel = false }: {
  readonly file: string;
  readonly title?: string;
  readonly zh?: boolean;
  readonly inWorkPanel?: boolean;
}) {
  const chinese = useZh(zh);
  const loaded = useCanvasFile(file);
  const label = title || file.split(/[\\/]/).pop() || file;
  if (loaded.status === 'ready' && loaded.html) {
    return <CanvasPreview html={loaded.html} title={label} file={file} bytes={loaded.bytes ?? utf8ByteLength(loaded.html)} zh={chinese} inWorkPanel={inWorkPanel} />;
  }
  if (loaded.status === 'oversize') {
    return (
      <section className="peer-canvas-card" data-peer-fence="oversize">
        <p className="peer-canvas-oversize">{chinese
          ? `这份文件超过 512 KB${loaded.bytes ? `（${formatKb(loaded.bytes)}）` : ''}，已停止预览。`
          : `This file is larger than 512 KB${loaded.bytes ? ` (${formatKb(loaded.bytes)})` : ''}, so the preview stays closed.`}</p>
      </section>
    );
  }
  return (
    <section className="peer-canvas-card" data-peer-fence={loaded.status === 'loading' ? 'loading' : 'unavailable'}>
      <p className="peer-canvas-pending">{loaded.status === 'loading'
        ? (chinese ? '正在读取预览…' : 'Reading preview…')
        : (chinese ? '暂时无法读取这份预览。' : 'This preview cannot be read right now.')}</p>
    </section>
  );
}

function mermaidPaint(): MermaidPaint {
  if (typeof document === 'undefined') {
    return { background: 'Canvas', primaryColor: 'Canvas', primaryTextColor: 'CanvasText', primaryBorderColor: 'GrayText', lineColor: 'GrayText', fontFamily: 'sans-serif' };
  }
  const style = getComputedStyle(document.documentElement);
  const read = (name: string, fallback: string) => style.getPropertyValue(name).trim() || fallback;
  return {
    background: read('--paper-base', 'Canvas'),
    primaryColor: read('--paper-sunken', 'Canvas'),
    primaryTextColor: read('--graphite-base', 'CanvasText'),
    primaryBorderColor: read('--graphite-soft', 'GrayText'),
    lineColor: read('--graphite-soft', 'GrayText'),
    fontFamily: read('--font-sans', 'sans-serif'),
  };
}

export function MermaidBlock({ source, bytes, zh }: { readonly source: string; readonly bytes: number; readonly zh?: boolean }) {
  const chinese = useZh(zh);
  const [mode, setMode] = useState<'diagram' | 'source'>('diagram');
  const [svg, setSvg] = useState<string | null>(null);
  const [theme, setTheme] = useState(0);
  useEffect(() => {
    if (typeof document === 'undefined') return undefined;
    const observer = new MutationObserver(() => setTheme((value) => value + 1));
    observer.observe(document.documentElement, { attributes: true, attributeFilter: ['data-theme'] });
    return () => observer.disconnect();
  }, []);
  useEffect(() => {
    let cancelled = false;
    renderMermaidSvg(source, mermaidPaint()).then((value) => { if (!cancelled) setSvg(value); });
    return () => { cancelled = true; };
  }, [source, theme]);
  return (
    <CardChrome
      title={chinese ? '图表' : 'Diagram'}
      tools={<>
        <Segmented
          label={chinese ? '图表或源码' : 'Diagram or source'}
          value={mode}
          onChange={(next) => setMode(next === 'source' ? 'source' : 'diagram')}
          options={[
            { id: 'diagram', label: chinese ? '图表' : 'Diagram' },
            { id: 'source', label: chinese ? '源码' : 'Source' },
          ]}
        />
        <CopyButton text={source} zh={chinese} showLabel className="peer-canvas-action" />
      </>}
      footer={mode === 'diagram' ? (
        <footer className="peer-canvas-footer"><span>{chinese ? `自动适配高度 · ${formatKb(bytes)}` : `Height follows the content · ${formatKb(bytes)}`}</span></footer>
      ) : null}
    >
      {mode === 'source' || !svg
        ? <pre className="peer-canvas-source"><FenceSource content={source} language="mermaid" closed={Boolean(svg) || mode === 'source'} /></pre>
        : <div className="peer-mermaid-stage" data-peer-mermaid dangerouslySetInnerHTML={{ __html: svg }} />}
    </CardChrome>
  );
}

export function MathBlockView({ tex }: { readonly tex: string }) {
  const [html, setHtml] = useState<string | null>(null);
  useEffect(() => {
    let cancelled = false;
    renderKatexHtml(tex, true).then((value) => { if (!cancelled) setHtml(value); });
    return () => { cancelled = true; };
  }, [tex]);
  if (!html) return <pre className="peer-math-fallback">{tex}</pre>;
  return <div className="peer-math-block" data-peer-math dangerouslySetInnerHTML={{ __html: html }} />;
}

export function InlineMathView({ tex }: { readonly tex: string }) {
  const [html, setHtml] = useState<string | null>(null);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    let cancelled = false;
    renderKatexHtml(tex, false).then((value) => {
      if (cancelled) return;
      if (!value) setFailed(true);
      else setHtml(value);
    });
    return () => { cancelled = true; };
  }, [tex]);
  if (failed || !html) return <span data-peer-inline-math="pending">{`$${tex}$`}</span>;
  return <span className="peer-inline-math" dangerouslySetInnerHTML={{ __html: html }} />;
}

export function RichCodeFence({ language, info, content, closed, zh }: {
  readonly language?: string;
  readonly info?: string;
  readonly content: string;
  readonly closed: boolean;
  readonly zh?: boolean;
}) {
  const presentation: CodePresentation = presentCodeFence({ language, info, content, closed });
  if (presentation.kind === 'streaming') return <StreamingFenceNotice code={content} zh={zh} />;
  if (presentation.kind === 'oversize') return <OversizeFence code={content} bytes={presentation.bytes} zh={zh} />;
  if (presentation.kind === 'mermaid') return <MermaidBlock source={content} bytes={presentation.bytes} zh={zh} />;
  if (presentation.kind === 'canvas') {
    const title = language?.toLowerCase() === 'svg' ? 'SVG' : 'HTML';
    return <CanvasPreview html={content} title={title} bytes={presentation.bytes} zh={zh} />;
  }
  return null;
}

export function InlineCanvasPopout({ title, file, html, bytes, onClose, zh }: {
  readonly title: string;
  readonly file?: string;
  readonly html?: string;
  readonly bytes: number;
  readonly onClose: () => void;
  readonly zh: boolean;
}) {
  return (
    <div className="peer-canvas-popout" data-peer-popout>
      <header className="peer-canvas-popout-head">
        <div className="peer-canvas-popout-title">
          <span className="peer-canvas-popout-kicker">{zh ? '工作现场' : 'Work'}</span>
          <span aria-hidden="true">/</span>
          <span>{title}</span>
        </div>
        <button type="button" className="peer-canvas-action" onClick={onClose} aria-label={zh ? '关闭' : 'Close'}>{zh ? '关闭' : 'Close'}</button>
      </header>
      <p className="peer-canvas-popout-note">{zh ? '同一画布直接接力 · 无需重新生成' : 'Same canvas, opened here without rewriting the file'}</p>
      {file ? <span className="peer-canvas-file">{file}</span> : null}
      {html
        ? <CanvasPreview html={html} title={title} file={file} bytes={bytes} poolId={`popout:${title}:${file ?? bytes}`} priority mount="pool" zh={zh} inWorkPanel />
        : file ? <CanvasFileBlock file={file} title={title} zh={zh} inWorkPanel /> : null}
    </div>
  );
}
