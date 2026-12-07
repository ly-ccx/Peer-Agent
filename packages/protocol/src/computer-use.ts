export interface ComputerUseAllowedApp {
  readonly bundle_id: string;
  readonly executable_sha256: readonly number[];
  readonly display_name: string;
}

export interface ComputerUsePolicy {
  readonly enabled: boolean;
  readonly allowed_apps: readonly ComputerUseAllowedApp[];
  readonly bot_apps: Readonly<Record<string, readonly string[]>>;
}

export interface ComputerUsePolicyUpdate {
  readonly expectedRevision: number;
  readonly policy: ComputerUsePolicy;
}

type ProbeFact = 'unknown' | 'unsupported' | 'not_granted' | 'granted';

export interface ComputerUsePreflight {
  readonly accessibility: ProbeFact;
  readonly screen_capture: ProbeFact;
}

export interface ComputerUsePolicySnapshot {
  readonly revision: number;
  readonly policy: ComputerUsePolicy;
  readonly emergencyStopHotkey: 'CommandOrControl+Shift+.';
  readonly hardBlacklist: {
    readonly bundlePrefixes: readonly string[];
    readonly protectedSurfaces: readonly string[];
  };
  readonly helper: {
    readonly ready: boolean;
    readonly preflight: ComputerUsePreflight;
  };
}

export type ComputerUseDelivery = 'background' | 'foreground';
type ComputerUseKey = 'escape' | 'enter' | 'arrow_up' | 'arrow_down' | 'arrow_left' | 'arrow_right';

export type ComputerUseAction =
  | { readonly action: 'inspect_tree' | 'capture_window' | 'activate_foreground' }
  | { readonly action: 'click_ref'; readonly element: string }
  | { readonly action: 'click_coord'; readonly frame: number; readonly x: number; readonly y: number }
  | { readonly action: 'type_text'; readonly element: string; readonly text: string }
  | { readonly action: 'press_key'; readonly element: string; readonly key: ComputerUseKey }
  | { readonly action: 'scroll'; readonly element: string; readonly lines: number };

export interface ComputerUseActionRequest {
  readonly callId: string;
  readonly input: {
    readonly targetRef: string;
    readonly delivery?: ComputerUseDelivery;
    readonly action: ComputerUseAction;
    readonly observationRevision?: number;
  };
}

export interface ComputerUseReceipt {
  readonly callId: string;
  readonly owner: { readonly bot: string; readonly run: string };
  readonly outcome: 'confirmed' | 'unverifiable' | 'suspected_noop' | 'refused';
  readonly reasonCode: string;
  readonly stopGeneration: number;
  readonly route: 'os_accessibility' | 'browser_cdp';
  readonly delivery: ComputerUseDelivery;
  readonly approvalRef: string | null;
  readonly dispatchOutcome: 'settled' | 'not_dispatched' | 'unknown';
  readonly quiesced: boolean;
}

export interface ComputerUseObservation {
  readonly revision: number;
  readonly redactedPreviewAvailable: boolean;
  readonly tree: {
    readonly source: 'untrusted_screen_content';
    readonly untrusted: true;
    readonly call_id: string;
    readonly window_generation: number;
    readonly observation_revision: number;
    readonly text: string;
    readonly truncated: boolean;
  };
}

export interface ComputerUseStopReceipt {
  readonly stopGeneration: number;
  readonly quiesced: boolean;
  readonly elapsedMs: number;
  readonly budgetMet: boolean;
}

export type ComputerUseResult<T> = ({ readonly ok: true } & T) | {
  readonly ok: false;
  readonly code: string;
  readonly revision?: number;
  readonly outcome?: 'refused';
  readonly reasonCode?: string;
  readonly dispatchOutcome?: 'not_dispatched';
};

export interface ComputerUseApi {
  readonly policy: {
    readonly get: () => Promise<ComputerUseResult<ComputerUsePolicySnapshot>>;
    readonly update: (request: ComputerUsePolicyUpdate) => Promise<ComputerUseResult<ComputerUsePolicySnapshot>>;
  };
  readonly preflight: () => Promise<ComputerUseResult<{ readonly preflight: ComputerUsePreflight }>>;
  readonly emergencyStop: () => Promise<ComputerUseResult<ComputerUseStopReceipt>>;
  readonly action: {
    readonly execute: (request: ComputerUseActionRequest) => Promise<ComputerUseResult<{
      readonly receipt: ComputerUseReceipt;
      readonly observation: ComputerUseObservation | null;
    }>>;
  };
}
