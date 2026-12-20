import {
  BOT_AVATAR_COLORS,
  BOT_AVATAR_HEADS,
  BOT_AVATAR_NECKS,
  BOT_AVATAR_SHAPES,
  generateAvatar,
  resolveLegacyBotAvatarShape,
  type BotAvatar,
} from '@peer-agent/protocol';

export type BotAvatarShape = (typeof BOT_AVATAR_SHAPES)[number];
type BotAvatarColor = (typeof BOT_AVATAR_COLORS)[number];

export const CAT_INK = '#241F1E';

interface CatCoatSpec {
  readonly id: string;
  readonly fur: string;
  readonly earIn: string;
  readonly cheek: string;
  readonly nose: string;
  readonly iris?: string;
  readonly leftEar?: string;
  readonly rightEar?: string;
  readonly paw?: string;
  readonly mouth?: string;
  readonly whiskers?: string;
}

const CAT_COATS = {
  circle: {
    id: 'black', fur: '#2E2F36',
    earIn: '#D98E9B', cheek: '#E28A9B', nose: '#E895A3', iris: '#F6C744',
    mouth: '#E8DCE0', whiskers: '#8A8C99',
  },
  square: {
    id: 'calico', fur: '#FFFDF8',
    earIn: '#F8B4B4', cheek: '#F9A8A8', nose: '#E88585',
    leftEar: '#F4A259', rightEar: '#3D3A3E',
  },
  pill: {
    id: 'ginger', fur: '#F4A45B',
    earIn: '#F7B7A3', cheek: '#F28A72', nose: '#D96B59',
  },
  arch: {
    id: 'siamese', fur: '#F5E9D6',
    earIn: '#C79B8E', cheek: '#E8A598', nose: '#3C2E29', iris: '#4FA3E3',
    leftEar: '#594740', rightEar: '#594740',
  },
  hex: {
    id: 'blue', fur: '#8D99AE',
    earIn: '#E6A8B2', cheek: '#ECA6AE', nose: '#565D6D', iris: '#E39B2D',
  },
  diamond: {
    id: 'tuxedo', fur: '#363840',
    earIn: '#F2A9B0', cheek: '#F5A3AC', nose: '#EB8B95', paw: '#FFFDF9',
  },
  triangle: {
    id: 'ragdoll', fur: '#FDFBF7',
    earIn: '#E5B0B8', cheek: '#ECAAB0', nose: '#D98B98', iris: '#5FA8D3',
    leftEar: '#7C7480', rightEar: '#7C7480',
  },
  star: {
    id: 'silver', fur: '#DCE2E8',
    earIn: '#EDBEC8', cheek: '#ECA6AE', nose: '#CF8396', iris: '#49A078',
  },
} as const satisfies Record<BotAvatarShape, CatCoatSpec>;

export type CatCoat = CatCoatSpec & { readonly id: (typeof CAT_COATS)[BotAvatarShape]['id'] };

export const CAT_COAT_PICKER_ORDER: readonly BotAvatarShape[] = [
  'square', 'pill', 'diamond', 'arch', 'hex', 'circle', 'triangle', 'star',
];

const LEGACY_COLORS = new Map<string, BotAvatarColor>([
  ['#2563eb', '#6474e5'],
  ['#dc2626', '#f36d63'],
  ['#d97706', '#f4ad45'],
  ['#059669', '#61b68c'],
  ['#7c3aed', '#a884e5'],
  ['#db2777', '#e774ad'],
  ['#0891b2', '#55bac7'],
  ['#4b5563', '#a8a59f'],
]);

export function botAvatarDisplayColor(color: string): string {
  return LEGACY_COLORS.get(color.toLowerCase()) ?? color;
}

const CAT_THEMES = {
  '#6474e5': { accent: '#5b7cfa', bgLight: '#DFE8FF', bgDark: '#243150' },
  '#f36d63': { accent: '#f06a5c', bgLight: '#FFE3DF', bgDark: '#482826' },
  '#f4ad45': { accent: '#f2a93b', bgLight: '#FFF0D6', bgDark: '#45341E' },
  '#61b68c': { accent: '#5ab885', bgLight: '#DCF4E7', bgDark: '#1F3B2E' },
  '#a884e5': { accent: '#a47cf0', bgLight: '#ECE2FF', bgDark: '#34274B' },
  '#e774ad': { accent: '#ea72a5', bgLight: '#FFE0EE', bgDark: '#462535' },
  '#55bac7': { accent: '#55bac7', bgLight: '#DCF3F6', bgDark: '#1F373B' },
  '#a8a59f': { accent: '#9e9b93', bgLight: '#ECEBE7', bgDark: '#30302E' },
} as const satisfies Record<BotAvatarColor, { accent: string; bgLight: string; bgDark: string }>;

export function resolveCatTheme(color: string) {
  const normalized = botAvatarDisplayColor(color).toLowerCase();
  const value = BOT_AVATAR_COLORS.find(item => item === normalized) ?? BOT_AVATAR_COLORS[0];
  return { color: value, ...CAT_THEMES[value] };
}

export function resolveCatAvatarConfig(avatar: BotAvatar, workspaceId: string) {
  const generated = avatar.kind === 'generated' ? avatar : generateAvatar(workspaceId);
  const rawShape = BOT_AVATAR_SHAPES.find(item => item === generated.shape) ?? 'circle';
  const variant = generated.variant ?? generateAvatar(workspaceId).variant ?? 0;
  const shape = generated.variant == null ? resolveLegacyBotAvatarShape(rawShape, variant) : rawShape;
  const head = BOT_AVATAR_HEADS.find(item => item === generated.head) ?? 'none';
  const neck = BOT_AVATAR_NECKS.find(item => item === generated.neck) ?? 'none';
  const coat: CatCoat = CAT_COATS[shape];
  return { shape, coat, theme: resolveCatTheme(generated.color), variant, head, neck };
}

export function shuffleCatParts(current: BotAvatarShape, random = Math.random) {
  const coats = CAT_COAT_PICKER_ORDER.filter(shape => shape !== current);
  return {
    shape: coats[Math.floor(random() * coats.length)]!,
    head: BOT_AVATAR_HEADS[Math.floor(random() * BOT_AVATAR_HEADS.length)]!,
    neck: BOT_AVATAR_NECKS[Math.floor(random() * BOT_AVATAR_NECKS.length)]!,
  };
}
