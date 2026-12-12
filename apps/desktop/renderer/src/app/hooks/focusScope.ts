/** A skipped content-visibility ancestor cannot take focus until it is rendered. */
export function focusWithoutScroll(target: HTMLElement) {
  const touched: HTMLElement[] = [];
  if (typeof getComputedStyle === 'function') {
    let node: HTMLElement | null = target;
    while (node) {
      const visibility = getComputedStyle(node).contentVisibility;
      if (visibility === 'auto' || visibility === 'hidden') {
        node.style.setProperty('content-visibility', 'visible');
        node.style.setProperty('contain', 'none');
        touched.push(node);
      }
      node = node.parentElement;
    }
  }
  target.focus({ preventScroll: true });
  const clear = () => {
    for (const node of touched) {
      node.style.removeProperty('content-visibility');
      node.style.removeProperty('contain');
    }
  };
  // A skipped row accepts focus only while this override is present. Clearing
  // it on a timer can drop the focus before the row is allowed to stay rendered.
  // Hold the override until focus actually leaves.
  if (touched.length > 0 && typeof document !== 'undefined' && document.activeElement === target) {
    target.addEventListener('blur', clear, { once: true });
  } else clear();
}

/** Native Tab ordering within a modal; null means the browser may advance normally. */
export function focusBoundary<T>(items: readonly T[], active: T | null, backwards: boolean): T | null {
  if (!items.length) return null;
  if (!items.includes(active as T)) return backwards ? items.at(-1)! : items[0]!;
  if (backwards && active === items[0]) return items.at(-1)!;
  if (!backwards && active === items.at(-1)) return items[0]!;
  return null;
}

export function collectFocusable(root: HTMLElement): HTMLElement[] {
  return [...root.querySelectorAll<HTMLElement>('button,input,textarea,select,a[href],[tabindex]')].filter(item =>
    item.tabIndex >= 0 && !item.matches(':disabled') && !item.closest('[inert],[hidden],[aria-hidden="true"]')
    && item.getClientRects().length > 0 && getComputedStyle(item).visibility !== 'hidden');
}
