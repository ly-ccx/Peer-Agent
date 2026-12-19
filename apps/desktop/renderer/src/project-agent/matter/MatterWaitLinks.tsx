import { useState } from 'react';
import type { MatterWaitLink, EventWaitKind } from '../../../../../../packages/protocol/src/event-wait';
import { clientApi } from '../../clientApi';
import { PeerIcon, type PeerIconName } from '../../ui/icons';

const icons: Record<EventWaitKind, PeerIconName> = {
  pr: 'gitBranch', workflow_run: 'blocks', webhook: 'globe', process_exit: 'terminal', timer_once: 'clock',
};
const labels = {
  armed: ['等待中', 'Waiting'], fired: ['已触发', 'Triggered'], expired: ['已过期', 'Expired'],
  cancelled: ['已取消', 'Cancelled'], failed: ['失败', 'Failed'],
};

function destination(link: MatterWaitLink) {
  if (!link.url || (link.kind !== 'pr' && link.kind !== 'workflow_run')) return;
  const match = /^https:\/\/github\.com\/([\w.-]+)\/([\w.-]+)\/(pull\/[1-9]\d*|actions\/runs\/[1-9]\d*(?:\/attempts\/[1-9]\d*)?)$/.exec(link.url);
  if (!match || match.slice(1, 3).some(s => s === '.' || s === '..')) return;
  if (match[3].startsWith('pull/') === (link.kind === 'pr')) return link.url;
}

function subtitle(link: MatterWaitLink, zh: boolean) {
  if (link.state === 'armed' && link.deadlineAt) {
    const date = new Date(link.deadlineAt);
    if (Number.isFinite(date.getTime())) {
      const time = date.toLocaleTimeString(zh ? 'zh-CN' : 'en-GB', { hour: '2-digit', minute: '2-digit', hourCycle: 'h23' });
      return zh ? `截止 ${time}` : `Due ${time}`;
    }
  }
  return labels[link.state][zh ? 0 : 1];
}

const styles = `
.matter-wait-link-row {
  display:flex; align-items:center; gap:8px; width:100%; min-width:0; min-height:32px;
  box-sizing:border-box; padding:6px 8px; border:0; border-radius:calc(var(--ui-radius-chip) - 1px); background:transparent;
  color:var(--text-primary,var(--graphite-base)); text-align:start; font:inherit; font-size:12.5px;
}
button.matter-wait-link-row { cursor:pointer; }
.matter-wait-link-row:hover { background:var(--control-fill); }
.matter-wait-link-row > svg { flex:none; }
.matter-wait-dot { width:6px; height:6px; border-radius:var(--ui-radius-circle); flex:none; background:var(--graphite-muted); }
.matter-wait-link-row[data-state="armed"] .matter-wait-dot { background:var(--state-warning); }
.matter-wait-link-row[data-state="fired"] .matter-wait-dot { background:var(--state-success); }
.matter-wait-label { min-width:0; white-space:nowrap; overflow:hidden; text-overflow:ellipsis; }
.matter-wait-subtitle { flex:none; white-space:nowrap; color:var(--text-secondary,var(--graphite-soft)); font-size:11.5px; font-variant-numeric:tabular-nums; }
.matter-wait-link-row > svg:last-child { margin-inline-start:auto; }
`;

export function MatterWaitLinks({ links, isZh }: { links?: readonly MatterWaitLink[]; isZh: boolean }) {
  const [error, setError] = useState(false);
  if (!links?.length) return null;
  async function open(url: string) {
    try { setError(!(await clientApi.openBrowserExternal(url))?.ok); }
    catch { setError(true); }
  }
  return <>
    <style>{styles}</style>
    {links.map(link => {
      const url = destination(link);
      const label = isZh ? link.label : ({
        timer_once: 'One-time reminder', webhook: 'Webhook event', process_exit: 'Process exit',
        pr: 'Pull request', workflow_run: 'Workflow run',
      })[link.kind] + (link.label.match(/ #\d+/)?.[0] ?? '');
      const content = <>
        <span aria-hidden="true" className="matter-wait-dot" />
        <PeerIcon name={icons[link.kind]} size={14} />
        <span className="matter-wait-label">{label}</span>
        <span className="matter-wait-subtitle">{subtitle(link, isZh)}</span>
        {url && <PeerIcon name="externalLink" size={12} />}
      </>;
      const props = { className: 'matter-wait-link-row', 'data-state': link.state, title: label };
      return url
        ? <button key={link.waitId} {...props} type="button" onClick={() => void open(url)}>{content}</button>
        : <div key={link.waitId} {...props}>{content}</div>;
    })}
    {error && <span role="status">{isZh ? '无法打开外链' : 'Unable to open link'}</span>}
  </>;
}
