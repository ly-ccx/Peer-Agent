import { quarantineMessage } from '../state/projectionSnapshot';
import { QuietEventRow, ReplyEntities } from './QuietEventRow';
import { groupQuietTimeline } from '../state/quietFeedGrouping';
import { useState, type ReactNode } from 'react';
import { createFailureV1, isFailureV1, type MatterProjectionV2 as Matter, type NeedsYouActionProjection as Action,
  type QuietRailProjection, type TurnAttemptProjection as Attempt } from '@peer-agent/protocol';
import { MarkdownMessage } from '../../chat/components/markdown/MarkdownMessage';
import { PeerIcon } from '../../ui/icons/PeerIcon';
import { useProjection, type Projection } from '../state/useBotProjection';
import type { MatterTarget } from '../state/botNavigationState';
import '../styles/projection.css';

type Open = (target: MatterTarget) => void;
function stamp(p: Projection) {
  return {'data-snapshot': p.snapshot && [p.snapshot.generation,p.snapshot.snapshotSeq].join('/')};
}
function button(p: Projection, a: Action) {
  const retry = a.kind === 'retry_attempt';
  return <button key={a.actionId} data-action={a.actionId} type="button" className="projection-primary"
    disabled={!!p.busy} onClick={() => void p.act(a)}>
    <PeerIcon name={a.kind === 'reconcile' ? 'search' : 'refresh'} size={13}/>
    {retry ? (p.locale === 'zh' ? '重试' : 'Retry') : a.display[p.locale]}</button>;
}
export function FailureCard({attempt, author}: {attempt: Attempt; author: ReactNode}) {
  const p = useProjection()!;
  const [expanded, expand] = useState(false);
  const zh = p.locale === 'zh';
  const f = isFailureV1(attempt.failure) ? attempt.failure : undefined;
  const retrying = !!p.busy && attempt.actionIds.includes(p.busy) && p.actions.some(a => a.actionId === p.busy && a.kind === 'retry_attempt');
  const cause = f && f.causeCode !== 'UNKNOWN' ? createFailureV1(f,p.locale).userSafeMessage : zh ? '操作未完成' : 'Operation did not complete.';
  const language = zh ? 0 : 1;
  const stage = f && {
    profile:['助手配置','Assistant profile'], frozen:['配置冻结','Configuration lock'], admission:['执行准入','Admission'],
    selection:['模型选择','Model selection'], config:['读取配置','Configuration read'], oauth:['授权','Authorization'],
    helper_lookup:['查找凭据助手','Find credential helper'], helper_spawn:['启动凭据助手','Start credential helper'],
    helper_get:['读取凭据','Read credential'], model_load:['加载模型','Load model'], verification:['核验','Verification'],
    timeline:['写入主聊','Post to chat'],
  }[f.failureStage][language];
  const helper = f && {
    bundle_sibling:['应用内置','Bundled with app'], verified_override:['已验证来源','Verified location'],
    native_sibling:['本机随附','Bundled with Core'], none:['未使用','Unused'],
  }[f.helperLookupSource][language];
  const status = f?.helperExitKind && {
    missing:['缺失','Missing'], denied:['拒绝访问','Access denied'], timeout:['超时','Timed out'], signal:['中断','Interrupted'],
    nonzero:['失败','Failed'], invalid_reply:['响应无效','Invalid response'], empty:['无响应','Empty response'],
    cancelled:['已取消','Cancelled'], ok:['正常','Available'],
  }[f.helperExitKind][language];
  return <div className="projection-entry" {...stamp(p)} data-attempt={attempt.attemptId}>
    {author}
    <article className="projection-card is-failure">
      <header><strong><PeerIcon name="warning" size={15}/>{retrying ? (zh ? '正在重试…' : 'Retrying…') : cause + (zh ? '，消息已保留' : ' Your message was kept.')}</strong>
        {f && f.durationMs > 0 && <small>{f.durationMs} ms</small>}</header>
      <div className="projection-actions">
        {p.actions.filter(a => attempt.actionIds.includes(a.actionId) && (a.kind === 'reconcile' || a.kind === 'retry_attempt' && attempt.retryable)).map(a => button(p,a))}
        {f && <button type="button" aria-expanded={expanded} onClick={() => expand(!expanded)}>
          {zh ? '查看原因' : 'View reason'}<PeerIcon name={expanded ? 'chevronDown' : 'chevronRight'} size={12}/></button>}
      </div>
      {expanded && f && <dl>{[
        [zh ? '阶段' : 'Stage', stage],
        [zh ? '原因码' : 'Reason code', f.causeCode],
        [zh ? '凭据助手来源' : 'Credential helper', helper],
        [zh ? '助手状态' : 'Helper status', status ??
          (f.helperExists == null ? (zh ? '未检测' : 'Unchecked') : f.helperExists ? (zh ? '存在' : 'Present') : (zh ? '缺失' : 'Missing'))],
        ...(f.durationMs > 0 ? [[zh ? '耗时' : 'Duration', `${f.durationMs} ms`]] : []),
        [zh ? '诊断编号' : 'Diagnostic ID', f.diagnosticId],
      ].map(([title,value]) => <div key={title}><dt>{title}</dt><dd>{value}</dd></div>)}</dl>}
    </article>
  </div>;
}

