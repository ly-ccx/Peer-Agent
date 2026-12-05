import { PeerIcon } from '../../../ui/icons';
/**
 * ImageLightbox —— 统一图片灯箱（全应用唯一实现）。
 *
 * 0.0.14 为消息流 Markdown 图片做了灯箱（缩放 / 在文件管理器中显示 / 复制路径），
 * 聊天附件预览却停留在另一套「图 + 文件名 + 大小」实现。本组件把两者收敛为
 * 同一个可复用 Module：入口只负责「打开一张图片」，能力与样式由这里统一提供。
 *
 * - 数据源用 ImageLightboxSource 表达：path 必备（文件名 / 访达 / 复制路径都依赖它）；
 *   dataUrl 可后到，缺失且 path 为真实路径时按需从主进程加载（ADR 59：不内联整图）。
 * - 样式族沿用 markdown-local-image-lightbox-*（markdown.css），不再有第二套预览样式。
 * - 附件来源请通过 imageLightboxSourceFromAttachment 归一化，避免各入口自拼字段。
 */

import { useEffect, useMemo, useState } from 'react';
import { clientApi } from '../../../clientApi';
import { Overlay } from '../../../app/components/Overlay';
import { formatBytes } from '../../state/format';
import { invalidateLocalImagePreview, loadLocalImageDataUrl } from '../../state/localImagePreview';
import { useResourceActions, useResourceRead } from '../../../ui/resources/useResourceState';
import type { ChatAttachment } from '../../state/types';
import { inputImageReference, loadInputImageDataUrl, type InputImageReference } from '../../state/inputImagePreview';

/** 灯箱数据源：path 必备；name/dataUrl 缺省时组件自行推导或按需加载。 */
export interface ImageLightboxSource {
  /** 本地路径（绝对路径才提供访达 / 复制路径动作）。 */
  readonly path: string;
  /** 展示名；缺省取 path 最后一段。 */
  readonly name?: string;
  /** 已就绪的图片 dataUrl；缺失时按引用或真实路径加载。 */
  readonly dataUrl?: string;
  /** Read a governed historical image by its owning reference, including on retry. */
  readonly load?: () => Promise<string>;
  readonly inputImage?: InputImageReference;
  /** An attachment display name alone must never be interpreted as a path. */
  readonly displayNameOnly?: boolean;
  /** 附加元信息（如附件大小「130.9 KB」），展示在尺寸旁。 */
  readonly sizeLabel?: string;
}

/** 附件 → 灯箱数据源：优先内联图，再用工作区摘要或已有文件路径。 */
export function imageLightboxSourceFromAttachment(attachment: ChatAttachment, workspaceId?: string): ImageLightboxSource {
  const path = attachment.filePath ?? attachment.name;
  return {
    path,
    name: attachment.name,
    dataUrl: attachment.dataUrl,
    inputImage: inputImageReference(attachment, workspaceId),
    displayNameOnly: !attachment.filePath,
    sizeLabel: typeof attachment.size === 'number' ? formatBytes(attachment.size) : undefined,
  };
}

function looksLikeRealPath(path: string): boolean {
  return /^(?:\/|[A-Za-z]:[\\/]|\\\\)/.test(path);
}

/**
 * 暗房式图片查看器：图片带 alpha 感知投影浮在磨砂遮罩上，
 * 底部胶囊工具条提供尺寸、缩放切换、在文件管理器中显示、复制路径与关闭。
 */
