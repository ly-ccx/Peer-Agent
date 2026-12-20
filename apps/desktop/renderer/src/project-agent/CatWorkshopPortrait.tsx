import type { BotAvatarHead, BotAvatarNeck } from '@peer-agent/protocol';
import { useId } from 'react';
import { CAT_INK, type CatCoat } from './botCatParts';

// The dressing table uses the prototype's still-life crop. Conversation and
// sidebar avatars use the expressive portrait (including their live mood).
const PORTRAIT_COATS = {
  calico: { base: '#FFFDF9', earIn: '#F7B7B2', iris: '#241F1E' },
  ginger: { base: '#F39B4B', earIn: '#F8C1B2', iris: '#241F1E' },
  tuxedo: { base: '#303036', earIn: '#F2B5B5', iris: '#241F1E' },
  siamese: { base: '#F4E5D2', earIn: '#D8B7A2', iris: '#4FA3E3' },
  blue: { base: '#7E8D9E', earIn: '#D9B1B2', iris: '#E39B2D' },
  black: { base: '#28272B', earIn: '#9D757E', iris: '#F6C744' },
  ragdoll: { base: '#FAF8F4', earIn: '#F4C2C2', iris: '#5FA8D3' },
  silver: { base: '#D9DFE4', earIn: '#F2BFC1', iris: '#49A078' },
} as const satisfies Record<CatCoat['id'], { base: string; earIn: string; iris: string }>;

export function CatWorkshopPortrait({ coatId, head, neck, accent }: {
  coatId: CatCoat['id']; head: BotAvatarHead; neck: BotAvatarNeck; accent: string;
}) {
  const clipId = useId();
  const coat = PORTRAIT_COATS[coatId];
  const ink = CAT_INK;
  const eyeFill = coat.iris;
  const earFill = coatId === 'siamese' ? '#5E4638' : coatId === 'calico' ? '#323035' : coat.base;
  const leftEarFill = coatId === 'calico' ? '#EC8C49' : earFill;
  return (
    <svg className="bot-avatar-portrait" viewBox="0 0 100 100" aria-hidden="true" focusable="false">
      <rect className="bot-avatar-backdrop" width="100" height="100" />
      <circle className="bot-cat-portrait-sheen" cx="80" cy="20" r="14" fill="#FFFFFF" />
      <g transform="translate(-4 6) rotate(19 52 72)">
        <path d="M23 54 L20 26 C20 23 24 22 27 25 L44 43 Z" fill={leftEarFill} stroke={ink} strokeWidth="3.2" strokeLinejoin="round" />
        <path d="M26 48 L25 32 L38 44 Z" fill={coat.earIn} />
        <path d="M79 54 L82 26 C82 23 78 22 75 25 L58 43 Z" fill={earFill} stroke={ink} strokeWidth="3.2" strokeLinejoin="round" />
        <path d="M76 48 L77 32 L64 44 Z" fill={coat.earIn} />
        <path d="M21 68 C21 46, 36 39, 51 39 C66 39, 81 46, 81 68 C81 86, 70 96, 51 96 C32 96, 21 86, 21 68 Z" fill={coat.base} stroke={ink} strokeWidth="3.2" />
        <clipPath id={clipId}><path d="M22.5 68 C22.5 47.5, 36.5 40.5, 51 40.5 C65.5 40.5, 79.5 47.5, 79.5 68 C79.5 85, 69 94.5, 51 94.5 C33 94.5, 22.5 85, 22.5 68 Z" /></clipPath>
        <g clipPath={`url(#${clipId})`}><PortraitMarkings coat={coatId} /></g>
        <circle cx="40" cy="66" r="4.3" fill={eyeFill} />
        <circle cx="38.7" cy="64.5" r="1.4" fill="#FFFFFF" />
        <circle cx="62" cy="66" r="4.3" fill={eyeFill} />
        <circle cx="60.7" cy="64.5" r="1.4" fill="#FFFFFF" />
        <ellipse cx="32" cy="73" rx="4.2" ry="2.4" fill="#F49A9A" opacity="0.65" />
        <ellipse cx="70" cy="73" rx="4.2" ry="2.4" fill="#F49A9A" opacity="0.65" />
        <ellipse cx="51" cy="71" rx="2.4" ry="1.7" fill="#E98888" />
        <path d="M45 75 Q48 79 51 75 Q54 79 57 75" fill="none" stroke={ink} strokeWidth="2.4" strokeLinecap="round" strokeLinejoin="round" />
        {neck !== 'none' && <g data-avatar-neck={neck}><PortraitNeck accessory={neck} accent={accent} /></g>}
        {head !== 'none' && <g data-avatar-head={head}><PortraitHead accessory={head} accent={accent} /></g>}
      </g>
      <g transform="translate(74 79)">
        <ellipse cx="8" cy="10" rx="11" ry="9" fill={coatId === 'black' ? '#333136' : '#FFFDF9'} stroke={ink} strokeWidth="3" />
        <circle cx="4.5" cy="8.5" r="1.8" fill="#F3A6A6" />
        <circle cx="8.5" cy="7" r="1.8" fill="#F3A6A6" />
        <circle cx="12.2" cy="9" r="1.8" fill="#F3A6A6" />
        <ellipse cx="8.3" cy="12" rx="3.4" ry="2.3" fill="#F3A6A6" />
      </g>
    </svg>
  );
}

