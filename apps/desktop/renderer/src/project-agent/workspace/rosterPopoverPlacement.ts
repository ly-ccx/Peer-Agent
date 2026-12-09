export interface RosterPoint {
  readonly x: number;
  readonly y: number;
}

export interface RosterSize {
  readonly width: number;
  readonly height: number;
}

export interface RosterViewport {
  readonly width: number;
  readonly height: number;
}

/** Keep a fixed popover inside the viewport after it has been measured. */
export function placeFixed(
  anchor: RosterPoint,
  size: RosterSize,
  viewport: RosterViewport,
  margin = 8,
): { left: number; top: number } {
  return {
    left: Math.max(margin, Math.min(viewport.width - size.width - margin, anchor.x)),
    top: Math.max(margin, Math.min(viewport.height - size.height - margin, anchor.y)),
  };
}

/** Place a cascade to the right of its menu, flipping left when that edge would clip. */
export function placeCascade(
  menu: { readonly left: number; readonly right: number },
  triggerTop: number,
  submenu: RosterSize,
  viewport: RosterViewport,
  margin = 8,
  gap = 6,
): { left: number; top: number; flipped: boolean } {
  const roomOnRight = menu.right + gap + submenu.width <= viewport.width - margin;
  const flipped = !roomOnRight;
  const preferred = flipped ? menu.left - gap - submenu.width : menu.right + gap;
  return {
    left: Math.max(margin, Math.min(preferred, viewport.width - submenu.width - margin)),
    top: Math.max(margin, Math.min(triggerTop, viewport.height - submenu.height - margin)),
    flipped,
  };
}
