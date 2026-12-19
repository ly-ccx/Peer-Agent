const SETTLED = new Set(['completed', 'cancelled', 'canceled', 'failed', 'delivered']);

function clip(text, max = 72) {
  const value = String(text ?? '').replace(/\s+/g, ' ').trim();
  if (!value) return '';
  if (value.length <= max) return value;
  return `${value.slice(0, Math.max(1, max - 1))}…`;
}

export function botIsWorking(item) {
  const running = Number(item?.state?.running) > 0;
  const status = item?.state?.agentStatus;
  return running || status === 'thinking' || status === 'waiting_provider';
}

export function countWorkingBots(items) {
  return projectTrayActivity(items).workingCount;
}

function presentBot(item, mood) {
  const sessions = Array.isArray(item?.activeSessions) ? item.activeSessions : [];
  const live = sessions.find((session) => session && !SETTLED.has(session.status));
  return {
    workspaceId: item.workspaceId,
    name: String(item.profile?.displayName || item.workspaceId),
    avatar: item.profile?.avatar ?? null,
    summary: clip(live?.title || item.preview || ''),
    mood,
  };
}

export function projectTrayActivity(items = []) {
  const needsYou = [];
  const working = [];
  let needsYouCount = 0;
  for (const item of Array.isArray(items) ? items : []) {
    if (!item || typeof item.workspaceId !== 'string' || !item.workspaceId) continue;
    if (item.profile?.status === 'archived') continue;
    const waiting = Number(item.state?.needsYou) || 0;
    if (waiting > 0) {
      needsYouCount += waiting;
      needsYou.push(presentBot(item, 'needs_you'));
    }
    if (botIsWorking(item)) working.push(presentBot(item, 'working'));
  }
  return {
    needsYou,
    working,
    needsYouCount,
    workingCount: working.length,
  };
}

export function buildTrayPopoverSnapshot({ bots = [], automationRuntime = null, locale = 'zh-CN' } = {}) {
  const activity = projectTrayActivity(bots);
  const activeCount = Number(automationRuntime?.activeCount) || 0;
  return {
    locale: typeof locale === 'string' && locale ? locale : 'zh-CN',
    ...activity,
    automation: {
      activeCount,
      globallyPaused: Boolean(automationRuntime?.globallyPaused),
    },
  };
}

export const TRAY_POPOVER_WIDTH = 316;
export const TRAY_POPOVER_GAP = 6;
export const TRAY_POPOVER_MAX_HEIGHT = 460;
export const TRAY_POPOVER_MIN_HEIGHT = 120;

export function resolveTrayPopoverBounds({
  trayBounds,
  workArea,
  width = TRAY_POPOVER_WIDTH,
  height = TRAY_POPOVER_MIN_HEIGHT,
  gap = TRAY_POPOVER_GAP,
} = {}) {
  const area = workArea ?? { x: 0, y: 0, width: 1440, height: 900 };
  const tray = trayBounds ?? { x: area.x, y: area.y, width: 20, height: 22 };
  const panelWidth = Math.max(1, Math.round(width));
  const panelHeight = Math.max(1, Math.round(height));
  const minX = area.x;
  const maxX = area.x + area.width - panelWidth;
  const x = Math.min(Math.max(minX, Math.round(tray.x + tray.width / 2 - panelWidth / 2)), Math.max(minX, maxX));
  const below = Math.round(tray.y + tray.height + gap);
  const above = Math.round(tray.y - panelHeight - gap);
  const fitsBelow = below + panelHeight <= area.y + area.height;
  let y = fitsBelow ? below : above;
  const minY = area.y;
  const maxY = area.y + area.height - panelHeight;
  y = Math.min(Math.max(minY, y), Math.max(minY, maxY));
  return { x, y, width: panelWidth, height: panelHeight };
}
