export type HostLeaseResource = 'gpu_exclusive' | 'heavy_build_slots' | 'audio_realtime' | { readonly local_port: number };

export interface BotBusLease {
  readonly id: string;
  readonly resource: HostLeaseResource;
  readonly holder: string;
  readonly token: number;
  readonly state: 'active' | 'draining';
  readonly drainUntil: number;
  readonly expires: number;
}

export interface BotBusEvent {
  readonly seq: number;
  readonly at: number;
  readonly kind: string;
  readonly subject: string;
  readonly subjectType?: 'message' | 'delivery';
  readonly title?: string | null;
  readonly bot: string;
}

// Message bodies are UntrustedInterBotData. Consumers render these fields as text.
export interface BotBusContent {
  readonly title?: string;
  readonly summary?: string;
  readonly recipientBotId?: string;
}

export interface BotBusMessage extends BotBusContent {
  readonly issuerBotId?: string;
  readonly correlationId?: string;
  readonly request?: BotBusContent;
}

export interface BotBusDelivery {
  readonly messageId: string;
  readonly envelope: BotBusContent & {
    readonly verifiedSender: { readonly botId: string; readonly displayName: string };
    readonly correlationId: string;
    readonly recipientBotId: string;
  };
  readonly state: string;
  readonly attempt: number;
  readonly receipt: { readonly disposition: string; readonly summary: string } | null;
  readonly approvals?: readonly { readonly approvalId: string; readonly state: string; readonly capabilityId: string }[];
}

export type BotBusResult<T> = ({ readonly ok: true } & T) | { readonly ok: false; readonly code: string };
export type BotBusTracePage = { readonly seq: number; readonly events: readonly BotBusEvent[] };
export type HostLeaseSnapshot = { readonly seq: number; readonly leases: readonly BotBusLease[]; readonly mutes: readonly string[] };
export type BotBusNotice = { readonly type: 'change'; readonly seq: number; readonly snapshot: boolean }
  | { readonly type: 'ready' | 'disconnected' };

export interface BotBusApi {
  readonly list: () => Promise<BotBusResult<HostLeaseSnapshot>>;
  readonly forceRelease: (input: { readonly leaseId: string; readonly fencingToken: number }) => Promise<BotBusResult<{ readonly released: boolean }>>;
  readonly setMute: (input: { readonly botId?: string; readonly muted: boolean }) => Promise<BotBusResult<{ readonly mutes: readonly string[] }>>;
  readonly trace: (input: { readonly after: number; readonly limit: number }) => Promise<BotBusResult<BotBusTracePage>>;
  readonly message: (input: { readonly messageId: string }) => Promise<BotBusResult<{ readonly record: BotBusMessage | null }>>;
  readonly delivery: (input: { readonly deliveryId: string }) => Promise<BotBusResult<BotBusDelivery>>;
  readonly onChange: (listener: (notice: BotBusNotice) => void) => () => void;
}
