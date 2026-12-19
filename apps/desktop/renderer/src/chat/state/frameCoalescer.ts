export interface FrameScheduler {
  request(callback: () => void): number;
  cancel(frameId: number): void;
}

const DEFAULT_FRAME_MS = 16;

/**
 * Leading-edge frame batch for a stream of snapshots.
 *
 * The first snapshot after an idle gap commits immediately, so time-to-first-token
 * and terminal transitions are not deferred. Further snapshots inside the same
 * frame keep only the latest value and commit once on the following frame.
 * Cancel drops the pending snapshot and must run on unmount or session switch.
 */
export function createLeadingFrameBatch<T>(options: {
  readonly scheduler: FrameScheduler;
  readonly commit: (value: T) => void;
  readonly now?: () => number;
  readonly frameMs?: number;
  readonly isImmediate?: (value: T) => boolean;
}) {
  const now = options.now ?? (() => (typeof performance !== 'undefined' ? performance.now() : Date.now()));
  const frameMs = options.frameMs ?? DEFAULT_FRAME_MS;
  let frameId: number | null = null;
  let pending: T | undefined;
  let hasPending = false;
  let lastCommitAt = Number.NEGATIVE_INFINITY;
  let stopped = false;

  const clearFrame = () => {
    if (frameId === null) return;
    options.scheduler.cancel(frameId);
    frameId = null;
  };
  const commitValue = (value: T) => {
    lastCommitAt = now();
    options.commit(value);
  };
  const flush = () => {
    frameId = null;
    if (stopped || !hasPending) {
      hasPending = false;
      pending = undefined;
      return;
    }
    const value = pending as T;
    hasPending = false;
    pending = undefined;
    commitValue(value);
  };

  return {
    push(value: T) {
      if (stopped) return;
      const immediate = options.isImmediate?.(value) ?? false;
      const leading = frameId === null && now() - lastCommitAt >= frameMs;
      if (immediate || leading) {
        clearFrame();
        hasPending = false;
        pending = undefined;
        commitValue(value);
        return;
      }
      pending = value;
      hasPending = true;
      if (frameId === null) frameId = options.scheduler.request(flush);
    },
    cancel() {
      stopped = true;
      clearFrame();
      hasPending = false;
      pending = undefined;
    },
  };
}

/** rAF when the page is visible; a macrotask when it is hidden or rAF is missing. */
export function createBrowserFrameScheduler(): FrameScheduler {
  const timeouts = new Map<number, ReturnType<typeof setTimeout>>();
  let timeoutSeq = 0;
  const canFrame = typeof requestAnimationFrame === 'function';
  const pageHidden = () => typeof document !== 'undefined' && document.hidden === true;
  return {
    request(callback) {
      if (!canFrame || pageHidden()) {
        const id = ++timeoutSeq + 1_000_000_000;
        const handle = setTimeout(() => {
          timeouts.delete(id);
          callback();
        }, 0);
        timeouts.set(id, handle);
        return id;
      }
      return requestAnimationFrame(callback);
    },
    cancel(id) {
      const handle = timeouts.get(id);
      if (handle !== undefined) {
        clearTimeout(handle);
        timeouts.delete(id);
        return;
      }
      if (typeof cancelAnimationFrame === 'function') cancelAnimationFrame(id);
    },
  };
}

/**
 * Keeps high-frequency UI events to at most one unit of work per animation frame.
 * The latest callback wins so the flush observes the newest event state.
 */
export function createFrameCoalescer(scheduler: FrameScheduler) {
  let frameId: number | null = null;
  let pending: (() => void) | null = null;

  return {
    request(callback: () => void): void {
      pending = callback;
      if (frameId !== null) return;
      frameId = scheduler.request(() => {
        frameId = null;
        const task = pending;
        pending = null;
        task?.();
      });
    },
    /**
     * Runs the queued callback synchronously, canceling the scheduled frame.
     * Use when the work must be reflected before the next paint (e.g. keeping a
     * virtual list spacer in sync with content that is about to render).
     */
    flush(): void {
      if (frameId !== null) {
        scheduler.cancel(frameId);
        frameId = null;
      }
      const task = pending;
      pending = null;
      task?.();
    },
    cancel(): void {
      if (frameId !== null) scheduler.cancel(frameId);
      frameId = null;
      pending = null;
    },
  };
}
