const unavailable = '[inert],[hidden],[aria-hidden="true"]';

function focusWithoutScrolling(target: HTMLElement | null | undefined): boolean {
  if (!target?.isConnected || target.closest(unavailable) || !target.getClientRects().length) return false;
  target.focus({ preventScroll: true });
  return target.ownerDocument.activeElement === target;
}

export function restoreResourceWorkspaceFocus(primary: HTMLElement, opener: HTMLElement | null): void {
  const active = primary.ownerDocument.activeElement;
  // A task action may have already focused its exact message or Composer.
  if (active && primary.contains(active) && !active.closest(unavailable)) return;
  if (primary.contains(opener) && focusWithoutScrolling(opener)) return;

  const main = primary.querySelector<HTMLElement>('.bot-main');
  // After a virtualized row is removed, leave the conversation at its current reading position.
  if (focusWithoutScrolling(main?.querySelector<HTMLElement>('.bot-thread'))) return;
  for (const composer of main?.querySelectorAll('textarea') ?? []) {
    if (focusWithoutScrolling(composer)) return;
  }
  focusWithoutScrolling(main);
}
