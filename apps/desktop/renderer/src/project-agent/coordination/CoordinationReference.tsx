import { useRef, useState } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import type { BotDocumentReference, CoordinationArtifactRef, WorkSessionDeliveryBinding } from '@peer-agent/protocol';
import { clientApi } from '../../clientApi';
import { PeerIcon } from '../../ui/icons';
import { coordinationText } from './coordinationI18n';

type ReferencePreview = { kind: 'text'; text: string }
  | { kind: 'directory'; entries: readonly { name: string; isDir: boolean }[] }
  | { kind: 'image'; dataUrl: string };

async function readReference(workspaceId: string, sessionId: string, ref: CoordinationArtifactRef): Promise<ReferencePreview | null> {
  const result = await clientApi.projectAgentGetSession({ sessionId });
  const session = result.session as {
    workspaceId?: string; sessionId?: string; planId?: string; deliveryBinding?: WorkSessionDeliveryBinding;
  } | undefined;
  if (!result.ok || session?.workspaceId !== workspaceId || session.sessionId !== sessionId || !session.planId) return null;
  const task = { sessionId, planId: session.planId };
  if (ref.kind === 'workspace_path') {
    let reference: BotDocumentReference = { workspaceId, task, path: ref.path };
    // A non-isolated run used the registered project root. Its live references
    // can use that exact scope even when the run has no historical Git binding.
    const binding = session.deliveryBinding;
    if (binding?.executionIsolation === 'none' && !binding.baseCommit) {
      const bot = await clientApi.projectAgentGet({ workspaceId });
      if (!bot.ok || !bot.path || bot.path !== binding.targetWorkspacePath) return null;
      const root = await clientApi.readFile('', undefined, undefined, {
        workspaceId, path: '.', kind: 'directory', metadataOnly: true,
      });
      if (!root.ok || !root.resolvedPath) return null;
      reference = { workspaceId, path: `${root.resolvedPath}/${ref.path}` };
    }
    const file = await clientApi.readFile('', undefined, undefined, reference);
    if (file.ok) return { kind: 'text', text: file.content };
    if (file.status === 'not_file') {
      const directory = await clientApi.readDir('', undefined, undefined, { ...reference, kind: 'directory' });
      if (directory.ok) return { kind: 'directory', entries: directory.entries };
    }
    if (file.status === 'binary') {
      const image = await clientApi.readImageDataUrl('', undefined, undefined, reference);
      if (image.ok) return { kind: 'image', dataUrl: image.dataUrl };
    }
    return null;
  }
  const evidence = await clientApi.projectAgentReadEvidence({ evidenceRef: ref.ref, context: { workspaceId, task } });
  return evidence.ok && evidence.deliveryStatus !== 'scope_denied' ? { kind: 'text', text: evidence.summary ?? '' } : null;
}

export function CoordinationReference({ workspaceId, sessionId, reference, i18n }: {
  readonly workspaceId: string;
  readonly sessionId: string;
  readonly reference: CoordinationArtifactRef;
  readonly i18n: I18nRuntime;
}) {
  const readInProgress = useRef(false);
  const [content, setContent] = useState<ReferencePreview | null>();
  const [pending, setPending] = useState(false);

  async function open() {
    if (readInProgress.current) return;
    if (content !== undefined) {
      setContent(undefined);
      return;
    }
    readInProgress.current = true;
    setPending(true);
    const body = await readReference(workspaceId, sessionId, reference).catch(() => null);
    setContent(body);
    setPending(false);
    readInProgress.current = false;
  }

  if (content === null) return <span className="bot-coordination-ref-unavailable">{coordinationText(i18n, 'projectAgent.coordination.unavailableRef')}</span>;
  return <div className="bot-coordination-reference">
    <button className="ui-button" type="button" aria-expanded={content !== undefined} aria-busy={pending} onClick={() => void open()}>
      <PeerIcon name="fileText" size={13} />
      {reference.kind === 'workspace_path' ? reference.path : coordinationText(i18n, 'projectAgent.coordination.evidenceRef')}
    </button>
    {content?.kind === 'text' && <pre tabIndex={0}>{content.text || i18n.t('projectAgent.evidence.emptyOutput')}</pre>}
    {content?.kind === 'directory' && <ul>
      {content.entries.map(entry => <li key={entry.name}>{entry.name}{entry.isDir ? '/' : ''}</li>)}
    </ul>}
    {content?.kind === 'image' && <img src={content.dataUrl} alt={reference.kind === 'workspace_path' ? reference.path : ''} />}
  </div>;
}
