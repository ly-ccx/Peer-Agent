import type { PresenceState } from '@peer-agent/protocol';

const MINUTE = 60_000;
const DAY = 86_400_000;

const STATE_LABELS: Record<PresenceState, readonly [string, string]> = {
  idle: ['空闲', 'Idle'],
  working: ['正在工作', 'Working'],
  blocked: ['已受阻', 'Blocked'],
  needs_you: ['等你确认', 'Needs you'],
  done_recent: ['刚完成', 'Just finished'],
};

/** Sidebar and peek copy: drop markdown markers without turning the preview into a renderer. */
export function stripPreviewMarkdown(text: string): string {
  return text
    .replace(/```[\s\S]*?```/g, ' ')
    .replace(/`([^`]*)`/g, '$1')
    .replace(/!\[([^\]]*)\]\([^)]*\)/g, '$1')
    .replace(/\[([^\]]+)\]\([^)]*\)/g, '$1')
    .replace(/^#{1,6}\s+/gm, '')
    .replace(/^>\s?/gm, '')
    .replace(/(\*\*|__)([\s\S]*?)\1/g, '$2')
    .replace(/(?<![\w*])\*([^*\n]+)\*(?![\w*])/g, '$1')
    .replace(/(?<![\w_])_([^_\n]+)_(?![\w_])/g, '$1')
    .replace(/\*\*|__|`/g, '')
    .replace(/\s+/g, ' ')
    .trim();
}

/** Spoken clock for the peek. The list row keeps its compact clock. */
export function formatRosterRelativeTime(iso: string, now = Date.now(), zh = true): string {
  const parsed = Date.parse(iso);
  if (!Number.isFinite(parsed)) return '';
  const delta = now - parsed;
  if (delta >= 0 && delta < MINUTE) return zh ? '刚刚' : 'Just now';
  if (delta >= 0 && delta < 60 * MINUTE) {
    const minutes = Math.max(1, Math.floor(delta / MINUTE));
    return zh ? `${minutes} 分钟前` : minutes === 1 ? '1 minute ago' : `${minutes} minutes ago`;
  }
  const date = new Date(parsed);
  const today = new Date(now);
  const startToday = new Date(today.getFullYear(), today.getMonth(), today.getDate()).getTime();
  const startDate = new Date(date.getFullYear(), date.getMonth(), date.getDate()).getTime();
  const dayDelta = Math.round((startToday - startDate) / DAY);
  const clock = `${String(date.getHours()).padStart(2, '0')}:${String(date.getMinutes()).padStart(2, '0')}`;
  if (dayDelta === 0) return zh ? `今天 ${clock}` : `Today ${clock}`;
  if (dayDelta === 1) return zh ? '昨天' : 'Yesterday';
  if (date.getFullYear() === today.getFullYear()) return `${date.getMonth() + 1}/${date.getDate()}`;
  return `${date.getFullYear()}/${date.getMonth() + 1}/${date.getDate()}`;
}

export function rosterStateLabel(state: PresenceState | undefined, zh: boolean): string {
  if (!state) return zh ? '正在连接' : 'Connecting';
  return STATE_LABELS[state][zh ? 0 : 1];
}

export function rosterMemberLabel(count: number, zh: boolean): string {
  if (zh) return `${count} 位机器人成员`;
  return count === 1 ? '1 bot member' : `${count} bot members`;
}

export function rosterGlobalScopeLabel(zh: boolean): string {
  return zh ? '全局总管 · 跨项目协调' : 'Global lead · across projects';
}

export function rosterPeekHint(zh: boolean): string {
  return zh ? '右键更多' : 'Right-click for more';
}
