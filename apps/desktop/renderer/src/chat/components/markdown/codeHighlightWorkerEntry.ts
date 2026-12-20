/** Vite 会把这个构造收成独立 worker 资源，生产包走 file:// / asar 相对路径。 */
export function createHighlightWorker(): Worker | null {
  if (typeof Worker !== 'function') return null;
  try {
    return new Worker(new URL('./codeHighlight.worker.ts', import.meta.url), { type: 'module' });
  } catch {
    return null;
  }
}
