import { parseInlineEntityHref } from '@peer-agent/protocol';
import { EntityLinkContext } from './EntityLinkContext';
import { createContext, useContext, useEffect, useState, type ReactNode } from 'react';
import { clientApi } from '../../../clientApi';
import { ImageLightbox } from '../thread/ImageLightbox';
import { useWorkbenchFileActions } from '../../../workbench/WorkbenchContext';
import {
  isLocalImagePath,
  loadLocalImageDataUrl,
} from '../../state/localImagePreview';
import {
  findMarkdownAutolink,
  findMarkdownImage,
  findMarkdownLink,
  parseLocalFileHref,
  safeExternalHref,
} from './inlineMarkdownLinks';
import { STREAMING_LINK_PREFIX } from '../../state/streamingTailStabilizer.ts';
import { DocumentPreviewContext, LocalDocumentRenderingContext } from './DocumentPreviewContext';
import { documentReferenceLocation, documentReferencePath, documentReferencesInText, isGitReferenceContext } from './documentReference';
import { PeerIcon } from '../../../ui/icons';
import { InlineMathView } from './RichMediaBlocks';
import { findInlineMath } from './richMediaPolicy.ts';

/**
 * 透传当前会话的 workspacePath，作为聊天消息内"相对文件路径"的解析基准。
 * 为 null 时，相对路径降级为不可点击的普通 inline code；绝对路径仍可点。
 */
export const WorkspacePathContext = createContext<string | null>(null);

function findSingleStar(text: string, start: number) {
  let index = text.indexOf('*', start);
  while (index >= 0) {
    if (text[index - 1] !== '*' && text[index + 1] !== '*') return index;
    index = text.indexOf('*', index + 1);
  }
  return -1;
}

