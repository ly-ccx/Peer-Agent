import type { BotAvatar as BotAvatarModel } from '@peer-agent/protocol';
import { useEffect, useState, type CSSProperties } from 'react';
import { clientApi } from '../clientApi';
import { CAT_INK, resolveCatAvatarConfig, type CatCoat } from './botCatParts';
import { ExecutorIcon, type ExecutorKind } from './ExecutorIcon';
import { useAvatarMotion } from './state/useAvatarMotion';
import { botAvatarExpression, botAvatarMotion, type BotAvatarMood } from './state/botAvatarState';

export { botAvatarDisplayColor } from './botCatParts';

export interface BotAvatarProps {
  readonly avatar: BotAvatarModel;
  readonly label: string;
  readonly workspaceId: string;
  readonly mood?: BotAvatarMood;
  readonly animate?: boolean;
  readonly executorKind?: ExecutorKind;
  readonly showExecutorBadge?: boolean;
}

export function BotAvatar({
  avatar,
  label,
  workspaceId,
  mood = 'idle',
  animate = false,
  executorKind = 'peer',
  showExecutorBadge = false,
}: BotAvatarProps) {
  const badge = showExecutorBadge || executorKind !== 'peer'
    ? <ExecutorIcon kind={executorKind} size={14} className="bot-avatar-executor" />
    : null;
  const [imageData, setImageData] = useState<{ key: string; dataUrl: string } | null>(null);
  const imageKey = avatar.kind === 'image' ? `${workspaceId}:${avatar.ref}` : '';
  const dataUrl = imageData?.key === imageKey ? imageData.dataUrl : null;
  useEffect(() => {
    if (!imageKey) return undefined;
    let cancelled = false;
    // 档案对象每次保存都会换新引用。键没变就不要先清空，否则照片会闪成生成头像再载回来。
    void clientApi.projectAgentReadAvatar({ workspaceId }).then((result) => {
      if (!cancelled && result.ok) setImageData({ key: imageKey, dataUrl: result.dataUrl });
    }).catch(() => {
      if (!cancelled) setImageData(null);
    });
    return () => { cancelled = true; };
  }, [imageKey, workspaceId]);

  const hasImage = avatar.kind === 'image' && Boolean(dataUrl);
  const motion = useAvatarMotion(botAvatarMotion(mood, animate, hasImage));

  if (avatar.kind === 'image' && dataUrl) {
    return (
      <span
        className="bot-avatar bot-avatar-image"
        role="img"
        aria-label={label}
        data-avatar-kind="image"
        data-avatar-mood={mood}
        ref={motion.ref}
        data-avatar-animated={motion.active}
      >
        <img src={dataUrl} alt="" />
        {badge}
      </span>
    );
  }

  const { shape, coat } = resolveCatAvatarConfig(avatar, workspaceId);
  const style = {
    '--cat-bg-light': coat.bgLight,
    '--cat-bg-dark': coat.bgDark,
  } as CSSProperties;

  return (
    <span
      className="bot-avatar bot-avatar-generated"
      role="img"
      aria-label={label}
      data-avatar-kind="generated"
      data-avatar-shape={shape}
      data-avatar-breed={coat.id}
      data-avatar-mood={mood}
      data-avatar-animated={motion.active}
      style={style}
      ref={motion.ref}
    >
      <CatPortrait coat={coat} mood={mood} />
      {badge}
    </span>
  );
}

function CatMarkings({ coat }: { readonly coat: CatCoat }) {
  switch (coat.id) {
    case 'calico':
      return (
        <g opacity="0.92">
          <path d="M52 33 C72 34 86 45 89 60 C74 62 63 54 57 42 Z" fill={coat.rightEar} />
          <path d="M16 50 C20 38 32 33 44 33 C42 47 30 55 16 56 Z" fill={coat.leftEar} />
        </g>
      );
    case 'ginger':
      return (
        <>
          <path d="M44 34 L48 45 M53 33 L54 45 M62 35 L60 45" stroke="#D97B34" strokeWidth="3.6" />
          <ellipse cx="48" cy="82" rx="22" ry="14" fill="#FFF6EA" opacity="0.9" />
        </>
      );
    case 'tuxedo':
      return <path d="M31 66 C39 58 58 58 65 68 C70 84 62 102 45 104 C28 102 25 82 31 66 Z" fill={coat.paw} />;
    case 'siamese':
      return <ellipse cx="51" cy="68" rx="18" ry="13" fill={coat.leftEar} opacity="0.88" />;
    case 'blue':
      return <path d="M36 74 C44 69 57 69 64 76 C66 86 58 95 48 95 C38 95 33 84 36 74 Z" fill="#D8DEE9" opacity="0.85" />;
    case 'ragdoll':
      return <path d="M32 36 Q50 28 70 36 L67 52 Q56 49 50 42 Q44 49 34 52 Z" fill={coat.leftEar} />;
    case 'silver':
      return <path d="M35 37 Q38 43 43 47 M49 34 L50 46 M64 36 Q62 43 57 47" fill="none" stroke="#8A94A3" strokeWidth="3" />;
    case 'black':
      return null;
  }
}

