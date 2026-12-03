import type { I18nRuntime } from '@peer-agent/i18n';
import {
  BOT_AVATAR_COLORS, BOT_AVATAR_HEADS, BOT_AVATAR_NECKS,
  type BotAvatar, type BotAvatarHead, type BotAvatarNeck, type BotAvatarPartsPatch, type BotProfile,
} from '@peer-agent/protocol';
import { useEffect, useId, useRef, useState, type CSSProperties, type KeyboardEvent, type ReactNode } from 'react';
import { motionAllowed } from '../../app/state/motionEnvironment';
import { clientApi } from '../../clientApi';
import { FormFeedback } from '../../ui/forms/FormFeedback';
import type { useSettingsAction } from '../../ui/forms/useSettingsAction';
import { PeerIcon } from '../../ui/icons/PeerIcon';
import { BotAvatar as BotAvatarView } from '../BotAvatar';
import { CatAccessoryArtwork } from '../CatAccessoryArtwork';
import { CAT_COAT_PICKER_ORDER, resolveCatAvatarConfig, resolveCatTheme, shuffleCatParts, type BotAvatarShape } from '../botCatParts';
import '../styles/cat-avatar-workshop.css';

const LABELS = 'projectAgent.drawer.settings';
const TABS = ['coat', 'head', 'neck'] as const;
type Tab = typeof TABS[number];
type PreviewParts = { shape?: BotAvatarShape; head?: BotAvatarHead; neck?: BotAvatarNeck };
type TryOn = { label: string; parts: PreviewParts };
const COLOR_NAME_KEYS = {
  '#6474e5': 'projectAgent.drawer.settings.avatarColor.0',
  '#f36d63': 'projectAgent.drawer.settings.avatarColor.1',
  '#f4ad45': 'projectAgent.drawer.settings.avatarColor.2',
  '#61b68c': 'projectAgent.drawer.settings.avatarColor.3',
  '#a884e5': 'projectAgent.drawer.settings.avatarColor.4',
  '#e774ad': 'projectAgent.drawer.settings.avatarColor.5',
  '#55bac7': 'projectAgent.drawer.settings.avatarColor.6',
  '#a8a59f': 'projectAgent.drawer.settings.avatarColor.7',
} as const;

