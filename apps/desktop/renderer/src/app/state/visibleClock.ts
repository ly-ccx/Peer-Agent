/** Schedule the next update only while the document is visible. The callback
 * returns the delay to its next display boundary, or null when settled. */
export function subscribeVisibleClock(update: (now: number) => number | null): () => void {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const tick = () => {
    clearTimeout(timer);
    timer = undefined;
    if (document.hidden) return;
    const delay = update(Date.now());
    if (delay !== null) timer = setTimeout(tick, delay);
  };
  document.addEventListener('visibilitychange', tick);
  tick();
  return () => {
    clearTimeout(timer);
    document.removeEventListener('visibilitychange', tick);
  };
}
