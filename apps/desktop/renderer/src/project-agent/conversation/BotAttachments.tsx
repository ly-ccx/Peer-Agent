import { memo, useEffect, useMemo, useState } from 'react';
import { getCachedAttachmentThumb, invalidateAttachmentThumb, loadAttachmentThumb } from '../../chat/state/attachmentThumbCache';
import { inputImageReference, loadInputImageDataUrl } from '../../chat/state/inputImagePreview';
import { useResourceRead } from '../../ui/resources/useResourceState';
import type { ChatAttachment } from '../../chat/state/types';
import { ImageLightbox, imageLightboxSourceFromAttachment } from '../../chat/components/thread/ImageLightbox';
import { getCachedLocalImageDataUrl, loadLocalImageDataUrl } from '../../chat/state/localImagePreview';
import { Overlay } from '../../app/components/Overlay';
import { formatBytes } from '../../chat/state/format';
import { PeerIcon } from '../../ui/icons';
import type { I18nRuntime } from '@peer-agent/i18n';

interface BotImageThumbnailProps {
  readonly attachmentId: string;
  readonly name: string;
  readonly size: number;
  readonly dataUrl?: string;
  readonly blobDigest?: string;
  readonly mimeType: string;
  readonly filePath?: string;
  readonly workspaceId?: string;
  readonly loadingLabel: string;
  readonly eager: boolean;
}

const BotImageThumbnail = memo(function BotImageThumbnail({
  attachmentId,
  name,
  size,
  dataUrl,
  blobDigest,
  mimeType,
  filePath: itemFilePath,
  workspaceId,
  loadingLabel,
  eager,
}: BotImageThumbnailProps) {
  const ref = useMemo(
    () => (workspaceId && blobDigest
      ? inputImageReference({ id: attachmentId, kind: 'image', name, size, mimeType, blobDigest }, workspaceId)
      : undefined),
    [attachmentId, name, size, mimeType, blobDigest, workspaceId],
  );
  const filePath = ref ? undefined : itemFilePath;
  const identity = useMemo(() => ({ workspaceId, digest: blobDigest, mime: mimeType, filePath }),
    [workspaceId, blobDigest, mimeType, filePath]);
  const cached = filePath ? getCachedLocalImageDataUrl(filePath) : null;
  const shouldLoad = !dataUrl && !cached && Boolean(ref || filePath);
  const image = useResourceRead(identity,
    () => ref ? loadInputImageDataUrl(ref) : filePath ? loadLocalImageDataUrl(filePath) : Promise.resolve(null), shouldLoad);
  const [brokenSrc, setBrokenSrc] = useState<string | null>(null);
  const src = dataUrl || cached || image.value || null;
  const cachedThumb = src ? getCachedAttachmentThumb(attachmentId, src) : null;
  const [thumbEntry, setThumbEntry] = useState<{ readonly source: string; readonly thumbnail: string } | null>(
    () => (src && cachedThumb ? { source: src, thumbnail: cachedThumb } : null),
  );
  const [thumbFailedSource, setThumbFailedSource] = useState<string | null>(null);

  useEffect(() => {
    if (!src) {
      setThumbEntry(null);
      return;
    }
    const hit = getCachedAttachmentThumb(attachmentId, src);
    if (hit) {
      setThumbEntry((prev) => (prev?.source === src && prev.thumbnail === hit ? prev : { source: src, thumbnail: hit }));
      return;
    }
    let cancelled = false;
    void loadAttachmentThumb(attachmentId, src).then((thumbnail) => {
      if (!cancelled) setThumbEntry({ source: src, thumbnail });
    });
    return () => {
      cancelled = true;
    };
  }, [attachmentId, src]);

  const resolvedThumb = src && thumbFailedSource !== src
    ? (cachedThumb ?? (thumbEntry?.source === src ? thumbEntry.thumbnail : null))
    : null;
  const displaySrc = resolvedThumb || src;

  if (displaySrc && brokenSrc !== displaySrc) {
    const syncDecode = eager || Boolean(resolvedThumb);
    return (
      <img
        src={displaySrc}
        alt={name}
        loading={syncDecode ? 'eager' : 'lazy'}
        decoding={syncDecode ? 'sync' : 'async'}
        draggable={false}
        onError={() => {
          if (src && displaySrc !== src) {
            invalidateAttachmentThumb(attachmentId);
            setThumbFailedSource(src);
            return;
          }
          setBrokenSrc(displaySrc);
        }}
      />
    );
  }
  if (shouldLoad && !image.loaded && !image.error) {
    return <span className="bot-attachment-meta" role="status"><span>{name}</span><small>{loadingLabel}</small></span>;
  }
  return <><PeerIcon name="fileText" size={20} /><span className="bot-attachment-meta">
    <span title={name}>{name}</span>
    <small>{formatBytes(size)}</small>
  </span></>;
});

