import type { ReactNode } from 'react';
import { PeerIcon } from '../../ui/icons';
import type { ApprovalPresentation } from './approvalPresentation';
import '../styles/approval-card.css';

export function ApprovalCardHeading({ title, subtitle, icon, tone, badges = [], control }: Pick<
  ApprovalPresentation, 'title' | 'subtitle' | 'icon' | 'tone'> & {
    readonly badges?: ApprovalPresentation['badges'];
    readonly control?: ReactNode;
  }) {
  return <header className="approval-card-heading">
    <span className="approval-card-icon" data-tone={tone}><PeerIcon name={icon} size={16} /></span>
    <div className="approval-card-copy">
      <div className="approval-card-title">
        <strong>{title}</strong>
        {badges.map(({ label, tone: badgeTone }) => <span key={label} className="approval-card-badge" data-tone={badgeTone}>{label}</span>)}
      </div>
      {subtitle && <p>{subtitle}</p>}
    </div>
    {control}
  </header>;
}

export function ApprovalCardFooter({ scope, children }: { readonly scope?: ReactNode; readonly children: ReactNode }) {
  return <footer className="approval-card-footer">
    {scope && <div className="approval-card-scope"><PeerIcon name="clock" size={12} />{scope}</div>}
    <div className="approval-card-actions">{children}</div>
  </footer>;
}

export function singleApprovalScope(zh: boolean, highRisk: boolean) {
  return highRisk ? (zh ? '高风险操作仅支持单次确认' : 'High-risk action · one-time approval only')
    : zh ? '仅本次操作生效' : 'Applies to this operation only';
}

export function allowOnceLabel(zh: boolean, highRisk: boolean) {
  return highRisk ? (zh ? '确认并允许这一次' : 'Confirm and allow once') : zh ? '仅这一次' : 'Allow once';
}
