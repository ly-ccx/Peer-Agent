import type { UpdaterDownloadStage } from '@peer-agent/protocol';

const geometry = {
  md: { diameter: 28, radius: 11.5, strokeWidth: 2.75 },
  sm: { diameter: 16, radius: 6.25, strokeWidth: 2 },
  xs: { diameter: 14, radius: 5.25, strokeWidth: 2 },
} as const;

export function UpdateProgressRing({ size, percent, stage }: {
  readonly size: keyof typeof geometry;
  readonly percent?: number;
  readonly stage?: UpdaterDownloadStage;
}) {
  const { diameter, radius, strokeWidth } = geometry[size];
  const center = diameter / 2;
  const circumference = 2 * Math.PI * radius;
  const verifying = stage === 'verifying';
  const display = verifying ? 100 : Math.min(100, Math.max(0, percent ?? 0));
  const visualPercent = display === 100 ? 100 : Math.min(99.5, Math.max(1.5, display));
  const number = Math.round(display);
  return (
    <span className="update-progress-ring" data-percent={display} aria-hidden="true">
      <svg width={diameter} height={diameter} viewBox={`0 0 ${diameter} ${diameter}`} fill="none">
        <circle className="update-progress-ring-track" cx={center} cy={center} r={radius} strokeWidth={strokeWidth} />
        <circle
          className={`update-progress-ring-arc${verifying ? ' motion-pulse-soft' : ''}`}
          cx={center}
          cy={center}
          r={radius}
          strokeWidth={strokeWidth}
          strokeLinecap="round"
          transform={`rotate(-90 ${center} ${center})`}
          strokeDasharray={circumference}
          strokeDashoffset={circumference * (1 - visualPercent / 100)}
          opacity={display <= 0.05 ? 0 : 1}
        />
      </svg>
      {size === 'md' && (percent !== undefined || verifying) ? <span className="bot-upgrade-value" data-digits={String(number).length}>{number}</span> : null}
    </span>
  );
}
