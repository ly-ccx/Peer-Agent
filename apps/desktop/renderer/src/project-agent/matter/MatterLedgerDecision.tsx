import type { Ref } from 'react';
import type { MatterActivity, MatterDecision } from '@peer-agent/protocol';
import { PeerIcon } from '../../ui/icons';

export function matterLedgerDecisions(activities: readonly MatterActivity[], pending?: MatterDecision | null) {
  const cards = new Map<string, { pending?: MatterDecision; asked?: MatterActivity; answered?: MatterActivity }>();
  for (const activity of activities) {
    if (typeof activity.payload.gateId === 'string') continue;
    const id = activity.payload.requestId;
    if (typeof id !== 'string') continue;
    const card = cards.get(id) ?? {};
    if (activity.kind === 'decision_asked') card.asked = activity;
    else if (activity.kind === 'decision_answered') card.answered = activity;
    else continue;
    cards.set(id, card);
  }
  if (pending) cards.set(pending.requestId, { ...cards.get(pending.requestId), pending });
  return [...cards].filter(([, card]) => card.pending || card.asked || card.answered);
}

export function MatterLedgerDecision({ card, isZh, disabled, anchor, onOption, onFreeText }: {
  card: ReturnType<typeof matterLedgerDecisions>[number][1];
  isZh: boolean;
  disabled: boolean;
  anchor?: Ref<HTMLDivElement>;
  onOption: (id: string) => void;
  onFreeText: () => void;
}) {
  const pending = card.answered || card.pending?.answerReceiptId ? undefined : card.pending;
  const settled = card.answered || card.pending?.answerReceiptId;
  const payload = card.asked?.payload ?? card.answered?.payload;
  const question = card.pending?.question ?? (typeof payload?.question === 'string' ? payload.question : '');
  const context = card.pending?.context ?? (typeof payload?.context === 'string' ? payload.context : '');
  const answer = card.answered?.body || card.pending?.answerText
    || card.pending?.options.find(option => option.id === card.pending?.answerOptionId)?.label;
  const backfeed = card.answered?.payload.backfeedState ?? card.pending?.backfeedState;
  const deliveryLabel = backfeed === 'delivered' ? (isZh ? '已投递' : 'Delivered')
    : backfeed === 'queued' || backfeed === 'recorded' ? (isZh ? '等待回灌' : 'Awaiting delivery')
    : backfeed === 'blocked' || backfeed === 'failed' ? (isZh ? '回灌受阻' : 'Delivery blocked')
    : backfeed === 'observed' || backfeed === 'read' ? (isZh ? '子 Agent 已读' : 'Worker read') : null;
  return <div className="matter-decision" data-settled={Boolean(settled)} data-matter-decision={pending?.requestId}
    ref={anchor} tabIndex={-1}>
    <h3><PeerIcon name={settled ? 'check' : 'info'} size={14} />
      {settled ? (isZh ? '已拍板' : 'Decision recorded') : pending ? (isZh ? '需要你拍板' : 'Needs your decision')
        : (isZh ? '原决定' : 'Previous decision')}{deliveryLabel && <small>{deliveryLabel}</small>}</h3>
    {question && <strong>{question}</strong>}
    {context && <p>{context}</p>}
    {settled && answer && <p>{isZh ? '你的决定 · ' : 'Your decision · '}{answer}</p>}
    {pending && <div className="matter-decision-options">
      {pending.options.map(option => <button type="button" key={option.id} disabled={disabled}
        data-recommended={Boolean(option.recommended)} onClick={() => onOption(option.id)}>
        <span>{option.label}{option.recommended && <small>{isZh ? '推荐' : 'Recommended'}</small>}</span>
        {option.summary && <small>{option.summary}</small>}
      </button>)}
      {pending.allowFreeText !== false && <button type="button" onClick={onFreeText} disabled={disabled}>
        {isZh ? '自由回答…' : 'Answer in your own words…'}
      </button>}
    </div>}
  </div>;
}
