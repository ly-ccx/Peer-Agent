import { BOT_AVATAR_COLORS, BOT_AVATAR_SHAPES, generateAvatar, type BotAvatar } from '@peer-agent/protocol';

export type BotAvatarShape = (typeof BOT_AVATAR_SHAPES)[number];
type BotAvatarColor = (typeof BOT_AVATAR_COLORS)[number];

export const CAT_INK = '#241F1E';

interface CatCoatSpec {
  readonly id: string;
  readonly bgLight: string;
  readonly bgDark: string;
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
    id: 'black', bgLight: '#FFE2EC', bgDark: '#442835', fur: '#2E2F36',
    earIn: '#D98E9B', cheek: '#E28A9B', nose: '#E895A3', iris: '#F6C744',
    mouth: '#E8DCE0', whiskers: '#8A8C99',
  },
  square: {
    id: 'calico', bgLight: '#DCEBFF', bgDark: '#2A384D', fur: '#FFFDF8',
    earIn: '#F8B4B4', cheek: '#F9A8A8', nose: '#E88585',
    leftEar: '#F4A259', rightEar: '#3D3A3E',
  },
  pill: {
    id: 'ginger', bgLight: '#FFE8D6', bgDark: '#473327', fur: '#F4A45B',
    earIn: '#F7B7A3', cheek: '#F28A72', nose: '#D96B59',
  },
  arch: {
    id: 'siamese', bgLight: '#EFE4FF', bgDark: '#362B4A', fur: '#F5E9D6',
    earIn: '#C79B8E', cheek: '#E8A598', nose: '#3C2E29', iris: '#4FA3E3',
    leftEar: '#594740', rightEar: '#594740',
  },
  hex: {
    id: 'blue', bgLight: '#FFF2CC', bgDark: '#423922', fur: '#8D99AE',
    earIn: '#E6A8B2', cheek: '#ECA6AE', nose: '#565D6D', iris: '#E39B2D',
  },
  diamond: {
    id: 'tuxedo', bgLight: '#DFF4EA', bgDark: '#243C33', fur: '#363840',
    earIn: '#F2A9B0', cheek: '#F5A3AC', nose: '#EB8B95', paw: '#FFFDF9',
  },
  triangle: {
    id: 'ragdoll', bgLight: '#E3F2FD', bgDark: '#273A4A', fur: '#FDFBF7',
    earIn: '#E5B0B8', cheek: '#ECAAB0', nose: '#D98B98', iris: '#5FA8D3',
    leftEar: '#7C7480', rightEar: '#7C7480',
  },
  star: {
    id: 'silver', bgLight: '#E8F5E9', bgDark: '#253B2F', fur: '#DCE2E8',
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

// Profiles written before variant was stored used this display order to choose their coat.
const LEGACY_ROTATION_ORDER: readonly BotAvatarShape[] = [
  'circle', 'square', 'pill', 'arch', 'hex', 'diamond', 'triangle', 'star',
];

export function resolveCatAvatarConfig(avatar: BotAvatar, workspaceId: string) {
  const generated = avatar.kind === 'generated' ? avatar : generateAvatar(workspaceId);
  const rawShape = BOT_AVATAR_SHAPES.find((item) => item === generated.shape) ?? 'circle';
  const variant = generated.variant ?? generateAvatar(workspaceId).variant ?? 0;
  const shape = generated.variant === undefined
    ? LEGACY_ROTATION_ORDER[(LEGACY_ROTATION_ORDER.indexOf(rawShape) + variant) % LEGACY_ROTATION_ORDER.length] ?? rawShape
    : rawShape;
  const displayColor = botAvatarDisplayColor(generated.color).toLowerCase();
  const color = BOT_AVATAR_COLORS.find((item) => item === displayColor) ?? BOT_AVATAR_COLORS[0];
  const coat: CatCoat = CAT_COATS[shape];
  return { shape, coat, color, variant };
}