function CatPortrait({ coat, mood }: { readonly coat: CatCoat; readonly mood: BotAvatarMood }) {
  const expression = botAvatarExpression(mood);
  const cheekOpacity = expression === 'smile' ? 0.85 : coat.id === 'black' ? 0.45 : 0.65;
  const closedEyes = {
    smile: 'M31 63 Q37 56 43 63 M57 63 Q63 56 69 63',
    asleep: 'M31 63 Q37 68 43 63 M57 63 Q63 68 69 63',
  };
  return (
    <svg className="bot-avatar-portrait" viewBox="0 0 100 100" focusable="false" aria-hidden="true">
      <rect className="bot-avatar-backdrop" width="100" height="100" />
      <circle className="bot-avatar-glow" cx="82" cy="18" r="14" fill="#FFFFFF" />
      <g transform="translate(-8, 12) rotate(19 42 62)" strokeLinecap="round" strokeLinejoin="round">
        <path d="M18 48 C13 24 22 12 36 22 L46 36 Z" fill={coat.leftEar ?? coat.fur} stroke={CAT_INK} strokeWidth="4.2" />
        <path d="M23 41 C21 28 25 21 33 27 L38 35 Z" fill={coat.earIn} />
        <path d="M56 34 L67 16 C80 12 87 24 81 46 Z" fill={coat.rightEar ?? coat.fur} stroke={CAT_INK} strokeWidth="4.2" />
        <path d="M62 33 L69 22 C76 21 79 28 75 40 Z" fill={coat.earIn} />
        <path d="M4 102 C2 64 16 32 50 32 C82 32 95 58 88 86 C83 102 68 110 46 110 Z" fill={coat.fur} stroke={CAT_INK} strokeWidth="4.2" />
        <CatMarkings coat={coat} />
        <g fill={coat.cheek} opacity={cheekOpacity}>
          <ellipse cx="29" cy="72" rx="6.5" ry="4" />
          <ellipse cx="72" cy="72" rx="6.5" ry="4" />
        </g>
        <g data-avatar-expression={expression} transform={expression === 'gaze' ? 'translate(1.4 -1.8)' : undefined}>
          {expression === 'smile' || expression === 'asleep' ? (
            <path d={closedEyes[expression]} fill="none" stroke={coat.iris ?? CAT_INK} strokeWidth="3.8" />
          ) : (
            <g className="bot-avatar-eyes">
              {[37, 63].map(x => (
                <g key={x}>
                  <circle cx={x} cy="62" r={expression === 'alert' ? 6.8 : 6.2} fill={coat.iris ?? CAT_INK} />
                  {coat.iris && <circle cx={x + 0.6} cy="62" r="3.1" fill={CAT_INK} />}
                  <circle cx={x + 2.2} cy="59.6" r={expression === 'alert' ? 2.8 : 2.2} fill="#FFFFFF" />
                </g>
              ))}
            </g>
          )}
        </g>
        <path d="M47 68 L53 68 L50 72 Z" fill={coat.nose} />
        <path d="M43 75 Q46.5 79 50 74 Q53.5 79 57 75" fill="none" stroke={coat.mouth ?? CAT_INK} strokeWidth="2.8" />
        <path d="M16 66 L26 68 M15 74 L25 74 M75 68 L85 66 M75 74 L86 74" stroke={coat.whiskers ?? CAT_INK} strokeWidth="2.4" opacity="0.7" />
      </g>
      {/* Keep the paw on the frame edge. The head transform puts it below the viewport. */}
      <g transform="rotate(19 75 91)" stroke={CAT_INK} strokeLinecap="round">
        <ellipse cx="75" cy="91" rx="11" ry="8.5" fill={coat.paw ?? coat.fur} strokeWidth="3.8" />
        <path d="M72 91 L72 95 M78 90 L78 94" strokeWidth="2.2" />
      </g>
    </svg>
  );
}
