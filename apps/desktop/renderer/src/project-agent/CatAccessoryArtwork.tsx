import type { BotAvatarHead, BotAvatarNeck } from '@peer-agent/protocol';

type Accessory = { part: 'head'; accessory: BotAvatarHead } | { part: 'neck'; accessory: BotAvatarNeck };

/** Standalone 48-unit illustrations from the dressing table prototype. */
export function CatAccessoryArtwork(props: Accessory & { accent: string }) {
  return (
    <svg className="bot-cat-accessory-art" width="44" height="44" viewBox="0 0 48 48" aria-hidden="true" focusable="false">
      {props.part === 'head'
        ? <HeadArtwork accessory={props.accessory} accent={props.accent} />
        : <NeckArtwork accessory={props.accessory} accent={props.accent} />}
    </svg>
  );
}

const INK = 'light-dark(#241F1E, #1A1818)';
const MUTED_STROKE = 'light-dark(rgba(24,24,28,0.26), rgba(255,255,255,0.28))';

function HeadArtwork({ accessory, accent }: { accessory: BotAvatarHead; accent: string }) {
  const lensFill = 'light-dark(rgba(255,255,255,0.65), rgba(255,255,255,0.16))';
  const frameCol = 'light-dark(#241F1E, #E2E4EA)';
  const bandCol = 'light-dark(#241F1E, #D6D8E0)';
  switch (accessory) {
    case 'none':
      return (
        <>
          <path d="M12 27 L10 14 C10 12.5 12 12 13.5 13.5 L20 20 Q24 18.5 28 20 L34.5 13.5 C36 12 38 12.5 38 14 L36 27" fill="none" stroke={MUTED_STROKE} strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" strokeDasharray="3 3" />
          <path d="M15 33 Q24 37 33 33" fill="none" stroke={MUTED_STROKE} strokeWidth="2" strokeLinecap="round" strokeDasharray="3 3" />
        </>
      );
    case 'beret':
      return (
        <g transform="translate(24 26) rotate(-10)">
          <ellipse cx="0" cy="2" rx="16.5" ry="7.8" fill={accent} stroke={INK} strokeWidth="2.2" />
          <path d="M-9 -1 C-4 -4, 4 -4, 9 -1" fill="none" stroke="rgba(255,255,255,0.45)" strokeWidth="1.8" strokeLinecap="round" />
          <path d="M0 -6 L2.5 -11" stroke={INK} strokeWidth="2.3" strokeLinecap="round" />
          <path d="M-12 7.5 Q0 10.5 12 7.5" fill="none" stroke={INK} strokeWidth="2" strokeLinecap="round" />
        </g>
      );
    case 'glasses':
      return (
        <g stroke={frameCol} strokeWidth="2.3" strokeLinecap="round">
          <circle cx="15.5" cy="25" r="7.5" fill={lensFill} />
          <circle cx="32.5" cy="25" r="7.5" fill={lensFill} />
          <path d="M23 24.5 Q24 22.8 25 24.5" fill="none" />
          <path d="M6.5 23 L8 24.5 M41.5 23 L40 24.5" fill="none" />
          <path d="M12.5 22.5 L15 20.5 M29.5 22.5 L32 20.5" stroke={accent} strokeWidth="1.8" opacity="0.85" />
        </g>
      );
    case 'beanie':
      return (
        <g transform="translate(24 27)">
          <circle cx="0" cy="-14" r="4.3" fill="#FFFDF9" stroke={INK} strokeWidth="2" />
          <path d="M-14 3 C-13.5 -11, 13.5 -11, 14 3 Z" fill={accent} stroke={INK} strokeWidth="2.2" />
          <path d="M-5 -8 L-5 2 M0 -9.5 L0 2 M5 -8 L5 2" stroke="rgba(255,255,255,0.35)" strokeWidth="1.6" strokeLinecap="round" />
          <rect x="-16" y="1.5" width="32" height="7" rx="3.5" fill={accent} stroke={INK} strokeWidth="2.2" />
          <path d="M-9 2.5 V7.5 M-3 2.5 V7.5 M3 2.5 V7.5 M9 2.5 V7.5" stroke="rgba(255,255,255,0.4)" strokeWidth="1.5" strokeLinecap="round" />
        </g>
      );
    case 'vermeer':
      return (
        <>
          <path d="M24 10 C27 10, 28.5 13, 26.5 15.5 L24 18" fill="none" stroke="#E5B23E" strokeWidth="2.3" strokeLinecap="round" />
          <circle cx="24" cy="18.5" r="2.2" fill="#F8CA4D" stroke={INK} strokeWidth="1.6" />
          <circle cx="24" cy="29.5" r="9" fill="#FFFDF8" stroke={INK} strokeWidth="2.2" />
          <path d="M18 33 A7.5 7.5 0 0 0 30.5 32.5" fill="none" stroke={accent} strokeWidth="2.4" strokeLinecap="round" opacity="0.32" />
          <circle cx="20.8" cy="26.2" r="2.4" fill="#FFFFFF" />
          <circle cx="28" cy="24" r="1.1" fill="#FFFFFF" opacity="0.8" />
        </>
      );
    case 'straw':
      return (
        <g transform="translate(24 26) rotate(-6)">
          <ellipse cx="0" cy="4.5" rx="19" ry="5.5" fill="#F2D184" stroke={INK} strokeWidth="2.2" />
          <path d="M-10.5 3.5 C-10 -9.5, 10 -9.5, 10.5 3.5 Z" fill="#F5D994" stroke={INK} strokeWidth="2.2" />
          <path d="M-10.4 1.5 Q0 3.8 10.4 1.5" fill="none" stroke={accent} strokeWidth="3.6" strokeLinecap="round" />
          <path d="M8.5 2 L14 6.5" stroke={accent} strokeWidth="2.4" strokeLinecap="round" />
        </g>
      );
    case 'headphones':
      return (
        <>
          <path d="M11 26 C11 11, 37 11, 37 26" fill="none" stroke={bandCol} strokeWidth="3.2" strokeLinecap="round" />
          <rect x="7" y="21.5" width="7.5" height="14" rx="3.75" fill={accent} stroke={INK} strokeWidth="2" />
          <rect x="33.5" y="21.5" width="7.5" height="14" rx="3.75" fill={accent} stroke={INK} strokeWidth="2" />
          <path d="M9.8 25 V32 M38.2 25 V32" stroke="rgba(255,255,255,0.45)" strokeWidth="1.5" strokeLinecap="round" />
        </>
      );
    case 'crown':
      return (
        <g transform="translate(24 27) rotate(-5)">
          <path d="M-13 8 L-15.5 -6 L-6 1.5 L0 -10.5 L6 1.5 L15.5 -6 L13 8 Z" fill="#F9CA4B" stroke={INK} strokeWidth="2.2" strokeLinejoin="round" />
          <path d="M-11 4.5 H11" stroke="rgba(255,255,255,0.5)" strokeWidth="1.5" strokeLinecap="round" />
          <circle cx="0" cy="1.2" r="2.8" fill={accent} stroke={INK} strokeWidth="1.4" />
          <circle cx="-7.5" cy="2.6" r="1.4" fill="#FFFDF9" />
          <circle cx="7.5" cy="2.6" r="1.4" fill="#FFFDF9" />
        </g>
      );
  }
}

