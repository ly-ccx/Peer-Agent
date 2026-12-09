import { useEffect, useMemo, useRef } from 'react';
import {
  CANVAS_BYTE_LIMIT,
  INLINE_CANVAS_SANDBOX,
  buildInlineCanvasSrcdoc,
  readHostThemeCss,
  utf8ByteLength,
} from '../../chat/components/markdown/richMediaPolicy';
import { basename } from './fileTypes';
import { SourceViewer } from './SourceViewer';
import './html-document-preview.css';

interface HtmlDocumentPreviewProps {
  readonly content: string;
  readonly path: string;
  readonly isZh?: boolean;
}

/**
 * 资源工作台的 HTML 正文。沙箱令牌、CSP 与字节上限全部来自会话画布策略，
 * 这里只负责铺满阅读区，不另开执行通道。
 */
export function HtmlDocumentPreview({ content, path, isZh = false }: HtmlDocumentPreviewProps) {
  const frameRef = useRef<HTMLIFrameElement>(null);
  const token = useRef(typeof crypto !== 'undefined' && 'randomUUID' in crypto ? crypto.randomUUID() : `peer-${Math.random().toString(36).slice(2)}`).current;
  const empty = content.trim() === '';
  const oversize = !empty && utf8ByteLength(content) > CANVAS_BYTE_LIMIT;
  const limitKb = CANVAS_BYTE_LIMIT / 1024;
  const srcdoc = useMemo(() => {
    if (empty || oversize) return '';
    const theme = typeof document === 'undefined' ? ':root{color-scheme:light}' : readHostThemeCss();
    return buildInlineCanvasSrcdoc(content, token, theme);
  }, [content, empty, oversize, token]);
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
    if (empty || oversize || typeof document === 'undefined') return undefined;
    const root = document.documentElement;
    const observer = new MutationObserver(pushTheme);
    observer.observe(root, { attributes: true, attributeFilter: ['data-theme'] });
    return () => observer.disconnect();
  }, [empty, oversize, token, srcdoc]);

  if (empty) {
    return <div className="html-document-preview is-fallback">
      <div className="workbench-empty-hint workbench-diff-status">{isZh ? '文件为空。' : 'The file is empty.'}</div>
    </div>;
  }
  if (oversize) {
    return <div className="html-document-preview is-fallback">
      <p className="resource-adapter-notice" role="status">{isZh
        ? `HTML 文件超过 ${limitKb} KB 沙箱预览上限，已按只读源码显示。`
        : `This HTML file exceeds the ${limitKb} KB sandbox preview limit and is shown as read-only source.`}</p>
      <SourceViewer content={content} language="html" isZh={isZh} emptyLabel={isZh ? '文件为空。' : 'The file is empty.'} />
    </div>;
  }
  return <div className="html-document-preview">
    <iframe
      ref={frameRef}
      title={basename(path) || 'HTML'}
      sandbox={INLINE_CANVAS_SANDBOX}
      referrerPolicy="no-referrer"
      srcDoc={srcdoc}
      data-peer-html-preview="sandbox"
      onLoad={pushTheme}
    />
  </div>;
}
