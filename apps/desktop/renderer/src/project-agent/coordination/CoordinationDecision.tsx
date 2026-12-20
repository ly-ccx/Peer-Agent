import { useEffect, useId, useRef, useState } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import type { CoordinationDecisionCard } from '@peer-agent/protocol';
import { useCompositionGuard } from '../../app/hooks/useCompositionGuard';
import { clientApi } from '../../clientApi';
import { PeerIcon } from '../../ui/icons';
import { coordinationText } from './coordinationI18n';
import type { ParentCoordinationWait } from './coordinationProjection';
import './coordination.css';

type Action = { actionKind: 'answer'; chosenOptionId: string }
  | { actionKind: 'answer'; freeText: string }
  | { actionKind: 'cancel' };

interface CoordinationDecisionProps {
  readonly workspaceId: string;
  readonly card?: CoordinationDecisionCard;
  readonly blockedReason?: ParentCoordinationWait;
  readonly available: boolean;
  readonly i18n: I18nRuntime;
  readonly refresh: () => void;
}

export function CoordinationDecision({ workspaceId, card, blockedReason, available, i18n, refresh }: CoordinationDecisionProps) {
  const [receipt, setReceipt] = useState<{ requestId: string; pending: boolean }>();
  const awaitingDelivery = blockedReason === 'parent_decision_pending_delivery';
  const ownCard = card && receipt?.requestId === card.requestId;
  useEffect(() => {
    if (receipt?.pending && (!card || card.requestId !== receipt.requestId)) {
      setReceipt(current => current === receipt ? { ...receipt, pending: false } : current);
    }
  }, [card, receipt]);
  if (!available) return null;
  if (awaitingDelivery || (receipt?.pending && ownCard)) {
    return <p className="bot-coordination-handoff" role="status"><PeerIcon name="check" size={15} />
      {coordinationText(i18n, 'projectAgent.coordination.handingOff')}</p>;
  }
  if (!card || ownCard) return null;
  return <DecisionCard key={JSON.stringify([workspaceId, card.requestId, card.revision])}
    workspaceId={workspaceId} card={card} i18n={i18n} refresh={refresh}
    onSubmitted={() => setReceipt({ requestId: card.requestId, pending: true })} />;
}