function PortraitMarkings({ coat }: { coat: CatCoat['id'] }) {
  switch (coat) {
    case 'calico':
      return (
        <>
          <path d="M21 56 C24 38, 42 35, 50 47 C43 52, 34 54, 21 56Z" fill="#EC8C49" />
          <path d="M52 44 C64 38, 77 45, 79 62 C68 62, 60 56, 52 44Z" fill="#323035" />
        </>
      );
    case 'ginger':
      return (
        <>
          <path d="M45 43 L48 53 M53 42 L53 53 M61 44 L58 53" stroke="#B65B1E" strokeWidth="2.8" strokeLinecap="round" />
          <ellipse cx="50" cy="79" rx="18" ry="12" fill="#FFF4E6" />
        </>
      );
    case 'tuxedo':
      return <path d="M34 73 C42 62, 62 63, 68 78 L66 96 L32 96Z" fill="#FFFFFF" />;
    case 'siamese':
      return <ellipse cx="52" cy="69" rx="16" ry="12" fill="#6D5344" opacity="0.88" />;
    case 'ragdoll':
      return (
        <>
          <path d="M25 46 C35 37, 47 41, 47 54 L27 59Z" fill="#9AA8B7" />
          <path d="M55 43 C67 39, 78 48, 77 61 L58 57Z" fill="#9AA8B7" />
        </>
      );
    case 'silver':
      return <path d="M44 43 L47 52 M52 42 L52 52 M60 44 L57 52" stroke="#7E8A94" strokeWidth="2.4" strokeLinecap="round" />;
    default: return null;
  }
}

