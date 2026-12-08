import type { CSSProperties } from 'react';
import { useId } from 'react';
import {
  executorKindFromRuntime,
  resolveRuntimeBrandId,
  runtimeBrandInk,
  runtimeBrandLabel,
  runtimeBrandMark,
} from './runtimeBrandCatalog';
import './styles/runtime-brand-icon.css';

export { executorKindFromRuntime };

export type ExecutorKind = 'peer' | 'claude-code' | 'codex' | 'opencode' | 'gemini-cli' | 'acp';

export function FrozenExecutorBadge({ identity }: {
  identity?: { runRuntimeKind?: string | null; manifestId?: string | null };
}) {
  if (!identity?.runRuntimeKind || identity.runRuntimeKind === 'peer') return null;
  const manifestId = identity.manifestId || identity.runRuntimeKind;
  const kind = executorKindFromRuntime(identity.runRuntimeKind, identity.manifestId);
  return <ExecutorIcon kind={kind} manifestId={manifestId} size={14} title={executorDisplayName(kind, false)} />;
}

export interface ExecutorIconProps {
  readonly kind?: string;
  readonly manifestId?: string | null;
  readonly brandTone?: 'brand' | 'mono';
  readonly size?: number;
  readonly className?: string;
  readonly title?: string;
  readonly flowing?: boolean;
}

const EXECUTOR_NAMES: Record<ExecutorKind, string> = {
  peer: 'Peer Native CLI',
  'claude-code': 'Claude Code',
  codex: 'Codex CLI',
  acp: 'ACP',
  opencode: 'OpenCode',
  'gemini-cli': 'Gemini CLI',
};

export function executorDisplayName(kind: string, isZh: boolean): string {
  if (kind === 'peer') return isZh ? 'Peer 小猫 CLI' : EXECUTOR_NAMES.peer;
  if (Object.hasOwn(EXECUTOR_NAMES, kind)) return EXECUTOR_NAMES[kind as ExecutorKind];
  const brand = resolveRuntimeBrandId(kind);
  return brand ? runtimeBrandLabel(brand) : EXECUTOR_NAMES.acp;
}

const ROOT_ATTR: Readonly<Record<string, string>> = {
  fill: 'fill',
  'fill-rule': 'fillRule',
  stroke: 'stroke',
  'stroke-width': 'strokeWidth',
  'stroke-linecap': 'strokeLinecap',
  'stroke-linejoin': 'strokeLinejoin',
  'clip-rule': 'clipRule',
};

function brandTarget(kind: string, manifestId?: string | null): string | null {
  if (manifestId && manifestId !== 'peer') return resolveRuntimeBrandId(manifestId);
  if (!kind || kind === 'peer') return null;
  return resolveRuntimeBrandId(kind);
}

/** Neutral cube for a custom ACP engine that has no official mark. */
function NeutralCube() {
  return <path d="m8 2 5 3v6l-5 3-5-3V5Zm-5 3 5 3 5-3M8 8v6" stroke="currentColor" strokeWidth="1.5" strokeLinejoin="round" />;
}

export function ExecutorIcon({
  kind = 'peer',
  manifestId = null,
  brandTone = 'brand',
  size = 14,
  className,
  title,
  flowing = false,
}: ExecutorIconProps) {
  const instanceId = useId();
  const maskId = `peer-executor-mask-${instanceId}`;
  const gradientId = `peer-executor-flow-${instanceId}`;
  const brandId = brandTarget(kind, manifestId);
  const mark = brandId ? runtimeBrandMark(brandId) : null;
  const labelled = title ? { role: 'img' as const, 'aria-label': title } : { 'aria-hidden': true as const };
  if (mark && brandId) {
    const ink = runtimeBrandInk(brandId, brandTone);
    const root = Object.fromEntries(Object.entries(mark.root ?? {}).flatMap(([name, value]) => {
      const prop = ROOT_ATTR[name];
      return prop ? [[prop, value]] : [];
    }));
    return (
      <svg
        viewBox={mark.viewBox}
        width={size}
        height={size}
        focusable="false"
        className={['runtime-brand-icon', className].filter(Boolean).join(' ')}
        data-executor-kind={kind}
        data-runtime-brand={brandId}
        data-brand-tone={brandTone}
        style={{ '--runtime-brand-paper': ink.paper, '--runtime-brand-obsidian': ink.obsidian } as CSSProperties}
        {...labelled}
        {...root}
        dangerouslySetInnerHTML={{ __html: mark.inner }}
      />
    );
  }
  const neutral = kind !== 'peer' || (manifestId != null && manifestId !== 'peer');
  return (
    <svg viewBox="0 0 16 16" width={size} height={size} fill="none" focusable="false"
      className={className} data-executor-kind={kind} data-runtime-brand={neutral ? 'cube' : 'peer'}
      role={title ? 'img' : undefined} aria-label={title} aria-hidden={title ? undefined : true}>
      {title ? <title>{title}</title> : null}
      {neutral ? <NeutralCube /> : (
        <>
          <defs>
            <mask id={maskId} maskUnits="userSpaceOnUse" x="0" y="0" width="16" height="16">
              <path d="M3.2 6.8 C2.9 4.7 3.5 2.5 4.6 2.4 C5.6 2.3 6.5 3.6 7.0 4.3 C7.6 4.1 8.4 4.1 9.0 4.3 C9.5 3.6 10.4 2.3 11.4 2.4 C12.5 2.5 13.1 4.7 12.8 6.8 C13.3 7.7 13.5 8.7 13.3 9.7 C12.9 12.1 10.9 13.6 8.0 13.6 C5.1 13.6 3.1 12.1 2.7 9.7 C2.5 8.7 2.7 7.7 3.2 6.8 Z"
                fill="white" />
              <rect x="5.4" y="7.5" width="1.15" height="2.0" rx="0.58" fill="black" />
              <rect x="8.8" y="7.5" width="1.15" height="2.0" rx="0.58" fill="black" />
            </mask>
            {flowing ? (
              <linearGradient id={gradientId} gradientUnits="userSpaceOnUse" x1="0" y1="0" x2="12" y2="12" spreadMethod="repeat">
                <stop offset="0" stopColor="var(--state-iridescent-blue)" />
                <stop offset=".2" stopColor="var(--state-iridescent-lilac)" />
                <stop offset=".4" stopColor="var(--state-iridescent-rose)" />
                <stop offset=".6" stopColor="var(--state-iridescent-apricot)" />
                <stop offset=".8" stopColor="var(--state-iridescent-mint)" />
                <stop offset="1" stopColor="var(--state-iridescent-blue)" />
              </linearGradient>
            ) : null}
          </defs>
          {flowing ? (
            <g mask={`url(#${maskId})`}>
              {/* Half the strip spans one 24-unit horizontal repeat of the diagonal gradient. */}
              <rect className="motion-iridescent-flow" width="48" height="16" fill={`url(#${gradientId}) currentColor`} />
            </g>
          ) : <rect width="16" height="16" fill="currentColor" mask={`url(#${maskId})`} />}
        </>
      )}
    </svg>
  );
}