function DecisionCard({ workspaceId, card, i18n, refresh, onSubmitted }: {
  readonly workspaceId: string;
  readonly card: CoordinationDecisionCard;
  readonly i18n: I18nRuntime;
  readonly refresh: () => void;
  readonly onSubmitted: () => void;
}) {
  const titleId = useId();
  const input = useRef<HTMLTextAreaElement>(null);
  const live = useRef(false);
  const busy = useRef(false);
  const attempt = useRef<{ action: Action; inputId: string } | null>(null);
  const composition = useCompositionGuard();
  const [draft, setDraft] = useState('');
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string>();

  useEffect(() => {
    live.current = true;
    return () => { live.current = false; };
  }, []);

  async function submit(action: Action) {
    if (busy.current || error === 'coordination_request_stale') return;
    busy.current = true;
    setSubmitting(true);
    setError(undefined);
    if (JSON.stringify(attempt.current?.action) !== JSON.stringify(action)) {
      attempt.current = { action, inputId: crypto.randomUUID() };
    }
    const { inputId } = attempt.current!;
    const result = await clientApi.projectAgentSubmitCoordinationDecision({
      workspaceId, requestId: card.requestId, expectedRevision: card.revision, inputId, ...action,
    }).catch(() => ({ ok: false, code: 'coordination_unavailable' }) as const);
    if (!live.current) return;
    if (result.ok) {
      attempt.current = null;
      setDraft('');
      onSubmitted();
      refresh();
      return;
    }
    if (result.code !== 'coordination_unavailable') attempt.current = null;
    setError(result.code);
    setSubmitting(false);
    busy.current = false;
    if (result.code === 'coordination_request_stale') refresh();
  }

  function submitDraft() {
    const freeText = draft.trim();
    if (freeText && !composition.active()) void submit({ actionKind: 'answer', freeText });
  }

  const stale = error === 'coordination_request_stale';
  const disabled = stale || submitting;
  const recommendation = card.options.find(option => option.actionKind === 'answer' && option.recommended);
  return <section className="bot-coordination-decision" aria-labelledby={titleId} aria-busy={submitting}
    data-request-id={card.requestId}>
    <div className="bot-coordination-card-label"><PeerIcon name="info" size={15} />{coordinationText(i18n, 'projectAgent.coordination.needsYou')}</div>
    <h3 id={titleId}>{card.question}</h3>
    <dl className="bot-coordination-context">
      {card.context && <div><dt>{coordinationText(i18n, 'projectAgent.coordination.context')}</dt><dd>{card.context}</dd></div>}
      <div><dt>{coordinationText(i18n, 'projectAgent.coordination.rationale')}</dt><dd>{card.parentRationale}</dd></div>
    </dl>
    {card.recentQuestions?.length ? <div className="bot-coordination-recent">
      <h4>{coordinationText(i18n, 'projectAgent.coordination.recent')}</h4>
      <ol>{card.recentQuestions.map(({ question, answer }, index) => <li key={index}><strong>{question}</strong><p>{answer}</p></li>)}</ol>
    </div> : null}
    <div className="bot-coordination-actions">
      {card.options.map(option => <button type="button" className="ui-button" data-action={option.actionKind}
        key={option.actionKind === 'answer' ? `answer:${option.id}` : option.actionKind} disabled={disabled}
        title={option.actionKind === 'answer' ? option.summary : undefined}
        onClick={() => {
          if (option.actionKind === 'answer') void submit({ actionKind: 'answer', chosenOptionId: option.id });
          if (option.actionKind === 'free_text') input.current?.focus();
          if (option.actionKind === 'cancel') void submit({ actionKind: 'cancel' });
        }}>
        {option.actionKind === 'answer' ? option.label : coordinationText(i18n, option.actionKind === 'cancel'
          ? 'projectAgent.coordination.cancel' : 'projectAgent.coordination.addDetails')}
        {option === recommendation && <span className="bot-coordination-recommended">{coordinationText(i18n, 'projectAgent.coordination.recommended')}</span>}
      </button>)}
    </div>
    <form className="bot-coordination-reply" onSubmit={event => { event.preventDefault(); submitDraft(); }}>
      <textarea ref={input} rows={2} value={draft} disabled={disabled} maxLength={16000}
        aria-label={coordinationText(i18n, 'projectAgent.coordination.reply')}
        placeholder={coordinationText(i18n, 'projectAgent.coordination.reply')}
        onChange={event => setDraft(event.target.value)}
        onCompositionStart={event => composition.start(event.currentTarget)}
        onCompositionEnd={event => composition.end(event.currentTarget)}
        onKeyUp={event => composition.keyUp(event.nativeEvent)}
        onBlur={() => composition.reset()}
        onKeyDown={event => {
          if (composition.keyDown(event.nativeEvent)) return;
          if (event.key === 'Enter' && !event.shiftKey) {
            event.preventDefault();
            submitDraft();
          }
        }} />
      <button type="submit" className="ui-button is-primary" disabled={disabled || !draft.trim()}>
        {coordinationText(i18n, submitting ? 'projectAgent.coordination.submitting' : 'projectAgent.coordination.submit')}
      </button>
    </form>
    {error && <div className="bot-coordination-error" role="alert">
      {coordinationText(i18n, error === 'coordination_sensitive_payload' ? 'projectAgent.coordination.sensitive'
        : stale ? 'projectAgent.coordination.stale' : 'projectAgent.coordination.submitFailed')}
      {stale && <button type="button" className="ui-button" onClick={refresh}>{coordinationText(i18n, 'projectAgent.coordination.retry')}</button>}
    </div>}
  </section>;
}
