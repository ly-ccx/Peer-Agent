import { quietLabel } from '../state/quietFeedLabels';
import { useContext } from 'react';
import type { LiveWaitItem } from '@peer-agent/protocol';
import { PeerIcon } from '../../ui/icons';
import { QuietContext, ProviderIcon, type RailProps } from './QuietEventRow';
export function LiveWaitRow({ wait, i18n }: { wait: LiveWaitItem; i18n: RailProps['i18n'] }) {
  const { state, open } = useContext(QuietContext)!;
  const { waitId, provider, waitKind, deadlineAt } = wait;
  const title = wait.title === waitKind ? quietLabel(i18n, 'waitKind', waitKind) : wait.title;
  return (
    <button
      type="button"
      className="quiet-row quiet-live"
      title={title}
      aria-current={state.activeQuietInspect?.itemId === waitId}
      onClick={(e) => open({ kind: 'event_wait', waitId }, e.currentTarget, waitId)}
    >
      <i className="quiet-dot" />
      <ProviderIcon provider={provider} kind={waitKind} />
      {i18n.t('projectAgent.quiet.waiting')}
      <span className="quiet-note">· {title}</span>
      {deadlineAt && (
        <time className="quiet-time" dateTime={deadlineAt}>
          {i18n.t('projectAgent.quiet.until', {
            time: new Date(deadlineAt).toLocaleTimeString([], {
              hour: '2-digit',
              minute: '2-digit',
              hourCycle: 'h23',
            }),
          })}
        </time>
      )}
      <PeerIcon name="chevronRight" size={12} />
    </button>
  );
}
