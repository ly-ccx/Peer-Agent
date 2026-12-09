import type { I18nRuntime } from '@peer-agent/i18n';
import { CraftedObjectIcon, PeerIcon, resolveCraftedObjectKind } from '../../ui/icons';
import type { PageArtifactCard } from '../state/botConversationState';
import '../styles/page-artifact-card.css';

export function pageArtifactsFrom(messages: readonly { readonly meta?: { readonly pageArtifacts?: readonly PageArtifactCard[] } }[]): PageArtifactCard[] {
  const byId = new Map<string, PageArtifactCard>();
  for (const message of messages) {
    for (const artifact of message.meta?.pageArtifacts ?? []) {
      const previous = byId.get(artifact.pageId);
      if (!previous || artifact.revision >= previous.revision) byId.set(artifact.pageId, artifact);
    }
  }
  return [...byId.values()];
}

function subtitle(artifact: PageArtifactCard, zh: boolean) {
  const kind = artifact.format === 'html_canvas' ? (zh ? 'HTML 画布' : 'HTML canvas') : (zh ? 'Markdown 文档' : 'Markdown document');
  const action = artifact.action === 'updated' ? (zh ? '已更新' : 'Updated') : (zh ? '已创建' : 'Created');
  return `${kind} · ${action} · v${artifact.revision}`;
}

export function PageArtifactCards({ artifacts, i18n, onOpen }: {
  readonly artifacts: readonly PageArtifactCard[];
  readonly i18n: I18nRuntime;
  readonly onOpen?: (pageId: string) => void;
}) {
  if (!artifacts.length) return null;
  const zh = i18n.locale.startsWith('zh');
  const open = zh ? '打开' : 'Open';
  return <div className="bot-page-cards">
    {artifacts.map(artifact => <button key={artifact.pageId} type="button" className="bot-page-card" data-page-id={artifact.pageId}
      aria-label={`${artifact.title}，${open}`} onClick={() => onOpen?.(artifact.pageId)}>
      <CraftedObjectIcon kind={resolveCraftedObjectKind(artifact.title, artifact.format)} size={28} />
      <span className="bot-page-card-copy">
        <span className="bot-page-card-title">{artifact.title}</span>
        <span className="bot-page-card-meta">{subtitle(artifact, zh)}</span>
      </span>
      <span className="bot-page-card-open">{open}<PeerIcon name="chevronRight" size={13} /></span>
    </button>)}
  </div>;
}
