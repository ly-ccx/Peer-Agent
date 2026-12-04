import { useId } from 'react';
import type { CraftedObjectKind } from './craftedObjectKind';

function artwork(kind: CraftedObjectKind, id: string) {
  switch (kind) {
    case "markdown": return <>
      <defs>
        <linearGradient id={`${id}-g2`} x1="9" y1="6" x2="27" y2="30" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stopColor="var(--craft-icon-page-top)" />
          <stop offset="100%" stopColor="var(--craft-icon-page-bottom)" />
        </linearGradient>
      </defs>
      <path d="M10.5 7.5C10.5 6.67 11.17 6 12 6H20.6L26 11.4V27.5C26 28.33 25.33 29 24.5 29H12C11.17 29 10.5 28.33 10.5 27.5V7.5Z" fill={`url(#${id}-g2)`} stroke="var(--craft-icon-page-edge)" strokeWidth="1" />
      <path d="M20.5 6V10.2C20.5 10.92 21.08 11.5 21.8 11.5H26L20.5 6Z" fill="var(--craft-icon-fold)" />
      <rect x="13.5" y="13.5" width="8.5" height="1.8" rx="0.9" fill="var(--craft-icon-ink)" />
      <rect x="13.5" y="17" width="9.5" height="1.5" rx="0.75" fill="var(--craft-icon-rule)" />
      <rect x="13.5" y="20" width="6.5" height="1.5" rx="0.75" fill="var(--craft-icon-rule)" />
      <rect x="13.2" y="23.2" width="10" height="3.8" rx="1.6" fill="var(--craft-icon-badge)" />
      <text x="18.2" y="26" textAnchor="middle" fontFamily="-apple-system,sans-serif" fontSize="3.1" fontWeight="800" letterSpacing="0.2" fill="var(--craft-icon-ink)">MD</text>
    </>;
    case "diff": return <>
      <rect x="7" y="8" width="22" height="20" rx="4.5" fill="var(--craft-icon-card)" stroke="var(--craft-icon-card-edge)" />
      <rect x="9.5" y="11.2" width="17" height="4.2" rx="1.5" fill="var(--craft-icon-added-fill)" />
      <path d="M11.6 13.3h2.4M12.8 12.1v2.4" stroke="var(--craft-icon-added)" strokeWidth="1.35" strokeLinecap="round" />
      <rect x="16" y="12.6" width="8.2" height="1.4" rx="0.7" fill="var(--craft-icon-added-ink)" />
      <rect x="11.5" y="17.4" width="11.5" height="1.4" rx="0.7" fill="var(--craft-icon-code)" />
      <rect x="9.5" y="20.6" width="17" height="4.2" rx="1.5" fill="var(--craft-icon-removed-fill)" />
      <path d="M11.6 22.7h2.4" stroke="var(--craft-icon-removed)" strokeWidth="1.35" strokeLinecap="round" />
      <rect x="16" y="22" width="6.2" height="1.4" rx="0.7" fill="var(--craft-icon-removed-ink)" />
    </>;
    case "terminal": return <>
      <circle cx="8" cy="8" r="1.2" fill="var(--craft-icon-red)" opacity="0.85" />
      <circle cx="11.6" cy="8" r="1.2" fill="var(--craft-icon-amber)" opacity="0.85" />
      <circle cx="15.2" cy="8" r="1.2" fill="var(--craft-icon-green)" opacity="0.85" />
      <path d="M7 11.5h22" stroke="var(--craft-icon-divider)" />
      <path d="M9.5 16.5L13.5 19.5L9.5 22.5" stroke="var(--craft-icon-prompt)" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" />
      <rect x="15.5" y="21.2" width="7" height="1.8" rx="0.9" fill="var(--craft-icon-cursor)" />
      <circle cx="26.5" cy="25.5" r="5" fill="var(--craft-icon-verified)" stroke="var(--craft-icon-badge-edge)" strokeWidth="1.6" />
      <path d="M24.4 25.5L25.9 27L28.7 24.1" stroke="var(--craft-icon-check)" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" />
    </>;
    case "pr": return <>
      <path d="M12.5 13.5V22.5" stroke="var(--craft-icon-rail)" strokeWidth="2.1" strokeLinecap="round" />
      <path d="M23.5 22.5V16.8C23.5 14.3 21.7 12.5 19.2 12.5H17.2" stroke="var(--craft-icon-merge)" strokeWidth="2.1" strokeLinecap="round" />
      <path d="M19.2 10.2L16.7 12.5L19.2 14.8" stroke="var(--craft-icon-merge)" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" />
      <circle cx="12.5" cy="11" r="2.7" fill="var(--craft-icon-node)" stroke="var(--craft-icon-rail)" strokeWidth="2" />
      <circle cx="12.5" cy="25" r="2.7" fill="var(--craft-icon-node)" stroke="var(--craft-icon-rail)" strokeWidth="2" />
      <circle cx="23.5" cy="25" r="2.7" fill="var(--craft-icon-rail)" />
    </>;
    case "screenshot": return <>
      <rect x="7" y="9" width="22" height="18" rx="4" fill="var(--craft-icon-frame)" stroke="var(--craft-icon-edge)" />
      <circle cx="13" cy="14.5" r="2.2" fill="var(--craft-icon-sun)" />
      <path d="M8.5 24.5L15.2 18.2C15.8 17.6 16.8 17.6 17.4 18.2L20.5 21.3L22.6 19.4C23.2 18.9 24.1 18.9 24.6 19.5L27.5 24.5H8.5Z" fill="var(--craft-icon-ridge)" />
      <path d="M8.5 24.5L15.2 18.2C15.8 17.6 16.8 17.6 17.4 18.2L23.5 24.5H8.5Z" fill="var(--craft-icon-mountain)" opacity="0.72" />
    </>;
    case "canvas": return <>
      <rect x="7" y="8.5" width="22" height="19" rx="4" fill="var(--craft-icon-pane)" stroke="var(--craft-icon-edge)" />
      <rect x="9.5" y="11" width="6.5" height="14" rx="2" fill="var(--craft-icon-sidebar)" />
      <rect x="18" y="11" width="8.5" height="6" rx="2" fill="var(--craft-icon-block)" opacity="0.82" />
      <rect x="18" y="19" width="8.5" height="6" rx="2" fill="var(--craft-icon-footer)" />
    </>;
    case "matter": return <>
      <defs>
        <linearGradient id={`${id}-g2`} x1="7" y1="11" x2="29" y2="28" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stopColor="var(--craft-icon-cover-top)" />
          <stop offset="100%" stopColor="var(--craft-icon-cover-bottom)" />
        </linearGradient>
      </defs>
      <path d="M8.5 11.5C8.5 10.1 9.6 9 11 9H16.2C17 9 17.7 9.4 18.2 10L19.4 11.5H25C26.4 11.5 27.5 12.6 27.5 14V16H8.5V11.5Z" fill="var(--craft-icon-tab)" />
      <rect x="7.5" y="12.5" width="21" height="15" rx="3.8" fill={`url(#${id}-g2)`} stroke="var(--craft-icon-cover-edge)" />
      <circle cx="12.5" cy="17.8" r="2.2" fill="var(--craft-icon-seal)" />
      <path d="M11.6 17.8L12.3 18.5L13.6 17.1" stroke="var(--craft-icon-tab)" strokeWidth="1.3" strokeLinecap="round" strokeLinejoin="round" />
      <rect x="16.5" y="17" width="8.5" height="1.6" rx="0.8" fill="var(--craft-icon-ink)" />
      <circle cx="12.5" cy="22.8" r="1.8" stroke="var(--craft-icon-circle)" strokeWidth="1.2" />
      <rect x="16.5" y="22.1" width="6.2" height="1.5" rx="0.75" fill="var(--craft-icon-rule)" />
    </>;
    case "browser": return <>
      <circle cx="18" cy="18" r="9.5" fill="var(--craft-icon-globe)" stroke="var(--craft-icon-ink)" strokeWidth="1.7" />
      <ellipse cx="18" cy="18" rx="4.4" ry="9.5" stroke="var(--craft-icon-ink)" strokeWidth="1.4" opacity="0.78" />
      <path d="M9 15h18M9 21h18" stroke="var(--craft-icon-ink)" strokeWidth="1.35" opacity="0.62" />
    </>;
  }
}

export function CraftedObjectIcon({ kind, size = 36 }: { kind: CraftedObjectKind; size?: number }) {
  const id = useId();
  return <svg data-crafted-kind={kind} width={size} height={size} viewBox="0 0 36 36" fill="none" aria-hidden="true" focusable="false">
    <defs>
      <linearGradient id={`${id}-g1`} x1="0" y1="0" x2="36" y2="36" gradientUnits="userSpaceOnUse">
        <stop offset="0%" stopColor="var(--craft-icon-top)" />
        <stop offset="100%" stopColor="var(--craft-icon-bottom)" />
      </linearGradient>
    </defs>
    <rect x="1" y="1" width="34" height="34" rx="10" fill={`url(#${id}-g1)`} stroke="var(--craft-icon-edge)" />
    <path d={kind === 'terminal' ? 'M6 1.6h24' : 'M5 1.5h26'} stroke="var(--craft-icon-glint)" strokeLinecap="round" />
    {artwork(kind, id)}
  </svg>;
}
