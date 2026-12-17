import { useLayoutEffect, useRef, useState } from 'react';
import type { MatterPresentationV1, MatterRun } from '@peer-agent/protocol';
import { clientApi } from '../../clientApi';
import { deterministicGateBlockedCode, formatDeterministicGateFact } from '../state/drawerState';

export function MatterVerification({ run, workspaceId, zh, presentation, reload }: {
  run: MatterRun; workspaceId: string; zh: boolean; presentation?: MatterPresentationV1; reload: () => void;
}) {
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState(false);
  const status = useRef<HTMLDivElement>(null);
  const restore = useRef(false);
  const keyboard = useRef(false);
  const v = run.verificationV2;
  const decision = v ? v.semantic_verification : run.legacyVerification;
  const suspect = v?.delivery_validity === 'error_stub_rejected' || run.deliveryValidity === 'error_stub_rejected';
  const blockedCode = presentation ? undefined : deterministicGateBlockedCode(v, run.git);
  const blocked = Boolean(blockedCode);
  const retry = !suspect && !blocked && decision?.state === 'infra_unavailable' && decision.retryable;
  useLayoutEffect(() => {
    if (restore.current && !retry) status.current?.focus({ preventScroll: true });
    if (!busy) restore.current = false;
  }, [busy, retry]);
  if (!presentation && !decision && !blocked && !suspect) return null;
  if (!presentation && !suspect && !blocked && decision?.state === 'skipped'
    && (decision.reason === 'owner_review_direct' || decision.reason === 'read_only_web_evidence')) {
    return null;
  }
  if (presentation && !retry && presentation.attentionFlags.length === 0 && presentation.tone !== 'danger' && presentation.tone !== 'warn') {
    return null;
  }
  const text = (cn: string, en: string) => zh ? cn : en;
  const locale = zh ? 'zh' : 'en';
  const title = presentation
    ? presentation.badgeLabel[locale]
    : suspect ? text('疑似异常输出（待确认）', 'Suspicious output')
    : blockedCode ? formatDeterministicGateFact(blockedCode, zh)
    : decision?.state === 'passed' ? text('核对通过', 'Verified')
    : decision?.state === 'rejected' ? text('核对未通过', 'Verification failed')
    : decision?.state === 'skipped' ? text('已跳过独立核验', 'Independent review skipped')
    : text('核对未执行（系统异常）', 'Verification unavailable');
  const detail = presentation
    ? (presentation.detailLine?.[locale] ?? '')
    : suspect || blocked ? '' : decision?.state === 'rejected'
    ? [decision.summary, ...decision.failed_criteria, ...decision.missing_evidence].join(' · ')
    : decision?.state === 'infra_unavailable' ? text('核验服务暂未完成，尚未评判代码质量', 'Code quality has not been assessed.')
    : decision?.state === 'skipped' ? '' : '';
  async function reverify(fromKeyboard: boolean) {
    if (busy) return;
    keyboard.current = fromKeyboard;
    restore.current = !!status.current?.contains(document.activeElement);
    setBusy(true);
    setFailed(false);
    try {
      const response = await clientApi.projectAgentVerifySession({ workspaceId, sessionId: run.sessionId });
      setFailed(!response.ok);
      await reload();
    } catch {
      setFailed(true);
    } finally {
      setBusy(false);
    }
  }
  const stateAttr = presentation ? presentation.tone : (suspect || blocked ? 'blocked' : decision?.state);
  return <div ref={status} className="matter-verification" data-state={stateAttr} data-keyboard={keyboard.current} tabIndex={-1} role="status">
    <span><strong>{title}</strong>
      <small>{failed ? text('重验未完成，请稍后再试', 'Retry later') : detail}</small>
    </span>
    {retry && <button className="matter-text-button" type="button" aria-disabled={busy}
      onClick={event => void reverify(event.detail === 0)}>{busy ? text('正在重验…', 'Verifying…') : text('一键重验', 'Retry')}</button>}
  </div>;
}