/** Drafts and durable messages share one preview; metadata never implies an available body. */
export const BotAttachments = memo(function BotAttachments({ attachments, workspaceId, i18n, onRemove }: {
  readonly attachments: readonly ChatAttachment[];
  readonly workspaceId?: string;
  readonly i18n: I18nRuntime;
  readonly onRemove?: (id: string) => void;
}) {
  const [preview, setPreview] = useState<ChatAttachment | null>(null);
  const loadingLabel = i18n.t('resources.loading');
  const eager = Boolean(onRemove);
  return <>
    <div className="bot-attachments">
      {attachments.map(item => <div className={`bot-attachment ${item.kind}`} key={item.id}>
        <button type="button" className={item.kind === 'image' ? 'bot-attachment-image' : 'bot-attachment-preview'}
          aria-label={`${i18n.t('projectAgent.chat.previewAttachment')} ${item.name}`} onClick={() => setPreview(item)}>
          {item.kind === 'image'
            ? <BotImageThumbnail
                attachmentId={item.id}
                name={item.name}
                size={item.size}
                dataUrl={item.dataUrl}
                blobDigest={item.blobDigest}
                mimeType={item.mimeType}
                filePath={item.filePath}
                workspaceId={workspaceId}
                loadingLabel={loadingLabel}
                eager={eager}
              />
            : <><PeerIcon name="fileText" size={20} /><span className="bot-attachment-meta">
              <span title={item.name}>{item.name}</span>
              <small>{item.kind === 'unsupported' ? i18n.t('projectAgent.chat.attachmentMetadataOnly') : formatBytes(item.size)}</small>
            </span></>}
        </button>
        {onRemove ? <button type="button" className="bot-attachment-remove" aria-label={`${i18n.t('projectAgent.chat.removeAttachment')} ${item.name}`}
          onClick={event => {
            const container = event.currentTarget.closest('.bot-attachments');
            const next = event.currentTarget.closest('.bot-attachment')?.nextElementSibling?.querySelector<HTMLButtonElement>('button')
              ?? event.currentTarget.closest('.bot-attachment')?.previousElementSibling?.querySelector<HTMLButtonElement>('button')
              ?? container?.closest('.bot-composer')?.querySelector<HTMLTextAreaElement>('textarea');
            next?.focus({ preventScroll: true }); onRemove(item.id);
          }}><PeerIcon name="close" size={12} /></button> : null}
      </div>)}
    </div>
    {preview?.kind === 'image' ? <ImageLightbox key={preview.id} source={imageLightboxSourceFromAttachment(preview, workspaceId)}
      isZh={i18n.locale.startsWith('zh')} onClose={() => setPreview(null)} /> : preview ? <Overlay
      ariaLabel={i18n.t('resources.attachmentText')} panelClassName="bot-attachment-text-preview" onClose={() => setPreview(null)}>
      {({ requestClose }) => <section><header><h2>{preview.name}</h2><button type="button" className="ui-button" onClick={requestClose}>{i18n.t('resources.close')}</button></header>
        <p>{i18n.t('resources.previewOnly')}</p>
        {preview.kind === 'text' && typeof preview.text === 'string' ? <pre tabIndex={0}>{preview.text}</pre> : <p role="status">{i18n.t('resources.previewUnavailable')}</p>}
      </section>}
    </Overlay> : null}
  </>;
});
