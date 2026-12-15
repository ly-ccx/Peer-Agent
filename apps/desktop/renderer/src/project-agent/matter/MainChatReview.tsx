import { createContext, useContext } from 'react';
import { PeerIcon } from '../../ui/icons';
import type { MatterTarget } from '../state/botNavigationState';
import type { summarizeMatters } from '../state/needsYouSummary';
import '../styles/main-chat-review.css';

// Only the already-open drawer publishes its snapshot. No additional detail read.
export const ActiveMatterContext = createContext<((value: import('@peer-agent/protocol').MatterDetail | null) => void) | null>(null);

export const MainMatterContext = createContext<(ReturnType<typeof summarizeMatters> & {
  open: (target: MatterTarget) => void;
}) | null>(null);

export function MainChatReviewStrip() {
  const summary = useContext(MainMatterContext);
  const first = summary?.live[0];
  if (!summary || !first) return null;
  const { matter, running } = first;
  return <button type="button" className="main-review-live-bar" onClick={() => summary.open(matter)}>
    <span aria-hidden="true" className={running ? 'matter-review-pulse' : 'review-queued-dot'} />
    <span className="review-live-text">{running ? '正在验收' : '已排队等待验收'} #{matter.number} {matter.title}</span>
    {summary.live.length > 1 && <span>等 {summary.live.length} 项</span>}
    <span className="review-link">查看进度 <PeerIcon name="chevronRight" size={12} /></span>
  </button>;
}

export function NeedsYouActionStrip() {
  const summary = useContext(MainMatterContext);
  if (!summary?.actions.length) return null;
  return <section className="needs-you-stack" aria-label="需要你">
    {summary.actions.map(({ matter, text }) => <div className="needs-you-row" key={matter.matterId}>
      <span className="needs-you-ink"><span className="needs-you-pill">需要你</span></span>
      <span className="needs-you-text" title={text}>{text}</span>
      <button type="button" aria-label={`打开任务书 #${matter.number}`} onClick={() => summary.open({ ...matter, focusDecision: true })}>打开</button>
    </div>)}
  </section>;
}
