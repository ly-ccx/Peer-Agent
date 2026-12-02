import type { I18nRuntime } from '@peer-agent/i18n';
import type { UpdaterStatus } from '@peer-agent/protocol';
import { useLayoutEffect, useRef, type RefObject } from 'react';
import { createPortal } from 'react-dom';
import { describeUpdateTransfer } from '../state/formatUpdateTransfer';

export function UpdateProgressTooltip({ anchor, i18n, status, percent, id }: {
  readonly anchor: RefObject<HTMLButtonElement | null>;
  readonly i18n: I18nRuntime;
  readonly status: UpdaterStatus;
  readonly percent?: number;
  readonly id: string;
}) {
  const card = useRef<HTMLDivElement>(null);
  const { verifying, pair, speed, eta, title, connection } = describeUpdateTransfer(status, i18n);
  const transfer = [pair ?? connection, speed].filter(Boolean).join(' · ');
  const hint = verifying ? i18n.t('updater.transfer.verifyingHint')
    : eta ? `${eta} · ${i18n.t('updater.transfer.hoverHint')}`
    : i18n.t('updater.transfer.hoverHintOnly');

  useLayoutEffect(() => {
    const trigger = anchor.current;
    const panel = card.current;
    if (!trigger || !panel) return;
    function place() {
      if (!trigger || !panel) return;
      const margin = 8;
      const gap = 6;
      const triggerRect = trigger.getBoundingClientRect();
      const { width, height } = panel.getBoundingClientRect();
      const viewport = document.documentElement;
      const left = triggerRect.left + (triggerRect.width - width) / 2;
      const below = triggerRect.bottom + gap;
      const top = below + height + margin <= viewport.clientHeight ? below : triggerRect.top - height - gap;
      panel.style.left = `${Math.max(margin, Math.min(left, viewport.clientWidth - width - margin))}px`;
      panel.style.top = `${Math.max(margin, top)}px`;
    }
    place();
    const observer = new ResizeObserver(place);
    observer.observe(trigger);
    observer.observe(panel);
    window.addEventListener('resize', place);
    window.addEventListener('scroll', place, true);
    return () => {
      observer.disconnect();
      window.removeEventListener('resize', place);
      window.removeEventListener('scroll', place, true);
    };
  }, [anchor]);

  return createPortal(
    <div ref={card} className="update-progress-tooltip motion-enter-fade" role="tooltip" id={id}>
      <div className="update-progress-tooltip-title">
        <span>{title}</span>
        {percent !== undefined ? <span className="update-progress-percent">{percent}%</span> : null}
      </div>
      {transfer ? <div className="update-progress-tooltip-transfer">{transfer}</div> : null}
      <div className="update-progress-tooltip-hint">{hint}</div>
    </div>,
    document.body,
  );
}