function PortraitHead({ accessory, accent }: { accessory: BotAvatarHead; accent: string }) {
  switch (accessory) {
    case 'beret':
      return (
        <g transform="translate(52 34) rotate(-8)">
          <ellipse cx="0" cy="4" rx="22" ry="9" fill={accent} stroke="#241F1E" strokeWidth="2.6" />
          <path d="M0 -5 L3 -10" stroke="#241F1E" strokeWidth="2.6" strokeLinecap="round" />
        </g>
      );
    case 'glasses':
      return (
        <g stroke="#241F1E" strokeWidth="2.4" fill="rgba(255,255,255,0.28)">
          <circle cx="40" cy="66" r="8.2" />
          <circle cx="62" cy="66" r="8.2" />
          <path d="M48.2 66 H53.8" fill="none" />
        </g>
      );
    case 'beanie':
      return (
        <g transform="translate(52 35)">
          <path d="M-19 8 C-18 -8, 18 -8, 19 8 Z" fill={accent} stroke="#241F1E" strokeWidth="2.5" />
          <rect x="-21" y="5" width="42" height="7" rx="3.5" fill={accent} stroke="#241F1E" strokeWidth="2.4" />
          <circle cx="0" cy="-7" r="4.5" fill="#FFFDF9" stroke="#241F1E" strokeWidth="2.2" />
        </g>
      );
    case 'vermeer':
      return (
        <>
          <circle cx="24" cy="70" r="4.4" fill="#FFFDF9" stroke="#241F1E" strokeWidth="2" />
          <circle cx="22.8" cy="68.8" r="1.2" fill="#FFFFFF" />
        </>
      );
    case 'straw':
      return (
        <g transform="translate(52 35) rotate(-5)">
          <ellipse cx="0" cy="7" rx="28" ry="6.5" fill="#F2D184" stroke="#241F1E" strokeWidth="2.4" />
          <path d="M-14 6 C-13 -7, 13 -7, 14 6 Z" fill="#F2D184" stroke="#241F1E" strokeWidth="2.4" />
          <path d="M-14 4 H14" stroke={accent} strokeWidth="3.2" />
        </g>
      );
    case 'headphones':
      return (
        <>
          <path d="M21 63 C20 33, 84 33, 83 63" fill="none" stroke="#241F1E" strokeWidth="4" strokeLinecap="round" />
          <rect x="15" y="57" width="9" height="16" rx="4.5" fill={accent} stroke="#241F1E" strokeWidth="2.3" />
          <rect x="78" y="57" width="9" height="16" rx="4.5" fill={accent} stroke="#241F1E" strokeWidth="2.3" />
        </>
      );
    case 'crown':
      return (
        <g transform="translate(52 34) rotate(-5)">
          <path d="M-12 7 L-15 -6 L-5 1 L0 -9 L5 1 L15 -6 L12 7 Z" fill="#F9CA4B" stroke="#241F1E" strokeWidth="2.4" strokeLinejoin="round" />
          <circle cx="0" cy="2" r="2.2" fill={accent} />
        </g>
      );
    case 'none': return null;
  }
}

function PortraitNeck({ accessory, accent }: { accessory: BotAvatarNeck; accent: string }) {
  switch (accessory) {
    case 'bowtie':
      return (
        <g transform="translate(50 87)">
          <path d="M-12 -5 L0 0 L-12 5 Z M12 -5 L0 0 L12 5 Z" fill={accent} stroke="#241F1E" strokeWidth="2.2" strokeLinejoin="round" />
          <circle cx="0" cy="0" r="3.4" fill="#FFFDF9" stroke="#241F1E" strokeWidth="2" />
        </g>
      );
    case 'scarf':
      return (
        <>
          <path d="M26 83 Q51 94 76 82 L75 94 Q51 102 27 94 Z" fill={accent} stroke="#241F1E" strokeWidth="2.5" strokeLinejoin="round" />
          <path d="M58 88 L64 102 L53 102 L50 89 Z" fill={accent} stroke="#241F1E" strokeWidth="2.3" strokeLinejoin="round" />
        </>
      );
    case 'sweater':
      return (
        <>
          <path d="M25 85 Q51 93 77 85 L79 102 L23 102 Z" fill={accent} stroke="#241F1E" strokeWidth="2.6" />
          <path d="M35 90 V101 M45 92 V101 M55 92 V101 M65 90 V101" stroke="rgba(255,255,255,0.45)" strokeWidth="2" strokeLinecap="round" />
        </>
      );
    case 'moon':
      return (
        <>
          <path d="M28 84 Q51 93 74 84" fill="none" stroke={accent} strokeWidth="4.5" strokeLinecap="round" />
          <circle cx="51" cy="91" r="5" fill="#F8CA4D" stroke="#241F1E" strokeWidth="2.2" />
          <path d="M52.5 88.5 A3 3 0 1 0 52.5 93.5 A2.2 2.2 0 1 1 52.5 88.5Z" fill="#FFF9E0" />
        </>
      );
    case 'sailor':
      return (
        <>
          <path d="M26 84 L51 96 L76 84 L72 99 L51 103 L30 99 Z" fill={accent} stroke="#241F1E" strokeWidth="2.4" strokeLinejoin="round" />
          <path d="M33 88 L51 96 L69 88" fill="none" stroke="#FFFFFF" strokeWidth="2" />
        </>
      );
    case 'cape':
      return (
        <>
          <path d="M24 85 Q51 92 78 85 L84 103 L18 103 Z" fill={accent} stroke="#241F1E" strokeWidth="2.5" />
          <circle cx="51" cy="89" r="3.2" fill="#F8CA4D" stroke="#241F1E" strokeWidth="1.8" />
        </>
      );
    case 'none': return null;
  }
}
