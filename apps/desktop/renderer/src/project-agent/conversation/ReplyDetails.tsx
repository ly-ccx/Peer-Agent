import { useProjection } from '../state/useBotProjection';
import type { I18nRuntime } from '@peer-agent/i18n';
import type { ConversationDisplayRow } from '../state/botConversationState';
import { replyWork, type BotWorkIndex } from '../state/botWorkState';
import { ReplyDetailsContext } from './ReplyContext';
import { BotProcess, type ProcessDisclosure } from './BotProcess';
import { CardDiagnostics } from './CardView';
import { DelegatedWork } from './DelegatedWork';
/** Uses the same live/history projection as the chat; it has no execution path. */
export function ReplyDetails({ row, segments, earlier = false, onLoadEarlier, loading = false, workspaceId, botName, workspacePath, workIndex, i18n, onOpenWork, disclosure }: {
  readonly row: ConversationDisplayRow | undefined;
  readonly segments?: readonly Exclude<ConversationDisplayRow, { type: 'separator' }>[];
  readonly earlier?: boolean;
  readonly onLoadEarlier?: () => void;
  readonly loading?: boolean;
  readonly workspaceId: string; readonly botName: string; readonly workIndex: BotWorkIndex;
  readonly workspacePath?: string;
  readonly i18n: I18nRuntime;
  readonly onOpenWork: (id: string) => void;
  readonly disclosure: ProcessDisclosure;
}) {
  const projection = useProjection();
  if (loading) return <p className="bot-reply-details-note" role="status">{i18n.t('projectAgent.background.loading')}</p>;
  if (!row || row.type === 'separator') return <p className="bot-reply-details-note">{i18n.t('projectAgent.chat.context.unavailable')}</p>;
  const message = row.type === 'message' ? row.message : undefined;
  const work = replyWork(message ?? { sources: [], marks: [], meta: {}, replyTo: row.activity?.replyTo ?? [] }, workIndex);
  const diagnosticCards = projection ? [] : message?.cards.filter(card => card.kind === 'agent_unavailable' && card.content) ?? [];
  return <div className="bot-reply-details" data-reply-id={message?.id ?? row.activity?.turnId}>
    <BotProcess row={row} segments={segments} earlier={earlier} onLoadEarlier={onLoadEarlier} botName={botName} workspacePath={workspacePath} i18n={i18n} disclosure={disclosure} />
    <ReplyDetailsContext key={message?.id ?? row.activity?.turnId} workspaceId={workspaceId} message={message} i18n={i18n}>
      {work.length ? <section className="bot-trace-card bot-reply-work-section" aria-label={i18n.t('projectAgent.chat.work.heading')}>
        <h3>{i18n.t('projectAgent.chat.work.heading')}</h3>
        <DelegatedWork rows={work} botName={botName} i18n={i18n} onOpen={onOpenWork} disclosure={disclosure} />
      </section> : null}
      {message?.meta.continuityUnavailable ? <p className="bot-reply-details-note">{i18n.t('projectAgent.chat.continuityUnavailable')}</p> : null}
      {diagnosticCards.length ? <CardDiagnostics cards={diagnosticCards} i18n={i18n} /> : null}
    </ReplyDetailsContext>
  </div>;
}