function NeckArtwork({ accessory, accent }: { accessory: BotAvatarNeck; accent: string }) {
  switch (accessory) {
    case 'none':
      return (
        <>
          <path d="M10 21 Q24 31 38 21" fill="none" stroke={MUTED_STROKE} strokeWidth="2.4" strokeLinecap="round" strokeDasharray="3.2 3.2" />
          <circle cx="24" cy="29" r="3" fill="none" stroke={MUTED_STROKE} strokeWidth="1.8" strokeDasharray="2 2" />
        </>
      );
    case 'bowtie':
      return (
        <g transform="translate(24 24)">
          <path d="M-16 -8.5 L-1 0 L-16 8.5 Q-18 0 -16 -8.5 Z" fill={accent} stroke={INK} strokeWidth="2.2" strokeLinejoin="round" />
          <path d="M16 -8.5 L1 0 L16 8.5 Q18 0 16 -8.5 Z" fill={accent} stroke={INK} strokeWidth="2.2" strokeLinejoin="round" />
          <path d="M-11 -2 L-6 0 M11 -2 L6 0" stroke="rgba(255,255,255,0.45)" strokeWidth="1.6" strokeLinecap="round" />
          <circle cx="0" cy="0" r="4.4" fill="#FFFDF9" stroke={INK} strokeWidth="2.1" />
        </g>
      );
    case 'scarf':
      return (
        <>
          <path d="M27 24 L32 39 L22 39 L20 26 Z" fill={accent} stroke={INK} strokeWidth="2.1" strokeLinejoin="round" />
          <path d="M9 15 Q24 23 39 15 L38 26 Q24 32 10 26 Z" fill={accent} stroke={INK} strokeWidth="2.2" strokeLinejoin="round" />
          <path d="M14 21 Q24 26 34 21" fill="none" stroke="rgba(255,255,255,0.42)" strokeWidth="1.7" strokeLinecap="round" />
          <path d="M24 35 V39 M28 35 V39" stroke="rgba(255,255,255,0.45)" strokeWidth="1.4" strokeLinecap="round" />
        </>
      );
    case 'sweater':
      return (
        <>
          <path d="M9 17 Q24 23 39 17 L41 34 Q24 38 7 34 Z" fill={accent} stroke={INK} strokeWidth="2.2" strokeLinejoin="round" />
          <path d="M15 21 V33 M21 22.5 V34 M27 22.5 V34 M33 21 V33" stroke="rgba(255,255,255,0.48)" strokeWidth="2" strokeLinecap="round" />
        </>
      );
    case 'moon':
      return (
        <>
          <path d="M9 17 Q24 26 39 17" fill="none" stroke={accent} strokeWidth="5" strokeLinecap="round" />
          <path d="M9 17 Q24 26 39 17" fill="none" stroke={INK} strokeWidth="1.3" strokeLinecap="round" opacity="0.35" />
          <circle cx="24" cy="29.5" r="7.5" fill="#F8CA4D" stroke={INK} strokeWidth="2.2" />
          <path d="M26 25.5 A4.4 4.4 0 1 0 26 33.5 A3.2 3.2 0 1 1 26 25.5 Z" fill="#FFF9E0" />
        </>
      );
    case 'sailor':
      return (
        <>
          <path d="M9 14 L24 25 L39 14 L36 33 L24 37 L12 33 Z" fill={accent} stroke={INK} strokeWidth="2.2" strokeLinejoin="round" />
          <path d="M14 18.5 L24 26.5 L34 18.5" fill="none" stroke="#FFFFFF" strokeWidth="2.2" strokeLinecap="round" strokeLinejoin="round" />
          <circle cx="24" cy="29" r="2.2" fill="#FFFDF9" stroke={INK} strokeWidth="1.4" />
        </>
      );
    case 'cape':
      return (
        <>
          <path d="M12 16 Q24 21 36 16 L41 36 Q24 39.5 7 36 Z" fill={accent} stroke={INK} strokeWidth="2.2" strokeLinejoin="round" />
          <path d="M16 23 L13 34 M32 23 L35 34" stroke="rgba(255,255,255,0.34)" strokeWidth="1.6" strokeLinecap="round" />
          <circle cx="24" cy="19.5" r="3.6" fill="#F8CA4D" stroke={INK} strokeWidth="1.9" />
        </>
      );
  }
}
