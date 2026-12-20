/** Host-local administration of ADR 155 mobile pairing. */
export type RemoteAccessChannel = 'lan' | 'direct' | 'relay';

export type RemoteAccessEndpoint =
  | { readonly kind: 'lanMdns'; readonly service: string }
  | { readonly kind: 'directTls' | 'relay'; readonly uri: string };

export interface RemoteAccessConfirmation {
  readonly confirmationId: string;
  readonly pairingId: string;
  readonly fingerprint: string;
  readonly channel: RemoteAccessChannel;
}

export interface RemoteAccessStatus {
  readonly ok: true;
  readonly enabled: boolean;
  readonly revision: number;
  readonly lanDiscoveryEnabled: boolean;
  readonly lanAdvertising: boolean;
  readonly relayUrl: string | null;
  readonly relayRoutesReady: number;
  readonly relayCleanupPending: number;
  readonly directEndpoints: readonly string[];
  readonly directBindAddress: string | null;
  readonly lanListener: string | null;
  readonly directListener: string | null;
  readonly candidateEndpoints: readonly RemoteAccessEndpoint[];
  readonly hostId: string;
  readonly hostDisplayName: string;
  readonly hostEd25519PubKey: string;
  readonly deviceCount: number;
  readonly activeConnections: readonly {
    readonly deviceId: string;
    readonly channel: RemoteAccessChannel;
    readonly connectedAtMs: number;
  }[];
  readonly pendingConfirmations: readonly RemoteAccessConfirmation[];
}

export interface RemoteAccessConfigPatch {
  readonly expectedRevision: number;
  readonly enabled?: boolean;
  readonly lanDiscoveryEnabled?: boolean;
  readonly relayUrl?: string | null;
  readonly directEndpoints?: readonly string[];
  readonly directBindAddress?: string | null;
}

export interface RemoteAccessPairing {
  readonly ok: true;
  readonly pairingId: string;
  readonly expiresAtMs: number;
  readonly ttlMs: number;
  readonly candidateEndpoints: readonly RemoteAccessEndpoint[];
  /** One-use credential for explicit display only. */
  readonly uri: string;
  /** Encodes the same credential as uri. */
  readonly qr: string;
}

export interface RemoteAccessDevice {
  readonly deviceId: string;
  readonly deviceName: string;
  readonly pairedAtMs: number;
  readonly lastActiveAtMs: number;
  readonly channel: RemoteAccessChannel | null;
  readonly activeConnections: number;
}

export interface DaemonRemoteAccessFailure {
  readonly ok: false;
  readonly code: 'INVALID_INPUT' | 'REMOTE_ACCESS_DISABLED' | 'REMOTE_ACCESS_CONFLICT'
    | 'REMOTE_PAIRING_REJECTED' | 'REMOTE_ACCESS_DENIED' | 'REMOTE_ACCESS_UNAVAILABLE';
}

export interface DaemonRemoteAccessRpc {
  readonly 'remoteAccess.status': { readonly result: RemoteAccessStatus };
  readonly 'remoteAccess.setConfig': {
    readonly params: RemoteAccessConfigPatch;
    readonly result: RemoteAccessStatus;
  };
  readonly 'remoteAccess.createPairing': { readonly result: RemoteAccessPairing };
  readonly 'remoteAccess.confirmPairing': {
    readonly params: Pick<RemoteAccessConfirmation, 'confirmationId' | 'fingerprint'>;
    readonly result: { readonly ok: true; readonly confirmationId: string };
  };
  readonly 'remoteAccess.listDevices': {
    readonly result: { readonly ok: true; readonly revision: number; readonly hostId: string; readonly devices: readonly RemoteAccessDevice[] };
  };
  readonly 'remoteAccess.revokeDevice': {
    readonly params: { readonly deviceId: string };
    readonly result: {
      readonly ok: true;
      readonly deviceId: string;
      readonly revoked: boolean;
      readonly relayCleanupPending: boolean;
    };
  };
}
