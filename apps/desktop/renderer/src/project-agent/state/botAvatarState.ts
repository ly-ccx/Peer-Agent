import type { BotRowState } from '@peer-agent/protocol';

export type BotAvatarMood = 'idle' | 'working' | 'thinking' | 'waiting_provider' | 'needs_you' | 'error' | 'reply' | 'sleeping' | 'paused';

const EXPRESSION_BY_MOOD = {
  idle: 'round',
  working: 'gaze',
  thinking: 'gaze',
  waiting_provider: 'alert',
  needs_you: 'alert',
  error: 'alert',
  reply: 'smile',
  sleeping: 'asleep',
  paused: 'asleep',
} as const satisfies Record<BotAvatarMood, string>;

export function botAvatarExpression(mood: BotAvatarMood) {
  return EXPRESSION_BY_MOOD[mood];
}

/** Only the visible identity expressing active work can animate. */
export function botAvatarMotion(mood: BotAvatarMood, requested = false, image = false): boolean {
  return requested && (image
    ? mood === 'thinking' || mood === 'waiting_provider'
    : botAvatarExpression(mood) === 'gaze');
}

/** The expression is a view of known facts; no renderer timer invents agent activity. */
export function botAvatarMood(state: BotRowState, replyArrived = false): BotAvatarMood {
  if (replyArrived) return 'reply';
  if (state.needsYou > 0) return 'needs_you';
  if (state.agentStatus === 'error') return 'error';
  if (state.agentStatus === 'waiting_provider') return 'waiting_provider';
  if (state.agentStatus === 'thinking') return 'thinking';
  // Child tasks have their own status strip; they do not keep the bot in a reply animation.
  return 'idle';
}
