import { useRef } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import type { DecisionGate, DecisionGateRef, MatterAttention } from '@peer-agent/protocol';
import { isImeKey } from '../../chat/state/compositionGuard';
import { PeerIcon } from '../../ui/icons';
import type { MatterTarget } from '../state/botNavigationState';
import { useDecisionGate, validGateAnswer } from '../state/useDecisionGate';
import '../styles/decision-gate.css';

type Surface = 'chat' | 'detail';
type GateProps = ReturnType<typeof useDecisionGate> & {
  surface: Surface; i18n: I18nRuntime; onOpen?: () => void;
  reasonTag?: string; headerRight?: import('react').ReactNode;
};

const GATE_CONTEXT_SENTINELS = {
  autonomous_chain_limit: 'projectAgent.gate.contextAutonomousChainLimit',
  autonomous_retry_limit: 'projectAgent.gate.contextAutonomousRetryLimit',
} as const;

function resolveGateContextMd(raw: string | undefined, t: I18nRuntime['t']): string {
  const trimmed = raw?.trim();
  if (!trimmed) return '';
  if (trimmed === 'autonomous_chain_limit' || trimmed === 'autonomous_retry_limit') {
    return t(GATE_CONTEXT_SENTINELS[trimmed]);
  }
  return raw ?? '';
}

// Deliberately static inline Markdown. URLs, HTML and media remain inert text.
function context(text: string) {
  return text.split(/(\*\*[^*]+\*\*|`[^`]+`|\*[^*]+\*)/g).map((part, i) => {
    if (!(i % 2)) return part;
    if (part.startsWith('**')) return <strong key={i}>{part.slice(2, -2)}</strong>;
    if (part.startsWith('`')) return <code key={i}>{part.slice(1, -1)}</code>;
    return <em key={i}>{part.slice(1, -1)}</em>;
  });
}

export function MatterAttentionStrip({ attention, i18n }: { attention?: MatterAttention; i18n: I18nRuntime }) {
  return attention?.needsAttention ? <div className="matter-attention-strip" role="status">
    <PeerIcon name="info" size={14} />{i18n.t(`projectAgent.gate.${attention.reason}`)}
  </div> : null;
}

