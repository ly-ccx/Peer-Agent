import { useEffect, useRef, useState } from 'react';
import type { BotAttentionItem, InputDraftTaskRef } from '@peer-agent/protocol';
import type { I18nRuntime } from '@peer-agent/i18n';
import { clientApi } from '../clientApi';
import { Overlay } from '../app/components/Overlay';
import { PeerIcon } from '../ui/icons';
import { CardView } from './conversation/CardView';
import { mergeAttentionWithProjection, subscribeProjectionAttention } from './state/projectionAttentionStore';
import './styles/bot-attention.css';

/** Live host facts; never a second store of approvals or task state. */
export function AttentionSheet({ workspaceId, i18n, onClose, onLocate, onOpenPlan, onCiteToBot, onChanged }: {
  readonly workspaceId?: string;
  readonly i18n: I18nRuntime;
  readonly onClose: () => void;
  readonly onLocate: (item: BotAttentionItem) => void;
  readonly onOpenPlan?: (workspaceId: string, sessionId: string) => void;
  readonly onCiteToBot?: (workspaceId: string, ref: InputDraftTaskRef, prefillText?: string) => void;
  readonly onChanged: () => void;
}) {
  const [items, setItems] = useState<readonly BotAttentionItem[]>([]);
  const [state, setState] = useState<'loading' | 'ready' | 'error'>('loading');
  const [revision, setRevision] = useState(0);
  const [, setProjectionTick] = useState(0);
  const epoch = useRef(0);
  const refreshedDeadline = useRef<string | null>(null);
  const locateAfterClose = useRef<BotAttentionItem | null>(null);
  const planAfterClose = useRef<{ workspaceId: string; sessionId: string } | null>(null);
  const citeAfterClose = useRef<{ workspaceId: string; ref: InputDraftTaskRef; prefillText?: string } | null>(null);
  const reload = () => { setRevision(n => n + 1); onChanged(); };
  useEffect(() => {
    const request = ++epoch.current;
    let disposed = false;
    // Keep readable items while refreshing; failures never masquerade as an empty list.
    void clientApi.projectAgentListAttention(workspaceId ? { workspaceId } : {}).then(result => {
      if (disposed || request !== epoch.current) return;
      if (!result.ok) { setState('error'); return; }
      setItems(result.items); setState('ready');
    }).catch(() => { if (!disposed && request === epoch.current) setState('error'); });
    return () => { disposed = true; };
  }, [workspaceId, revision]);
  useEffect(() => {
    let timer: ReturnType<typeof setTimeout> | undefined;
    const changed = (event: { workspaceIds: readonly string[] }) => {
      if (workspaceId && !event.workspaceIds.includes(workspaceId)) return;
      if (timer) clearTimeout(timer);
      timer = setTimeout(() => setRevision(n => n + 1), 100);
    };
    const stop = clientApi.onProjectAgentChanged(changed);
    const stopConversation = clientApi.onProjectAgentConversationChanged(changed);
    const stopProjection = subscribeProjectionAttention(() => setProjectionTick(n => n + 1));
    return () => { stop(); stopConversation(); stopProjection(); if (timer) clearTimeout(timer); };
  }, [workspaceId]);
  useEffect(() => {
    if (state !== 'ready') return;
    const due = items.filter(item => (!workspaceId || item.workspaceId === workspaceId) && Number.isFinite(Date.parse(item.expiresAt ?? '')))
      .sort((a, b) => Date.parse(a.expiresAt!) - Date.parse(b.expiresAt!))[0];
    if (!due) return;
    const key = `${due.workspaceId}:${due.id}:${due.expiresAt}`;
    if (refreshedDeadline.current === key) return;
    // A deadline requests fresh host facts; the clock never resolves an item.
    // One attempt per elapsed deadline also bounds retries under clock skew.
    const timer = setTimeout(() => {
      if (Date.now() >= Date.parse(due.expiresAt!)) refreshedDeadline.current = key;
      setRevision(value => value + 1);
      onChanged();
    }, Math.min(2147483647, Math.max(0, Date.parse(due.expiresAt!) - Date.now()) + 25));
    return () => clearTimeout(timer);
  }, [items, state, workspaceId]);
  const locale: 'zh' | 'en' = i18n.locale?.startsWith('zh') ? 'zh' : 'en';
  const merged = mergeAttentionWithProjection(workspaceId, items, locale);
  const grouped = new Map<string, BotAttentionItem[]>();
  for (const item of merged.legacy) grouped.set(item.workspaceId, [...(grouped.get(item.workspaceId) || []), item]);
  const totalCount = merged.projected.length + merged.legacy.length;
  return <Overlay ariaLabel={i18n.t('projectAgent.attention.title')} panelClassName="bot-sheet bot-attention-sheet" onClose={() => { const target = locateAfterClose.current; onClose(); if (target) onLocate(target); const plan = planAfterClose.current; if (plan) onOpenPlan?.(plan.workspaceId, plan.sessionId); const cite = citeAfterClose.current; if (cite) onCiteToBot?.(cite.workspaceId, cite.ref, cite.prefillText); }}>
    {({ requestClose }) => <>
      <header className="bot-sheet-head">
        <div><h2>{i18n.t('projectAgent.attention.title')}</h2><p>{i18n.t('projectAgent.attention.subtitle')}</p></div>
        <button type="button" className="bot-sheet-close" aria-label={i18n.t('projectAgent.attention.close')} onClick={requestClose}><PeerIcon name="close" size={18} /></button>
      </header>
      <div className="bot-attention-body" aria-busy={state === 'loading'}>
        {state === 'loading' && !merged.projected.length ? <p role="status">{i18n.t('projectAgent.list.loading')}</p> : null}
        {state === 'error' && !merged.projected.length ? <div role="alert"><p>{i18n.t('projectAgent.attention.failed')}</p><button type="button" onClick={reload}>{i18n.t('projectAgent.attention.retry')}</button></div> : null}
        {state === 'ready' && totalCount === 0 ? <div className="bot-attention-empty" role="status"><PeerIcon name="check" size={24} /><h3>{i18n.t('projectAgent.attention.empty')}</h3><p>{i18n.t('projectAgent.attention.emptyHint')}</p></div> : null}
        {merged.projected.length > 0 ? <section className="bot-attention-group" data-source="projection">
          <h3>{locale === 'zh' ? '需要你' : 'Needs you'}<span>{merged.projected.length}</span></h3>
          {merged.projected.map(row => <article className="bot-attention-item" key={row.id} data-attention-id={row.action.actionId} data-tone={row.tone}>
            <p className="bot-attention-kind">{row.badgeLabel || (locale === 'zh' ? '待处理' : 'Needs action')}</p>
            <p className="bot-attention-title">{row.title}</p>
            <button type="button" className="bot-attention-source" onClick={() => {
              locateAfterClose.current = {
                id: row.action.actionId,
                workspaceId: row.workspaceId,
                botName: '',
                kind: row.action.kind === 'decision_gate' ? 'question' : 'confirmation',
                title: row.title,
                ...(row.matter?.timeline.messageId ? { messageId: row.matter.timeline.messageId } : {}),
              };
              requestClose();
            }}>{i18n.t('projectAgent.attention.openSource')}<PeerIcon name="arrowUpRight" size={14} /></button>
          </article>)}
        </section> : null}
        {[...grouped].map(([id, rows]) => <section className="bot-attention-group" key={id}>
          <h3>{rows[0].botName}<span>{rows.length}</span></h3>
          {rows.map(item => <article className="bot-attention-item" key={item.id} data-attention-id={item.id}>
            <p className="bot-attention-kind">{i18n.t(item.kind === 'question' ? 'projectAgent.attention.question' : item.kind === 'approval' ? 'projectAgent.attention.approval' : 'projectAgent.attention.confirmation')}</p>
            {!item.card || (item.kind === 'question' && (item.title !== item.card.content || item.card.cardId.startsWith('card:question:reply:'))) ? <p className="bot-attention-title">{item.title}</p> : null}
            {item.card ? <CardView workspaceId={item.workspaceId} cards={[item.card]} i18n={i18n} onDone={reload} previewPlan
              onOpenWork={onOpenPlan ? sessionId => { planAfterClose.current = { workspaceId: item.workspaceId, sessionId }; requestClose(); } : undefined}
              onCiteToBot={onCiteToBot ? (ref, prefillText) => { citeAfterClose.current = { workspaceId: item.workspaceId, ref, prefillText }; requestClose(); } : undefined} /> : null}
            {item.messageId || item.sessionId ? <button type="button" className="bot-attention-source" onClick={() => { locateAfterClose.current = item; requestClose(); }}>{i18n.t('projectAgent.attention.openSource')}<PeerIcon name="arrowUpRight" size={14} /></button> : null}
          </article>)}
        </section>)}
      </div>
    </>}
  </Overlay>;
}
