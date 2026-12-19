/** Silent recovery for an interaction index that is rebuilding or changing version. */
export const TRANSIENT_REFRESH_DELAYS_MS = [120, 250, 500, 1000, 1500, 2000] as const;

const TRANSIENT_CODES = new Set([
  'INTERACTION_MODEL_REBUILDING',
  'BACKGROUND_VERSION_CHANGED',
  'VERSION_CHANGED',
]);

export type TransientAvailability = 'rebuilding' | 'version_changed';

export class ConversationTransientError extends Error {
  readonly code: string;
  readonly availability: TransientAvailability;

  constructor(code: string, availability: TransientAvailability) {
    super(code);
    this.name = 'ConversationTransientError';
    this.code = code;
    this.availability = availability;
  }
}

type AvailabilityRead = {
  readonly ok?: boolean;
  readonly code?: string;
  readonly availability?: string;
};

type PendingAvailabilityRead = {
  readonly pendingInputsAvailability?: string;
  readonly pendingInputsErrorCode?: string;
};

function namedAvailability(value: string | undefined): TransientAvailability | null {
  return value === 'rebuilding' || value === 'version_changed' ? value : null;
}

function availabilityForCode(code: string): TransientAvailability {
  return code === 'INTERACTION_MODEL_REBUILDING' ? 'rebuilding' : 'version_changed';
}

/** Damaged reads stay visible. Rebuilding and version changes heal without a banner. */
export function transientAvailability(result: AvailabilityRead | null | undefined): TransientAvailability | null {
  if (!result || result.availability === 'damaged') return null;
  const named = namedAvailability(result.availability);
  if (named) return named;
  if (result.ok === false && result.code && TRANSIENT_CODES.has(result.code)) return availabilityForCode(result.code);
  return null;
}

/** The queue blocker code stays backward compatible. Availability is what makes it transient. */
export function transientPendingAvailability(result: PendingAvailabilityRead | null | undefined): TransientAvailability | null {
  if (!result) return null;
  const named = namedAvailability(result.pendingInputsAvailability);
  if (named) return named;
  if (result.pendingInputsErrorCode && TRANSIENT_CODES.has(result.pendingInputsErrorCode)) {
    return availabilityForCode(result.pendingInputsErrorCode);
  }
  return null;
}

export function createTransientRefresh({
  delays = TRANSIENT_REFRESH_DELAYS_MS,
  schedule,
  onExhausted,
  onRetry,
}: {
  readonly delays?: readonly number[];
  readonly schedule: (ms: number, run: () => void) => () => void;
  readonly onExhausted: (kind: 'messages' | 'queue') => void;
  readonly onRetry: () => void;
}) {
  let attempts = 0;
  let cancel = () => {};
  const clear = () => {
    cancel();
    cancel = () => {};
  };
  return {
    reset() {
      clear();
      attempts = 0;
    },
    stop() {
      clear();
      attempts = 0;
    },
    note(kind: 'messages' | 'queue') {
      if (attempts >= delays.length) {
        onExhausted(kind);
        return true;
      }
      const delay = delays[attempts]!;
      attempts += 1;
      clear();
      cancel = schedule(delay, () => {
        cancel = () => {};
        onRetry();
      });
      return false;
    },
  };
}