export function Receipt({item, open, author, showSummary = true}: {
  item: Matter;
  open?: Open;
  author?: ReactNode;
  showSummary?: boolean;
}) {
  const p = useProjection()!;
  const zh = p.locale === 'zh';
  const ack = item.timeline.status === 'acked';
  const timelineStatus = item.timeline.status as string;
  const summaryEligible = ack
    || item.finalization.status === 'failed'
    || item.finalization.status === 'unknown'
    || timelineStatus === 'dead_letter'
    || timelineStatus === 'unknown'
    || timelineStatus === 'failed';
  const summary = showSummary && summaryEligible && item.finalization.summary?.trim()
    ? item.finalization.summary
    : undefined;
  return <div className="projection-entry" {...stamp(p)} data-result={item.resultId}>
    {author}
    <article className="projection-card">
      <header><strong>{item.display[p.locale]}</strong>{open && <button type="button" onClick={() => open({matterId:item.matterId, number:item.number, title:item.display[p.locale],
          ...(ack && item.timeline.messageId ? {dossier:'timeline',replyTarget:{id:item.timeline.messageId}} : {})})}>
        {zh ? '查看详情' : 'Details'}<PeerIcon name="chevronRight" size={12}/></button>}</header>
      {summary && <div className="projection-summary"><ReplyEntities><MarkdownMessage content={summary}/></ReplyEntities></div>}
      <div className="projection-actions">{p.actions.filter(a => item.actionIds.includes(a.actionId)
        && ['retry_finalization','reconcile'].includes(a.kind)).map(a => button(p,a))}</div>
    </article>
  </div>;
}

export function AnchoredQuietEvents({events}: {events: readonly QuietRailProjection[]}) {
  const p = useProjection();
  const [expanded, setExpanded] = useState(false);
  if (!p?.active || !p.snapshot || events.length === 0) return null;
  return <section className="projection-rail is-anchored" {...stamp(p)}>
    <button type="button" aria-expanded={expanded} onClick={() => setExpanded(!expanded)}>
      <PeerIcon name={expanded ? 'chevronDown' : 'chevronRight'} size={12}/>{p.locale === 'zh' ? '已汇报的事件' : 'Reported events'} ({events.length})</button>
    {expanded && events.map(e => <QuietEventRow key={e.eventId} item={e} locale={p.locale}/>)}
  </section>;
}

export function ProjectionRail({events}: {events?: readonly QuietRailProjection[]} = {}) {
  const p = useProjection()!;
  const snapshot = p.snapshot;
  if (!p.active || !snapshot) return null;
  const visible = events ?? (() => {
    const {ordered, folded} = groupQuietTimeline(snapshot);
    return ordered.filter(e => !folded.has(e));
  })();
  if (visible.length === 0) return null;
  return <section className="projection-rail" {...stamp(p)}>
    {visible.map(e => <QuietEventRow key={e.eventId} item={e} locale={p.locale}/>)}
  </section>;
}

export function ProjectionBar({open, locate}: {open: Open; locate: (inputId:string) => void}) {
  const p = useProjection()!;
  const zh = p.locale === 'zh';
  const a = p.actions[0];
  const item = a && p.snapshot?.items.find(m => m.actionIds.includes(a.actionId));
  const reason = p.blocked?.blockedReason;
  const notice = p.notice && ({
    pending: zh ? '结果仍待核验' : 'Reconciliation pending',
    conflict: zh ? '状态已变化，请核对后再操作' : 'State changed. Review before retrying.',
    error: zh ? '暂时无法更新状态' : 'Unable to refresh',
    offline: zh ? '检测到旧版数据，请先离线升级。原文件已保留。' : 'Offline upgrade required. Original files are preserved.',
  })[p.notice];
  return <div className="projection-footer" {...stamp(p)}>
    {(p.blocked || notice) && <div className="projection-note" role="status">
      {p.blocked && quarantineMessage(reason, p.locale)}
      {notice}<button type="button" onClick={() => void p.refresh()}>{zh ? '刷新状态' : 'Refresh'}</button>
    </div>}
    {a && (() => {
      const itemLabel = item?.display[p.locale] ?? '';
      const actionLabel = a.display[p.locale] ?? '';
      const barText = itemLabel && actionLabel && itemLabel.endsWith(actionLabel)
        ? itemLabel
        : [itemLabel, actionLabel].filter(Boolean).join(' ');
      return <div className="needs-you-bar" data-result={item?.resultId} data-action={a.actionId}>
      <b>{zh ? '需要你' : 'Needs you'}</b><span>{barText}</span>
      <button type="button" onClick={() => {
        if (item) return open({matterId:item.matterId,number:item.number,title:item.display[p.locale],focusDecision:a.kind === 'decision_gate'});
        const target = document.querySelector<HTMLElement>(`.projection-entry [data-action="${CSS.escape(a.actionId)}"]`);
        if (!target) {
          const attempt = p.snapshot?.attempts.find(t => t.actionIds.includes(a.actionId));
          if (attempt) locate(attempt.inputId);
          return;
        }
        target.scrollIntoView({block:'nearest'}); target?.focus();
      }}>{zh ? '打开' : 'Open'}<PeerIcon name="chevronRight" size={12}/></button>
    </div>;
    })()}
  </div>;
}