export function CatAvatarWorkshop({ workspaceId, profile, i18n, busy, action, onProfile }: {
  workspaceId: string;
  profile: BotProfile;
  i18n: I18nRuntime;
  busy: boolean;
  action: ReturnType<typeof useSettingsAction>;
  onProfile: (profile: BotProfile) => void;
}) {
  const id = useId();
  const trigger = useRef<HTMLButtonElement | null>(null);
  const restoreFocus = useRef(false);
  const portrait = useRef<HTMLDivElement | null>(null);
  const pop = useRef<Animation | undefined>(undefined);
  const tabButtons = useRef<Array<HTMLButtonElement | null>>([]);
  const [tab, setTab] = useState<Tab>('coat');
  const [tryOn, setTryOn] = useState<TryOn | null>(null);
  const [shuffleRotation, setShuffleRotation] = useState(0);
  const [fresh, setFresh] = useState(false);
  const blocked = busy || action.busy;
  const photo = profile.avatar.kind === 'image';
  const { shape, theme, variant, head, neck } = resolveCatAvatarConfig(profile.avatar, workspaceId);
  const avatar: Extract<BotAvatar, { kind: 'generated' }> = {
    kind: 'generated', shape, color: theme.color, variant, head, neck,
  };
  const preview = blocked ? null : tryOn;
  const previewAvatar = { ...avatar, ...preview?.parts };
  const colorLabel = i18n.t(COLOR_NAME_KEYS[theme.color]);
  const themeLabel = i18n.t(`${LABELS}.avatarColor`);
  const coatName = (value: BotAvatarShape) => i18n.t(`${LABELS}.avatarCoat.${value}`);
  const headName = (value: BotAvatarHead) => i18n.t(`${LABELS}.avatarHead.${value}`);
  const neckName = (value: BotAvatarNeck) => i18n.t(`${LABELS}.avatarNeck.${value}`);
  const portraitLabel = photo && !preview ? i18n.t(`${LABELS}.avatarPhoto`) : coatName(preview?.parts.shape ?? shape);
  const tabIndex = TABS.indexOf(tab);

  useEffect(() => {
    if (!action.committed) { setFresh(false); return; }
    setFresh(true);
    const timer = setTimeout(() => setFresh(false), 1200);
    return () => clearTimeout(timer);
  }, [action.committed]);

  useEffect(() => {
    const button = trigger.current;
    if (action.committed && restoreFocus.current && button && !button.isConnected
      && button.ownerDocument.activeElement === button.ownerDocument.body) {
      tabButtons.current[tabIndex]?.focus({ preventScroll: true });
    }
  }, [action.committed, tabIndex]);

  useEffect(() => () => pop.current?.cancel(), []);

  function select(button: HTMLButtonElement, patch: BotAvatarPartsPatch) {
    if (blocked) return;
    setTryOn(null);
    trigger.current = button;
    restoreFocus.current = button.ownerDocument?.activeElement === button;
    if (motionAllowed()) {
      pop.current?.cancel();
      pop.current = portrait.current?.animate?.(
        [{ transform: 'scale(0.94)' }, { transform: 'scale(1)' }],
        { duration: 220, easing: 'cubic-bezier(0.22, 1.28, 0.36, 1)' },
      );
    }
    void action.run(async () => {
      const result = await clientApi.projectAgentUpdateProfile({ workspaceId, avatarParts: patch });
      if (!result.ok || !result.profile) throw Error(result.code || 'FAILED');
      onProfile(result.profile);
    });
  }

  function activateTab(index: number) {
    setTryOn(null);
    setTab(TABS[index]!);
  }

  function navigateTabs(event: KeyboardEvent<HTMLButtonElement>) {
    let next: number;
    switch (event.key) {
      case 'ArrowLeft': next = (tabIndex + TABS.length - 1) % TABS.length; break;
      case 'ArrowRight': next = (tabIndex + 1) % TABS.length; break;
      case 'Home': next = 0; break;
      case 'End': next = TABS.length - 1; break;
      default: return;
    }
    event.preventDefault();
    activateTab(next);
    tabButtons.current[next]?.focus();
  }

  function tile(key: string, label: string, selected: boolean, parts: PreviewParts, art: ReactNode) {
    const disabled = blocked || (photo && tab !== 'coat');
    const choice: BotAvatarPartsPatch = selected && tab !== 'coat' ? { [tab]: 'none' } : parts;
    const showPreview = () => { if (!disabled && !selected) setTryOn({ label, parts }); };
    return (
      <button key={key} type="button" className="bot-cat-part-tile" data-testid={`avatar-${tab}-${key}`}
        aria-label={label} title={label} aria-pressed={selected} aria-disabled={disabled}
        onPointerEnter={event => { if (event.pointerType === 'mouse') showPreview(); }}
        onPointerLeave={() => setTryOn(null)}
        onFocus={event => { if (event.currentTarget.matches(':focus-visible')) showPreview(); }}
        onBlur={() => setTryOn(null)}
        onKeyDown={event => { if (event.key === 'Escape' && tryOn) { event.stopPropagation(); setTryOn(null); } }}
        onClick={event => { if (!disabled) select(event.currentTarget, choice); }}>
        <span className="bot-cat-tile-art" aria-hidden="true">{art}</span>
        <span className="bot-cat-tile-name">{label}</span>
        <span className="bot-cat-tile-check" aria-hidden="true"><PeerIcon name="check" size={11} strokeWidth={3} /></span>
      </button>
    );
  }

  const tiles = tab === 'coat'
    ? CAT_COAT_PICKER_ORDER.map(value => tile(value, coatName(value), !photo && shape === value, { shape: value },
      <BotAvatarView avatar={{ ...avatar, shape: value }} label={coatName(value)} workspaceId={workspaceId} workshop />))
    : tab === 'head'
      ? BOT_AVATAR_HEADS.map(value => tile(value, headName(value), !photo && head === value, { head: value },
        <CatAccessoryArtwork part="head" accessory={value} accent={theme.accent} />))
      : BOT_AVATAR_NECKS.map(value => tile(value, neckName(value), !photo && neck === value, { neck: value },
        <CatAccessoryArtwork part="neck" accessory={value} accent={theme.accent} />));
  const equipped = photo ? [] : [
    ...(head === 'none' ? [] : [{ part: 'head' as const, label: headName(head) }]),
    ...(neck === 'none' ? [] : [{ part: 'neck' as const, label: neckName(neck) }]),
  ];

  return (
    <div className="bot-cat-studio-frame">
      <section className="bot-cat-studio" aria-label={i18n.t(`${LABELS}.avatarWorkshop`)} aria-busy={action.busy}
        style={{ '--bot-message-accent': theme.accent } as CSSProperties}>
        <div className="bot-cat-studio-hero">
          <div className="bot-cat-portrait-wrap">
            <div className="bot-cat-hero-portrait" ref={portrait}>
              <BotAvatarView avatar={preview ? previewAvatar : profile.avatar} label={profile.displayName} workspaceId={workspaceId} workshop />
            </div>
            <span className="bot-cat-preview-pill" data-visible={Boolean(preview)} aria-hidden={!preview}>
              {preview && i18n.t(`${LABELS}.avatarTryOn`, { name: preview.label })}
            </span>
          </div>
          <div className="bot-cat-studio-meta">
            <div className="bot-cat-hero-top">
              <strong className="bot-cat-studio-title" title={portraitLabel}>{portraitLabel}</strong>
              <span className="bot-cat-save-status" data-fresh={fresh && !action.busy} role="status">
                {action.busy ? i18n.t('forms.saving') : !action.error && (fresh ? i18n.t(`${LABELS}.avatarAutoSaved`) : i18n.t('forms.saved'))}
              </span>
            </div>
            <div className="bot-cat-equipped">
              {equipped.length === 0 && <span className="bot-cat-bare-coat">
                {i18n.t(photo ? `${LABELS}.avatarColorImageHint` : `${LABELS}.avatarBareCoat`)}
              </span>}
              {equipped.map(({ part, label }) => {
                const removeLabel = i18n.t(`${LABELS}.avatarRemove`, { name: label });
                return <button type="button" key={part} className="bot-cat-trait" aria-label={removeLabel}
                  title={removeLabel} aria-disabled={blocked} onClick={event => select(event.currentTarget, { [part]: 'none' })}>
                  {label}<span className="bot-cat-trait-close"><PeerIcon name="close" size={11} /></span>
                </button>;
              })}
              {equipped.length === 2 && <button type="button" className="bot-cat-clear" aria-disabled={blocked}
                onClick={event => select(event.currentTarget, { head: 'none', neck: 'none' })}>
                {i18n.t(`${LABELS}.avatarClearAccessories`)}
              </button>}
            </div>
            <div className="bot-cat-hero-actions">
              <button type="button" className="bot-cat-studio-action" aria-disabled={blocked}
                onClick={event => {
                  if (blocked) return;
                  setShuffleRotation(rotation => rotation + 180);
                  select(event.currentTarget, shuffleCatParts(shape));
                }}>
                <PeerIcon name="shuffle" size={13} style={{ '--bot-cat-shuffle-rotation': `${shuffleRotation}deg` } as CSSProperties} />
                {i18n.t(`${LABELS}.avatarNew`)}
              </button>
              {!photo && <span className="bot-cat-bubble" title={i18n.t(`${LABELS}.avatarBubbleSync`, { color: colorLabel })}>
                <span className="bot-cat-bubble-dot" aria-hidden="true" />
                <span className="bot-cat-bubble-label">{i18n.t(`${LABELS}.avatarBubbleSync`, { color: colorLabel })}</span>
              </span>}
            </div>
          </div>
        </div>

        {action.error && <FormFeedback i18n={i18n} saveError saving={blocked} onRetry={() => {
          if (blocked) return;
          const original = trigger.current;
          (original?.isConnected ? original : tabButtons.current[tabIndex])?.focus({ preventScroll: true });
          setTryOn(null);
          return action.retry();
        }} />}

        <div className="bot-cat-colors" role="group" aria-label={themeLabel}>
          <div className="bot-cat-section-label">
            <span>{themeLabel}</span>
            {!photo && <span>{i18n.t(`${LABELS}.avatarColorSync`, { color: colorLabel })}</span>}
          </div>
          <div className="bot-avatar-color-grid">
            {BOT_AVATAR_COLORS.map(color => (
              <button key={color} type="button" className="bot-avatar-color"
                style={{ '--bot-swatch-color': resolveCatTheme(color).accent } as CSSProperties}
                title={i18n.t(COLOR_NAME_KEYS[color])} aria-label={i18n.t(COLOR_NAME_KEYS[color])}
                aria-pressed={!photo && theme.color === color} aria-disabled={blocked}
                onClick={event => select(event.currentTarget, { color, shape })}>
                <PeerIcon name="check" size={15} strokeWidth={3.5} />
              </button>
            ))}
          </div>
        </div>

        <div className="bot-cat-tabs" role="tablist" aria-label={i18n.t(`${LABELS}.avatarWorkshop`)}>
          <span className="bot-cat-tab-glider" aria-hidden="true" style={{ transform: `translateX(${100 * tabIndex}%)` }} />
          {TABS.map((item, index) => {
            const hasAccessory = !photo && (item === 'head' ? head !== 'none' : item === 'neck' && neck !== 'none');
            return <button key={item} id={`${id}-tab-${item}`} type="button" role="tab" className="bot-cat-tab"
              aria-controls={`${id}-panel-${item}`} aria-selected={tab === item} tabIndex={tab === item ? 0 : -1}
              ref={node => { tabButtons.current[index] = node; }}
              onClick={() => activateTab(index)} onKeyDown={navigateTabs}>
              {i18n.t(`${LABELS}.avatarTab.${item}`)}
              {item !== 'coat' && <span className="bot-cat-tab-dot" data-equipped={hasAccessory} aria-hidden="true" />}
            </button>;
          })}
        </div>
        {TABS.map(item => (
          <div key={item} id={`${id}-panel-${item}`} role="tabpanel" aria-labelledby={`${id}-tab-${item}`} hidden={item !== tab}>
            {item === tab && <>
              <div className="bot-cat-part-grid">{tiles}</div>
              <div className="bot-cat-hint">
                <span>{i18n.t(`${LABELS}.avatarHint.${tab}`)}</span>
                <span>{i18n.t(`${LABELS}.avatarCount.${tab}`, { count: tiles.length - Number(tab !== 'coat') })}</span>
              </div>
            </>}
          </div>
        ))}
      </section>
    </div>
  );
}