export function DecisionGateCard({ gate, surface, draft, busy, conflict, error, onAnswer, onFreeText,
  onRefresh, onSubmit, onOpen, i18n, reasonTag, headerRight }: GateProps) {
  const first = useRef<HTMLHeadingElement>(null);
  const t = i18n.t;
  const retry = <button className="decision-gate-link" type="button" disabled={busy} onClick={async () => {
    await onRefresh();
    first.current?.focus();
  }}>{t('projectAgent.gate.refresh')}</button>;
  if (!gate) return error ? <div role="status">{t('projectAgent.gate.loadFailed')} {retry}</div> : null;
  const { questions, status } = gate;
  const multi = questions.length > 1;
  const count = questions.filter(q => validGateAnswer(draft.get(q.questionId))).length;
  const summary = gate.answers?.map(a => a.text ?? questions.find(q => q.questionId === a.questionId)
    ?.options.find(o => o.id === a.optionId)?.label).join(' · ');
  const locked = busy || conflict || error === 'loadFailed';
  const canSubmit = !locked && count === questions.length;
  const isDetailOpen = surface === 'detail' && status === 'open';
  const resolvedContextMd = resolveGateContextMd(gate.contextMd, t);
  return <article className="decision-gate-card" data-surface={surface} data-status={status}
    data-gate-id={gate.gateId} aria-busy={busy}>
    <div className="decision-gate-header">
      {isDetailOpen
        ? <span className="decision-gate-kicker"><PeerIcon name="info" size={13} /><span className="decision-gate-label" aria-live="polite">{t(`projectAgent.gate.${status}`)}</span></span>
        : <>
            <span className="decision-gate-dot" aria-hidden="true" />
            <span className="decision-gate-label" aria-live="polite">{t(`projectAgent.gate.${status}`)}
              {status === 'answered' && Number.isFinite(Date.parse(gate.updatedAt)) && <time dateTime={gate.updatedAt}> · {new Date(gate.updatedAt).toLocaleTimeString(i18n.locale, { hour: '2-digit', minute: '2-digit', hour12: false })}</time>}
              {status === 'answered' && summary ? ' · ' + summary : null}</span>
          </>}
      {status === 'open' && multi && <span className="decision-gate-progress">
        {t('projectAgent.gate.progress', { count, total: questions.length })}</span>}
      {isDetailOpen && !headerRight && reasonTag ? <span className="decision-gate-tag">{reasonTag}</span> : null}
      {isDetailOpen && headerRight ? <span className="decision-gate-head-right">{headerRight}</span> : null}
      {surface === 'chat' && onOpen && <button type="button" className="decision-gate-link" onClick={onOpen}>
        {t('projectAgent.gate.view')}<PeerIcon name="chevronRight" size={12} /></button>}
    </div>
    {status === 'open' && <>
      {resolvedContextMd && <div className="decision-gate-context">{context(resolvedContextMd)}</div>}
      {(conflict || error) && <div className="decision-gate-conflict" role="alert">
        <span>{t(conflict ? 'projectAgent.gate.conflict' : error === 'loadFailed' ? 'projectAgent.gate.loadFailed' : 'projectAgent.gate.failed')}</span>
        {retry}</div>}
      {questions.map(({ questionId, prompt, options, allowFreeText }, index) => {
        const answer = draft.get(questionId);
        const free = answer?.text !== undefined;
        return <div className="decision-gate-question" key={questionId} role="group" aria-label={prompt}>
          <h3 tabIndex={-1} ref={!index ? first : undefined}>{multi && (index + 1) + '. '}{prompt}</h3>
          <div className="decision-gate-options">
            {options.map(option => {
              const chosen = answer?.optionId === option.id;
              return <button key={option.id} type="button" className="decision-gate-option" aria-pressed={chosen}
                data-recommended={option.recommended ? 'true' : undefined}
                disabled={locked || (!multi && free)} onClick={() => onAnswer(questionId, option.id)}>
                <span className="decision-gate-option-left">
                  {isDetailOpen ? <span className={`decision-gate-radio${chosen || option.recommended ? ' is-accent' : ''}`} aria-hidden="true">
                    {(chosen || option.recommended) ? <PeerIcon name="check" size={10} /> : null}
                  </span> : null}
                  <span>{option.label}</span>
                </span>
                {chosen && !isDetailOpen ? <PeerIcon name="check" size={14} /> : option.recommended &&
                  <small>{t('projectAgent.gate.recommended')}</small>}
              </button>;
            })}
          </div>
          {allowFreeText !== false && (free ? <>
            <textarea aria-label={prompt} rows={2} disabled={busy} value={answer.text}
              onKeyDown={event => {
                if (event.key !== 'Enter' || event.shiftKey || event.ctrlKey || event.altKey || event.metaKey
                  || isImeKey(event.nativeEvent)) return;
                event.preventDefault();
                if (canSubmit && !event.repeat) void onSubmit();
              }}
              onChange={e => onFreeText(questionId, e.currentTarget.value)} />
            {answer.text?.trim() && !validGateAnswer(answer) && <span role="alert">{t('projectAgent.gate.tooLong')}</span>}
            <button className="decision-gate-link" type="button" disabled={busy}
              onClick={() => onFreeText(questionId)}>{t('projectAgent.matterDetail.cancel')}</button>
          </> : <button type="button" className="decision-gate-link" disabled={locked}
            onClick={e => {
              const block = e.currentTarget.parentElement;
              onFreeText(questionId, '');
              requestAnimationFrame(() => block?.querySelector('textarea')?.focus());
            }}><PeerIcon name="pencil" size={12} /><span>{t('projectAgent.gate.reply')}</span></button>)}
        </div>;
      })}
      {(multi || draft.get(questions[0]?.questionId)?.text !== undefined) &&
        <button type="button" className="decision-gate-submit" disabled={!canSubmit}
          onClick={() => void onSubmit()}>{t(busy ? 'projectAgent.gate.sending' : 'projectAgent.gate.submit')}</button>}
    </>}
  </article>;
}

export function DecisionGateView({ reference, initial, surface, i18n, onOpen, enabled = true, reasonTag, headerRight }: {
  reference: DecisionGateRef; initial?: DecisionGate; surface: Surface; i18n: I18nRuntime;
  onOpen?: (target: MatterTarget) => void; enabled?: boolean;
  reasonTag?: string; headerRight?: import('react').ReactNode;
}) {
  const state = useDecisionGate(reference, initial);
  const target = state.target;
  return <DecisionGateCard {...state} busy={!enabled || state.busy} surface={surface} i18n={i18n}
    reasonTag={reasonTag} headerRight={headerRight}
    onOpen={onOpen && target ? () => onOpen({ ...target, focusDecision: true }) : undefined} />;
}

export function ChatGate({ workspaceId, payload, ...props }: {
  workspaceId: string; payload?: Readonly<Record<string, unknown>>; i18n: I18nRuntime;
  onOpen?: (target: MatterTarget) => void; enabled?: boolean;
}) {
  const { matterId, gateId } = payload ?? {};
  if (workspaceId !== payload?.workspaceId || typeof matterId !== 'string' || typeof gateId !== 'string'
    || !matterId || !gateId) return null;
  return <DecisionGateView {...props} surface="chat" reference={{ workspaceId, matterId, gateId }} />;
}