export function ImageLightbox({
  source,
  navigation,
  isZh,
  onClose,
}: {
  readonly source: ImageLightboxSource;
  readonly navigation?: { index: number; total: number; go: (index: number) => void };
  readonly isZh: boolean;
  readonly onClose: () => void;
}) {
  useEffect(() => {
    if (!navigation) return;
    function navigate(event: KeyboardEvent) {
      if (!navigation || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
      const step = event.key === 'ArrowLeft' ? -1 : event.key === 'ArrowRight' ? 1 : 0;
      const next = navigation.index + step;
      if (step && next >= 0 && next < navigation.total) { event.preventDefault(); navigation.go(next); }
    }
    window.addEventListener('keydown', navigate);
    return () => window.removeEventListener('keydown', navigate);
  }, [navigation]);
  const fileName = source.name ?? source.path.split(/[\\/]/).pop() ?? source.path;
  const ref = source.inputImage;
  const realPath = !ref && !source.displayNameOnly && looksLikeRealPath(source.path) ? source.path : null;
  const identity = useMemo(() => ({ path: source.path, dataUrl: source.dataUrl, load: source.load, realPath,
    workspaceId: ref?.workspaceId, digest: ref?.blobDigest, mime: ref?.mimeType }),
  [source.path, source.dataUrl, source.load, realPath, ref?.workspaceId, ref?.blobDigest, ref?.mimeType]);
  const [attempt, setAttempt] = useState(0);
  const retrySource = useMemo(() => ({ skipInline: false }), [identity]);
  const image = useResourceRead(identity, async () => {
    const url = (!retrySource.skipInline && source.dataUrl) ||
      (source.load ? await source.load() : ref ? await loadInputImageDataUrl(ref) : realPath ? await loadLocalImageDataUrl(realPath) : null);
    if (!url?.startsWith('data:image/')) throw Error('IMAGE_UNAVAILABLE');
    return url;
  });
  const actions = useResourceActions(identity);
  const [zoomed, setZoomed] = useState(false);
  const [decodeFailed, setDecodeFailed] = useState(false);
  const [dims, setDims] = useState<{ w: number; h: number } | null>(null);
  const src = image.value;
  const copied = actions.get('copy').confirmed;
  useEffect(() => { setAttempt(0); setZoomed(false); setDims(null); setDecodeFailed(false); }, [identity]);
  const retry = () => {
    retrySource.skipInline = Boolean(source.load || ref || realPath);
    if (realPath) invalidateLocalImagePreview(realPath);
    setDecodeFailed(false); setDims(null); setZoomed(false); setAttempt(value => value + 1);
    void image.reload();
  };
  const reveal = () => actions.run('reveal', async () => {
    if (!realPath) return;
    const result = await clientApi.openPath(realPath, undefined, { mode: 'reveal' });
    if (!result.ok) throw Error('OPEN_FAILED');
  });
  const zoomLabel = zoomed
    ? (isZh ? '适应窗口' : 'Fit to window')
    : (isZh ? '查看原始尺寸' : 'View actual size');

  const handleCopyPath = () => {
    if (realPath) void actions.run('copy', () => navigator.clipboard.writeText(realPath));
  };

  const dimsLabel = dims ? (isZh ? `${dims.w} × ${dims.h}` : `${dims.w} × ${dims.h}`) : null;

  return (
    <Overlay
      ariaLabel={isZh ? '图片预览' : 'Image preview'}
      backdropClassName="markdown-local-image-lightbox"
      panelClassName={`markdown-local-image-lightbox-panel${zoomed ? ' is-zoomed' : ''}`}
      onClose={onClose}
    >
      {({ requestClose }) => (
        <>
          <div className="markdown-local-image-lightbox-stage">
            {src && !image.loading && !decodeFailed && !image.error ? (
              <img
                key={attempt}
                src={src}
                alt={fileName}
                draggable={false}
                title={zoomLabel}
                onClick={() => setZoomed((value) => !value)}
                onError={() => { setDecodeFailed(true); setDims(null); setZoomed(false); }}
                onLoad={(event) => {
                  const img = event.currentTarget;
                  setDims({ w: img.naturalWidth, h: img.naturalHeight });
                }}
              />
            ) : (
              <div className="markdown-local-image-lightbox-pending" role={image.error || decodeFailed ? 'alert' : 'status'}>
                <p>{image.error || decodeFailed
                  ? (isZh ? '图片不可用：读取或解码失败，原附件仍保留。' : 'Image unavailable: reading or decoding failed. The original attachment is preserved.')
                  : (isZh ? '加载中…' : 'Loading…')}</p>
                {image.error || decodeFailed ? <button type="button" className="ui-button" onClick={retry}>{isZh ? '重新加载' : 'Load again'}</button> : null}
              </div>
            )}
          </div>
          {actions.get('copy').error || actions.get('reveal').error ? <p className="markdown-local-image-lightbox-pending" role="alert">
            {isZh ? '操作未确认。可再次复制，或检查文件路径后重试打开。' : 'Operation not confirmed. Copy again, or check the path before opening again.'}
          </p> : null}
          <div className="markdown-local-image-lightbox-bar">
            <div className="markdown-local-image-lightbox-info">
              <span className="markdown-local-image-lightbox-name">{fileName}</span>
              <span className="markdown-local-image-lightbox-path" title={realPath ?? fileName}>
                <bdi>{realPath ?? fileName}</bdi>
              </span>
            </div>
            <div className="markdown-local-image-lightbox-actions">
              {navigation && navigation.total > 1 && <>
                <button type="button" aria-label={isZh ? '上一张' : 'Previous image'} disabled={navigation.index === 0}
                  onClick={() => navigation.go(navigation.index - 1)}><PeerIcon name="chevronLeft" size={15} /></button>
                <span aria-live="polite">{navigation.index + 1} / {navigation.total}</span>
                <button type="button" aria-label={isZh ? '下一张' : 'Next image'} disabled={navigation.index + 1 === navigation.total}
                  onClick={() => navigation.go(navigation.index + 1)}><PeerIcon name="chevronRight" size={15} /></button>
              </>}
              {source.sizeLabel ? (
                <span className="markdown-local-image-lightbox-dims">{source.sizeLabel}</span>
              ) : null}
              {dimsLabel ? (
                <span className="markdown-local-image-lightbox-dims">{dimsLabel}</span>
              ) : null}
              <button
                type="button"
                title={zoomLabel}
                disabled={!dims}
                aria-label={zoomLabel}
                onClick={() => setZoomed((value) => !value)}
              >
                {zoomed ? (
                  <PeerIcon name="zoomOut" size={15} />
                ) : (
                  <PeerIcon name="zoomIn" size={15} />
                )}
              </button>
              {realPath ? (
                <button
                  type="button"
                  title={isZh ? '在文件管理器中显示' : 'Reveal in file manager'}
                  aria-label={isZh ? '在文件管理器中显示' : 'Reveal in file manager'}
                  disabled={actions.get('reveal').pending}
                  onClick={() => void reveal()}
                >
                  <PeerIcon name="folder" size={15} />
                </button>
              ) : null}
              {realPath ? (
                <button
                  type="button"
                  title={copied ? (isZh ? '已复制' : 'Copied') : (isZh ? '复制路径' : 'Copy path')}
                  aria-label={copied ? (isZh ? '已复制' : 'Copied') : (isZh ? '复制路径' : 'Copy path')}
                  disabled={actions.get('copy').pending}
                  onClick={handleCopyPath}
                >
                  {copied ? (
                    <PeerIcon name="check" size={15} />
                  ) : (
                    <PeerIcon name="copy" size={15} />
                  )}
                </button>
              ) : null}
              <span className="markdown-local-image-lightbox-divider" aria-hidden="true" />
              <button
                type="button"
                title={isZh ? '关闭预览' : 'Close preview'}
                aria-label={isZh ? '关闭预览' : 'Close preview'}
                onClick={requestClose}
              >
                <PeerIcon name="close" size={15} />
              </button>
            </div>
          </div>
        </>
      )}
    </Overlay>
  );
}
