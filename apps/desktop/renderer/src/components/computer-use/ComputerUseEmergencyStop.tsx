import { createContext, useContext, useEffect, useRef, useState } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import type { ComputerUseStopReceipt } from '@peer-agent/protocol';
import { clientApi } from '../../clientApi';
import { computerUseShortcutLabel } from './shortcut';
import './computer-use-emergency-stop.css';

export interface ComputerUseActivity {
  readonly id: string;
  readonly conversationId: string | null;
  readonly windowLabel: string;
  readonly startedAtMs: number;
  readonly foregroundLeaseHeld: boolean;
  readonly hotkeyRegistered: boolean;
}

/** Baseline Core has no activity RPC. An activity source is required to mount the bar. */
export const ComputerUseActivityContext = createContext<ComputerUseActivity | null>(null);

export function ComputerUseEmergencyStop({ i18n, conversationId }: { i18n: I18nRuntime; conversationId: string | null }) {
  const activity = useContext(ComputerUseActivityContext);
  return activity && activity.conversationId === conversationId
    ? <StopBar key={activity.id} activity={activity} i18n={i18n} />
    : null;
}

function StopBar({ i18n, activity }: { i18n: I18nRuntime; activity: ComputerUseActivity }) {
  const { t } = i18n;
  const pending = useRef(false);
  const [now, setNow] = useState(Date.now);
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState(false);
  const [receipt, setReceipt] = useState<ComputerUseStopReceipt>();
  const [dismissed, setDismissed] = useState(false);
  const stopped = receipt?.quiesced === true;

  useEffect(() => {
    if (stopped) {
      const timer = window.setTimeout(() => setDismissed(true), 5_000);
      return () => window.clearTimeout(timer);
    }
    const timer = window.setInterval(() => setNow(Date.now()), 1_000);
    return () => window.clearInterval(timer);
  }, [stopped]);

  async function stop() {
    if (pending.current || stopped) return;
    pending.current = true;
    setBusy(true);
    setFailure(false);
    try {
      const result = await clientApi.computerUse.emergencyStop();
      if (result.ok) setReceipt(result);
      else setFailure(true);
    } catch {
      setFailure(true);
    } finally {
      pending.current = false;
      setBusy(false);
    }
  }

  if (dismissed) return null;
  if (receipt?.quiesced) {
    const elapsed = receipt.elapsedMs.toLocaleString(i18n.locale, { maximumFractionDigits: 2 });
    return <aside className="cu-live-bar" data-state="stopped" role="status">
      <span className="cu-live-dot" aria-hidden="true" />
      {t(receipt.budgetMet ? 'cu.stopped' : 'cu.stoppedSlow', { elapsed })}
    </aside>;
  }

  const seconds = Math.max(0, Math.floor((now - activity.startedAtMs) / 1_000));
  const time = [Math.floor(seconds / 60), seconds % 60].map(part => String(part).padStart(2, '0')).join(':');

  return <aside className="cu-live-bar" data-state={receipt ? 'draining' : 'active'} aria-label={t('cu.title')}>
    <div className="cu-live-window">
      <span className="cu-live-dot" aria-hidden="true" />
      <strong>{t('cu.liveWindow', { window: activity.windowLabel })}</strong>
      <span className="cu-live-detail">{t('cu.elapsed', { time })}</span>
      {activity.foregroundLeaseHeld && <span className="cu-live-detail">{t('cu.lease')}</span>}
      {failure && <span className="cu-live-detail" role="alert">{t('cu.stopError')}</span>}
      {receipt && <span className="cu-live-detail" role="status">{t('cu.cleaning')}</span>}
    </div>
    <div className="cu-live-actions">
      {activity.hotkeyRegistered && <kbd>{computerUseShortcutLabel}</kbd>}
      <button type="button" aria-busy={busy} disabled={busy} onClick={() => { void stop(); }}>{t(busy ? 'cu.stopping' : 'cu.stop')}</button>
    </div>
  </aside>;
}
