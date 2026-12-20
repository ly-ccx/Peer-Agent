import { highlightCode, loadHighlightLanguage } from './codeHighlighter.ts';
import { createHighlightWorker } from './codeHighlightWorkerEntry.ts';
import {
  planClosedCodeHighlight,
  writeHighlightCache,
  type HighlightedCode,
} from './highlightBudget.ts';

export interface HighlightWorkerMessage {
  readonly id: number;
  readonly html: string | null;
  readonly language: string | null;
}

export interface HighlightTransport {
  post(message: { readonly id: number; readonly code: string; readonly language: string }): void;
  subscribe(listener: (message: HighlightWorkerMessage) => void): () => void;
  onError?: (listener: () => void) => () => void;
}

const EMPTY: HighlightedCode = { html: null, language: null };

function isWorkerMessage(value: unknown): value is HighlightWorkerMessage {
  if (!value || typeof value !== 'object') return false;
  const record = value as { id?: unknown; html?: unknown; language?: unknown };
  return typeof record.id === 'number'
    && (record.html === null || typeof record.html === 'string')
    && (record.language === null || typeof record.language === 'string');
}

function idle(run: () => void): void {
  if (typeof requestIdleCallback === 'function') {
    requestIdleCallback(() => run());
    return;
  }
  setTimeout(run, 0);
}

function browserTransport(): HighlightTransport | null {
  const worker = createHighlightWorker();
  if (!worker) return null;
  const listeners = new Set<(message: HighlightWorkerMessage) => void>();
  const failureListeners = new Set<() => void>();
  let failed = false;
  worker.onmessage = (event: MessageEvent<unknown>) => {
    if (!isWorkerMessage(event.data)) return;
    for (const listener of listeners) listener(event.data);
  };
  worker.onerror = () => {
    failed = true;
    worker.terminate();
    for (const onFail of [...failureListeners]) onFail();
    failureListeners.clear();
    listeners.clear();
  };
  return {
    post(message) {
      if (failed) throw new Error('highlight worker failed');
      worker.postMessage(message);
    },
    subscribe(listener) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    onError(listener: () => void) {
      if (failed) { listener(); return () => {}; }
      failureListeners.add(listener);
      return () => failureListeners.delete(listener);
    },
  };
}

export function createCodeHighlightClient(options?: {
  readonly transport?: HighlightTransport | null;
  readonly highlight?: (code: string, language: string) => HighlightedCode;
  readonly schedule?: (run: () => void) => void;
}) {
  const highlight = options?.highlight ?? highlightCode;
  const schedule = options?.schedule ?? idle;
  let transport = options && 'transport' in options ? options.transport ?? null : undefined;
  let seq = 0;
  const inflight = new Map<string, { id: number; listeners: Set<(value: HighlightedCode) => void> }>();

  const resolveTransport = () => {
    if (transport === undefined) {
      try {
        transport = browserTransport();
      } catch {
        transport = null;
      }
    }
    return transport;
  };

  return {
    request(code: string, language: string | undefined, onResult: (value: HighlightedCode) => void): () => void {
      const plan = planClosedCodeHighlight(code, language, true);
      if (plan.action === 'skip') return () => {};
      if (plan.action === 'ready') {
        onResult(plan.value);
        return () => {};
      }
      const key = plan.key;
      let dropped = false;
      const notify = (value: HighlightedCode) => {
        if (!dropped) onResult(value);
      };
      const existing = inflight.get(key);
      if (existing) {
        existing.listeners.add(notify);
        return () => {
          dropped = true;
          existing.listeners.delete(notify);
        };
      }
      const id = ++seq;
      const bucket = { id, listeners: new Set<(value: HighlightedCode) => void>([notify]) };
      inflight.set(key, bucket);
      const deliver = (value: HighlightedCode) => {
        if (inflight.get(key)?.id === id) inflight.delete(key);
        writeHighlightCache(key, value);
        for (const listener of bucket.listeners) listener(value);
      };
      const locally = () => {
        schedule(() => {
          const finish = () => {
            try {
              deliver(highlight(code, plan.language));
            } catch {
              deliver(EMPTY);
            }
          };
          if (options?.highlight) {
            finish();
            return;
          }
          void loadHighlightLanguage(plan.language).then(finish).catch(() => deliver(EMPTY));
        });
      };
      let unsubscribe: (() => void) | null = null;
      let unsubscribeError: (() => void) | null = null;
      try {
        const active = resolveTransport();
        if (!active) {
          locally();
        } else {
          const cleanup = () => {
            unsubscribe?.();
            unsubscribe = null;
            unsubscribeError?.();
            unsubscribeError = null;
          };
          unsubscribe = active.subscribe((message) => {
            if (message.id !== id) return;
            cleanup();
            deliver({ html: message.html, language: message.language });
          });
          unsubscribeError = active.onError?.(() => {
            cleanup();
            transport = null;
            locally();
          }) ?? null;
          active.post({ id, code, language: plan.language });
        }
      } catch {
        unsubscribe?.();
        unsubscribeError?.();
        transport = null;
        locally();
      }
      return () => {
        dropped = true;
        bucket.listeners.delete(notify);
      };
    },
  };
}

let singleton: ReturnType<typeof createCodeHighlightClient> | null = null;

export function requestClosedCodeHighlight(
  code: string,
  language: string | undefined,
  onResult: (value: HighlightedCode) => void,
): () => void {
  singleton ??= createCodeHighlightClient();
  return singleton.request(code, language, onResult);
}