function tokenTone(openingTag: string) {
  const token = openingTag.match(/colorTokenV2\s*=\s*["']?([A-Za-z0-9_-]+)["']?/i)?.[1] ?? '';
  if (token.includes('red')) return 'red';
  if (token.includes('orange') || token.includes('yellow') || token.includes('warning')) return 'warning';
  if (token.includes('green') || token.includes('success')) return 'success';
  if (token.includes('blue') || token.includes('link')) return 'info';
  return 'default';
}

function findFontToken(text: string, start: number) {
  const match = text.slice(start).match(/<font\b[^>]*>/i);
  if (!match || match.index === undefined) return null;
  return {
    start: start + match.index,
    openingTag: match[0],
    tone: tokenTone(match[0]),
  };
}

/**
 * 解析 inline code 或显式本地链接文本是否像一个文件路径（含可选 :行号 / :行:列 / #L行号 后缀）。
 * 仅在确有路径特征时返回，普通 inline code（如 useState、--flag）返回 null。
 */
export function parseFilePathToken(
  raw: string,
  options?: { readonly allowSpaces?: boolean },
): { path: string; line?: number; isAbsolute: boolean } | null {
  const text = raw.trim();
  if (!text || text.startsWith('-') || /[\u0000-\u001f\u007f<>|;&`$]/.test(text)) return null;
  // 排除 URL / 非盘符协议（http://、file://、javascript:、mailto: 等）
  if (/^[a-z][a-z0-9+.-]*:/i.test(text) && !/^[A-Za-z]:[\\/]/.test(text)) return null;
  if (/^(?:git|pnpm|npm|yarn|bun|node|python\d*|cd|cat|rg|ls|bash|sh|zsh|curl)\s/i.test(text)) return null;

  // 剥离尾部 #L行号(-L行号) 或 :行号 / :行:列
  const hashLineMatch = text.match(/^(.+?)#L(\d+)(?:-L\d+)?$/);
  const lineMatch = hashLineMatch ?? text.match(/^(.+?):(\d+)(?::\d+)?$/);
  const pathPart = lineMatch ? lineMatch[1]! : text;
  const parsedLine = lineMatch ? Number(lineMatch[2]) : undefined;
  const line = parsedLine && Number.isSafeInteger(parsedLine) && parsedLine <= 1_000_000 ? parsedLine : undefined;

  const isWindowsAbs = /^[A-Za-z]:[\\/]/.test(pathPart);
  const isPosixAbs = pathPart.startsWith('/');
  const isHomeAbs = pathPart.startsWith('~/');
  const isAbsolute = isWindowsAbs || isPosixAbs || isHomeAbs;
  const hasExplicitRelPrefix = pathPart.startsWith('./') || pathPart.startsWith('../');
  // 裸相对路径（无 ./ 或 ../ 前缀）只要含 `/` 即视为「候选」，这里只做字符/格式初筛。
  // 是否真的是文件，交由 FilePathCode 的磁盘存在性校验权威判定：git 分支名/仓库名/
  // 版本号（dev/0.0.1、origin/main、org/repo）因磁盘上不存在，不会被升级为可点链接，
  // 无需在此用正则去猜「它像不像文件 / 是不是 git」。
  const looksLikeBareRelPath = pathPart.includes('/');
  const isRelative =
    !isAbsolute && (hasExplicitRelPrefix || looksLikeBareRelPath);

  if (!isAbsolute && !isRelative) return null;
  if (pathPart === '/' || /^[A-Za-z]:[\\/]?$/.test(pathPart)) return null;

  // 空白字符仅允许普通空格，且默认仅在绝对路径、显式 ./ ../ 路径或显式链接目标中放行，
  // 避免把普通带斜杠的 inline code（如 `a / b`）当成文件路径去探盘。
  if (/[\t\r\n]/.test(pathPart)) return null;
  if (pathPart.includes(' ')) {
    if (!options?.allowSpaces && !isAbsolute && !hasExplicitRelPrefix) return null;
    if (!options?.allowSpaces && /\s\/\s/.test(pathPart)) return null;
  }
  if (!options?.allowSpaces && /["'*?]/.test(pathPart)) return null;

  // 至少要有一个路径分隔符
  if (!pathPart.includes('/') && !pathPart.includes('\\')) return null;

  return { path: pathPart, line, isAbsolute };
}

/** 将路径解析为可传给主进程的绝对路径；无法解析（相对路径但无 workspacePath）时返回 null。 */
function resolveAbsolutePath(
  parsed: { path: string; isAbsolute: boolean },
  workspacePath: string | null,
): string | null {
  const { path, isAbsolute } = parsed;
  if (isAbsolute) {
    // ~/ 无法在渲染层安全展开 → 不放行，避免传错路径
    if (path.startsWith('~/')) return null;
    return path;
  }
  if (!workspacePath) return null;
  let rel = path;
  if (rel.startsWith('./')) rel = rel.slice(2);
  const root = workspacePath.replace(/[/\\]+$/, '');
  return `${root}/${rel}`;
}

function FilePathCode({ raw, alt, allowSpaces, children }: { raw: string; alt?: string; allowSpaces?: boolean; children?: ReactNode }) {
  const preview = useContext(DocumentPreviewContext);
  const localDocument = useContext(LocalDocumentRenderingContext);
  const candidate = preview ? documentReferencePath(raw) : null;
  const reference = candidate && preview?.resolve ? preview.resolve(candidate) : candidate;
  const workspacePath = useContext(WorkspacePathContext);
  const files = useWorkbenchFileActions();
  const parsed = parseFilePathToken(raw, allowSpaces ? { allowSpaces: true } : undefined);
  const absPath = parsed ? resolveAbsolutePath(parsed, workspacePath) : null;
  // 透传原始相对路径：当 absPath 在当前 workspace 解析不到时，
  // 主进程可用它跨已知 workspace 回退查找（跨仓库引用场景）。
  const relPath = parsed && !parsed.isAbsolute ? parsed.path : undefined;
  // 路径以「看起来像路径」为前提；最终是否可点取决于 fileExists 结果。
  // 绝对路径即使当前 workspace 未绑定也允许探测（主进程会直接 stat）。
  const canProbe = Boolean(!preview && !localDocument && absPath && (parsed?.isAbsolute || workspacePath));
  const [exists, setExists] = useState<boolean | null>(canProbe ? null : false);
  const [isDir, setIsDir] = useState(false);
  const [previewDataUrl, setPreviewDataUrl] = useState<string | null>(null);
  const [previewOpen, setPreviewOpen] = useState(false);
  const looksLikeImage = Boolean(!localDocument && parsed && isLocalImagePath(parsed.path));

  useEffect(() => {
    if (!canProbe || !absPath) return;
    let cancelled = false;
    clientApi
      .fileExists(absPath, workspacePath ?? undefined, relPath)
      .then((result) => {
        if (cancelled) return;
        setExists(Boolean(result?.exists));
        setIsDir(Boolean(result?.isDir));
      })
      .catch(() => {
        if (!cancelled) setExists(false);
      });
    return () => {
      cancelled = true;
    };
  }, [absPath, canProbe, relPath, workspacePath]);

  // 本地图片路径：存在后按需加载缩略图（ADR 59：不写回会话存储）。
  useEffect(() => {
    if (!looksLikeImage || !absPath || exists !== true || isDir) {
      setPreviewDataUrl(null);
      return;
    }
    let cancelled = false;
    loadLocalImageDataUrl(absPath, workspacePath, relPath).then((dataUrl) => {
      if (!cancelled) setPreviewDataUrl(dataUrl);
    });
    return () => {
      cancelled = true;
    };
  }, [absPath, exists, isDir, looksLikeImage, relPath, workspacePath]);

  const content = children ?? raw;

  if (preview && reference) {
    const line = documentReferenceLocation(raw)?.line;
    const target = line ? `${reference}#L${line}` : reference;
    return <code className="markdown-file-path" role="link" tabIndex={0}
      title={`${preview.label}: ${target}`}
      data-document-preview-open={preview.explicitFilePreview ? reference : undefined}
      onClick={event => { if (window.getSelection()?.type !== 'Range') preview.open(target, event.currentTarget); }}
      onKeyDown={event => { if (event.key === 'Enter' || event.key === ' ') { event.preventDefault(); preview.open(target, event.currentTarget); } }}>
      {content}
    </code>;
  }

  if (preview) return <><code>{content}</code>{candidate && preview.locate ? <button type="button" className="markdown-file-locate"
    title={`${preview.locateLabel ?? 'Find file location'}: ${candidate}`} aria-label={`${preview.locateLabel ?? 'Find file location'}: ${candidate}`}
    onClick={() => { if (window.getSelection()?.type !== 'Range') preview.locate?.(candidate); }}><PeerIcon name="search" size={12} /></button> : null}</>;

  if (!parsed || !absPath) {
    return <code>{content}</code>;
  }

  // 探测中：先以普通 code 呈现，避免闪烁可点样式
  if (exists === null) {
    return <code>{content}</code>;
  }

  // 磁盘上不存在 → 保持普通 inline code 行为
  if (!exists) {
    return <code>{content}</code>;
  }

  const handleOpen = () => {
    if (files) {
      if (isDir) {
        // 目录：打开右侧 Workbench 的「文件」视图并定位/展开到该目录。
        files.revealInFiles(absPath, workspacePath ?? undefined, relPath);
      } else {
        // 文件：打开 Diff 视图。
        files.openDiff(absPath, workspacePath ?? undefined, relPath);
      }
    } else {
      void clientApi.openPath(absPath);
    }
  };

  const title = isDir
    ? `在文件树中定位：${absPath}`
    : looksLikeImage && previewDataUrl
      ? `预览图片：${absPath}`
      : `在 Diff 中打开：${absPath}`;

  if (looksLikeImage && previewDataUrl) {
    return (
      <span className="markdown-local-image">
        <button
          type="button"
          className="markdown-local-image-thumb"
          title={title}
          onClick={() => setPreviewOpen(true)}
        >
          <img src={previewDataUrl} alt={alt || raw} loading="lazy" />
        </button>
        <code
          className="markdown-file-path"
          role="link"
          tabIndex={0}
          title={isDir ? title : `在 Diff 中打开：${absPath}`}
          onClick={handleOpen}
          onKeyDown={(event) => {
            if (event.key === 'Enter' || event.key === ' ') {
              event.preventDefault();
              handleOpen();
            }
          }}
        >
          {content}
        </code>
        {previewOpen ? (
          <ImageLightbox
            source={{ path: absPath, dataUrl: previewDataUrl ?? undefined }}
            isZh={navigator.language.toLowerCase().startsWith('zh')}
            onClose={() => setPreviewOpen(false)}
          />
        ) : null}
      </span>
    );
  }

  return (
    <code
      className="markdown-file-path"
      role="link"
      tabIndex={0}
      title={title}
      onClick={handleOpen}
      onKeyDown={(event) => {
        if (event.key === 'Enter' || event.key === ' ') {
          event.preventDefault();
          handleOpen();
        }
      }}
    >
      {content}
    </code>
  );
}

function MarkdownExternalLink({ href, children }: { readonly href: string; readonly children: ReactNode }) {
  const preview = useContext(DocumentPreviewContext);
  return <a href={href} target="_blank" rel="noreferrer noopener" onClick={event => {
    if (preview?.openUrl && /^https?:\/\//i.test(href) && !event.metaKey && !event.ctrlKey && !event.shiftKey && !event.altKey && event.button === 0) {
      event.preventDefault(); preview.openUrl(href);
    }
  }}>{children}</a>;
}

function MarkdownFileLink({ destination, children }: { readonly destination: string; readonly children: ReactNode }) {
  const preview = useContext(DocumentPreviewContext);
  const entities = useContext(EntityLinkContext);
  if (entities && /^file:/i.test(destination.trim())) return <span>{children}</span>;
  const localFileTarget = parseLocalFileHref(destination);
  const target = localFileTarget ?? destination;
  const valid = preview
    ? Boolean(documentReferencePath(target))
    : Boolean(parseFilePathToken(target, { allowSpaces: true }));
  return valid
    ? <FilePathCode raw={target} allowSpaces>{children}</FilePathCode>
    : <span>{children}</span>;
}

function DocumentReferenceText({ text }: { readonly text: string }) {
  const preview = useContext(DocumentPreviewContext);
  if (!preview) return <>{text}</>;
  return <>{documentReferencesInText(text).map((part, index) => part.path
    ? <FilePathCode key={index} raw={part.text}>{part.text}</FilePathCode> : part.text)}</>;
}

function RemoteMarkdownImage({ url, alt }: { readonly url: string; readonly alt: string }) {
  const preview = useContext(DocumentPreviewContext);
  const localDocument = useContext(LocalDocumentRenderingContext);
  if (localDocument && preview?.remoteImages !== 'link') return <MarkdownExternalLink href={url}><PeerIcon name="globe" size={14} />{alt || url}</MarkdownExternalLink>;
  return preview?.remoteImages === 'link'
    ? <button type="button" className="ui-button is-compact" title={url}
      onClick={() => preview.openUrl?.(url)} disabled={!preview.openUrl}>
      <PeerIcon name="globe" size={14} />{preview.remoteImageLabel ?? 'Open external image'}: {alt}
    </button>
    : <span className="markdown-local-image"><img src={url} alt={alt} /></span>;
}

/**
 * 将纯文本切片中的「绝对本地图片路径」提升为可预览节点；非图片路径保持原样。
 * 仅匹配绝对路径（/… 或 C:\…），避免误伤普通单词。
 */
function pushTextWithBareImagePaths(nodes: ReactNode[], text: string, keyPrefix: string, tokenIndex: number): number {
  // POSIX abs + Windows abs image paths
  const re = /(?:^|[\s(])((?:\/[\w.@+\-]+(?:\/[\w.@+\-]+)*\.(?:png|jpe?g|gif|webp|bmp|svg))|(?:[A-Za-z]:[\\/][\w.@+\-\\/]+\.(?:png|jpe?g|gif|webp|bmp|svg)))(?=$|[\s),.;:!?\]])/gi;
  let last = 0;
  let localIndex = tokenIndex;
  let match: RegExpExecArray | null;
  while ((match = re.exec(text)) !== null) {
    const full = match[0];
    const pathToken = match[1];
    const pathStartInFull = full.indexOf(pathToken);
    const absoluteStart = match.index + pathStartInFull;
    if (absoluteStart > last) {
      nodes.push(text.slice(last, absoluteStart));
    }
    nodes.push(<FilePathCode key={`${keyPrefix}-imgpath-${localIndex}`} raw={pathToken} />);
    localIndex += 1;
    last = absoluteStart + pathToken.length;
  }
  if (last < text.length) {
    nodes.push(text.slice(last));
  } else if (last === 0 && text.length === 0) {
    // nothing
  }
  return localIndex;
}

function renderInlineMarkdown(text: string, keyPrefix: string, offsets?: readonly number[], autoDocuments = true): ReactNode[] {
  const nodes: ReactNode[] = [];
  const mappedText = (start: number, end: number) => {
    const children: ReactNode[] = [];
    pushTextWithBareImagePaths(children, text.slice(start, end), `${keyPrefix}-${start}`, 0);
    const referenced = autoDocuments ? children.map((child, index) => typeof child === 'string' ? <DocumentReferenceText key={index} text={child} /> : child) : children;
    return offsets
      ? <span key={`${keyPrefix}-source-${start}`} data-source-offsets={JSON.stringify(offsets.slice(start, end + 1))}>{referenced}</span>
      : referenced;
  };
  let cursor = 0;
  let tokenIndex = 0;

  while (cursor < text.length) {
    const fontToken = findFontToken(text, cursor);
    const imageToken = findMarkdownImage(text, cursor);
    const linkToken = findMarkdownLink(text, cursor);
    const mathToken = findInlineMath(text, cursor);
    const autolinkToken = autoDocuments ? findMarkdownAutolink(text, cursor) : null;
    const candidates = [
      ...(imageToken ? [{ type: 'image' as const, ...imageToken }] : []),
      ...(linkToken ? [{ type: 'link' as const, ...linkToken }] : []),
      ...(mathToken ? [{ type: 'math' as const, start: mathToken.start, end: mathToken.end, tex: mathToken.tex }] : []),
      { type: 'code' as const, start: text.indexOf('`', cursor), marker: '`' },
      { type: 'strong' as const, start: text.indexOf('**', cursor), marker: '**' },
      { type: 'em' as const, start: findSingleStar(text, cursor), marker: '*' },
      ...(fontToken ? [{ type: 'font' as const, ...fontToken }] : []),
      ...(autolinkToken ? [{ type: 'autolink' as const, ...autolinkToken }] : []),
    ].filter((candidate) => candidate.start >= 0);
    candidates.sort((a, b) => a.start - b.start);
    const next = candidates[0];
    if (!next) {
      nodes.push(mappedText(cursor, text.length));
      break;
    }

    if (next.start > cursor) {
      nodes.push(mappedText(cursor, next.start));
    }
    if (next.type === 'math') {
      nodes.push(<InlineMathView key={`${keyPrefix}-inline-${tokenIndex}`} tex={next.tex} />);
      tokenIndex += 1;
      cursor = next.end;
      continue;
    }
    if (next.type === 'image') {
      const key = `${keyPrefix}-inline-${tokenIndex}`;
      const alt = next.alt.trim() || next.destination;
      const externalHref = safeExternalHref(next.destination);
      const localFileTarget = externalHref ? null : parseLocalFileHref(next.destination);
      const localDestination = localFileTarget ?? next.destination;
      if (externalHref) {
        nodes.push(
          <RemoteMarkdownImage key={key} url={externalHref} alt={alt} />,
        );
      } else if (localFileTarget || parseFilePathToken(localDestination) || isLocalImagePath(localDestination)) {
        nodes.push(
          <FilePathCode key={key} raw={localDestination} alt={alt} allowSpaces={Boolean(localFileTarget)}>
            {alt}
          </FilePathCode>,
        );
      } else {
        nodes.push(<span key={key}>{alt}</span>);
      }
      tokenIndex += 1;
      cursor = next.end;
      continue;
    }
    if (next.type === 'autolink') {
      const key = `${keyPrefix}-inline-${tokenIndex}`;
      if (next.kind === 'external') {
        nodes.push(
          <MarkdownExternalLink key={key} href={next.href}>
            {next.text}
          </MarkdownExternalLink>,
        );
      } else {
        nodes.push(
          <MarkdownFileLink key={key} destination={next.destination}>
            {next.text}
          </MarkdownFileLink>,
        );
      }
      tokenIndex += 1;
      cursor = next.end;
      continue;
    }
    if (next.type === 'link') {
      const key = `${keyPrefix}-inline-${tokenIndex}`;
      const label = renderInlineMarkdown(next.label, `${key}-label`, undefined, false);
      if (next.destination.startsWith(STREAMING_LINK_PREFIX)) {
        nodes.push(<span key={key} className="markdown-streaming-link">{label}</span>);
        tokenIndex += 1;
        cursor = next.end;
        continue;
      }
      const entity = parseInlineEntityHref(next.destination);
      if (entity || /^(?:matter|session|mail|wait|javascript|sidecar|data):/i.test(next.destination.trim())) {
        nodes.push(<EntityLinkContext.Consumer key={key}>{ctx => entity && ctx
          ? <button type="button" className="markdown-entity-link" data-entity-kind={entity.kind} data-entity-id={entity.id}
              onClick={event => ctx.onOpenEntity(entity, event.currentTarget)}>{next.label}</button>
          : <span className="markdown-entity-text">{next.label}</span>}</EntityLinkContext.Consumer>);
        tokenIndex += 1;
        cursor = next.end;
        continue;
      }
      const externalHref = safeExternalHref(next.destination);
      if (externalHref) {
        nodes.push(
          <MarkdownExternalLink key={key} href={externalHref}>
            {label}
          </MarkdownExternalLink>,
        );
      } else {
        nodes.push(<MarkdownFileLink key={key} destination={next.destination}>{label}</MarkdownFileLink>);
      }
      tokenIndex += 1;
      cursor = next.end;
      continue;
    }
    if (next.type === 'font') {
      const contentStart = next.start + next.openingTag.length;
      const contentEnd = text.toLowerCase().indexOf('</font>', contentStart);
      if (contentEnd < 0) {
        nodes.push(text.slice(contentStart));
        break;
      }
      const key = `${keyPrefix}-inline-${tokenIndex}`;
      nodes.push(
        <span key={key} className={`markdown-token markdown-token-${next.tone}`}>
          {renderInlineMarkdown(text.slice(contentStart, contentEnd), key, undefined, autoDocuments)}
        </span>,
      );
      tokenIndex += 1;
      cursor = contentEnd + '</font>'.length;
      continue;
    }

    const contentStart = next.start + next.marker.length;
    const contentEnd = text.indexOf(next.marker, contentStart);
    if (contentEnd < 0) {
      nodes.push(text.slice(next.start));
      break;
    }

    const content = text.slice(contentStart, contentEnd);
    const key = `${keyPrefix}-inline-${tokenIndex}`;
    if (next.type === 'code') {
      nodes.push(autoDocuments && !isGitReferenceContext(text.slice(0, next.start))
        ? <FilePathCode key={key} raw={content} /> : <code key={key}>{content}</code>);
    } else if (next.type === 'strong') {
      nodes.push(<strong key={key}>{renderInlineMarkdown(content, key, offsets?.slice(contentStart, contentEnd + 1), autoDocuments)}</strong>);
    } else {
      nodes.push(<em key={key}>{renderInlineMarkdown(content, key, offsets?.slice(contentStart, contentEnd + 1), autoDocuments)}</em>);
    }
    tokenIndex += 1;
    cursor = contentEnd + next.marker.length;
  }

  return nodes;
}

export function renderInlineLines(text: string, keyPrefix: string, offsets?: readonly number[]) {
  let start = 0;
  return text.split('\n').flatMap((line, index) => {
    const nodes = renderInlineMarkdown(line, `${keyPrefix}-${index}`, offsets?.slice(start, start + line.length + 1));
    start += line.length + 1;
    return index === 0 ? nodes : [<br key={`${keyPrefix}-br-${index}`} />, ...nodes];
  });
}
