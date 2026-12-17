import type { MatterPresentationV1, SessionVerificationDetail } from '@peer-agent/protocol';

export type VerdictStrip = { label: string; tone: 'good' | 'warn' | 'danger' | undefined };

/**
 * The strip button titles what the host concluded. When authoritative `MatterPresentationV1`
 * is present, it is the single source of truth (ADR 164 §5.2).
 */
export function verdictStrip(
  verification: SessionVerificationDetail,
  isZh: boolean,
  presentation?: MatterPresentationV1 | null,
): VerdictStrip {
  if (presentation) {
    const tone = presentation.tone === 'good' || presentation.tone === 'warn' || presentation.tone === 'danger'
      ? presentation.tone
      : undefined;
    return {
      label: presentation.badgeLabel[isZh ? 'zh' : 'en'],
      tone,
    };
  }
  if (verification.checks.some((check) => check.name === 'independent_verifier' && check.reason === 'not_required')) {
    return { label: isZh ? '无需核验' : 'Not required', tone: undefined };
  }
  if (verification.outcome === 'passed') return { label: isZh ? '核验通过' : 'Verified', tone: 'good' };
  if (verification.outcome === 'failed') return { label: isZh ? '核验未通过' : 'Verdict failed', tone: 'danger' };
  return { label: isZh ? '核验中' : 'Verifying', tone: undefined };
}
