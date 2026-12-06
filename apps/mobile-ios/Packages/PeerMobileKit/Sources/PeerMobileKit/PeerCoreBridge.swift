import Foundation

/// Adapter to the shared Rust core. Each network operation stays scoped to the
/// source host. The host owns admission, receipts and approval CAS.
public protocol PeerCoreBridge: Sendable {
    func snapshot() async throws -> MobileState
    func isOnline(host: String) async -> Bool
    func enqueue(target: HostedID, text: String, mutationID: UUID, engine: EngineOption?, model: String?) async throws
    func withdraw(_ message: HostedID) async throws
    func reconcile(_ message: HostedID, dispatchID: String) async throws
    func approve(_ ticket: ApprovalTicket, choice: ApprovalChoice, useHardwareAttestation: Bool) async throws -> ApprovalResolution
    func stop(_ target: StopTarget, requestID: UUID) async throws -> StopState
    func handoffPreview(source: HostedID, target: EngineOption) async throws -> ContextHandoffPack
    func commitHandoff(_ pack: ContextHandoffPack, operationID: UUID) async throws -> HostedID
    func beginPairing(_ uri: String) async throws -> PairingPreview
    func confirmPairing(_ pairingID: UUID, fingerprint: String) async throws
    func cancelPairing(_ pairingID: UUID) async
    func revoke(_ host: String) async throws
    func releaseIdleProcesses(_ host: String) async throws
    func listPairedDevices(_ host: String) async throws -> [PairedDeviceStatus]
    func revokePairedDevice(_ device: HostedID) async throws
    @discardableResult func registerPushSubscription(_ host: String, apnsDeviceToken: Data) async throws -> Bool
    @discardableResult func unregisterPushSubscription(_ host: String) async throws -> Bool
}

public extension PeerCoreBridge {
    func handoffPreview(source: HostedID, target: EngineOption) async throws -> ContextHandoffPack {
        throw MobileFailure.featureUnavailable
    }

    func commitHandoff(_ pack: ContextHandoffPack, operationID: UUID) async throws -> HostedID {
        throw MobileFailure.featureUnavailable
    }

    func revoke(_ host: String) async throws { throw MobileFailure.featureUnavailable }
    func releaseIdleProcesses(_ host: String) async throws { throw MobileFailure.featureUnavailable }
    func listPairedDevices(_ host: String) async throws -> [PairedDeviceStatus] { throw MobileFailure.featureUnavailable }
    func revokePairedDevice(_ device: HostedID) async throws { throw MobileFailure.featureUnavailable }
    @discardableResult func registerPushSubscription(_ host: String, apnsDeviceToken: Data) async throws -> Bool {
        throw MobileFailure.featureUnavailable
    }
    @discardableResult func unregisterPushSubscription(_ host: String) async throws -> Bool {
        throw MobileFailure.featureUnavailable
    }
}

public struct ApprovalSlide: Equatable, Sendable {
    public enum Phase: Equatable, Sendable { case ready, tracking, authenticating }
    public private(set) var phase: Phase = .ready
    public private(set) var progress: Double = 0
    public init() {}

    public mutating func move(distance: Double, travel: Double) {
        guard phase != .authenticating else { return }
        phase = .tracking
        progress = travel > 0 && distance.isFinite ? min(max(distance / travel, 0), 1) : 0
    }

    public mutating func release(isOnline: Bool, isEligible: Bool = true) -> Bool {
        guard phase == .tracking, progress == 1, isOnline, isEligible else {
            if phase != .authenticating { reset() }
            return false
        }
        phase = .authenticating
        return true
    }

    public mutating func reset() {
        phase = .ready
        progress = 0
    }
}

@MainActor
public enum ApprovalFlow {
    public static func submit(_ ticket: ApprovalTicket, choice: ApprovalChoice,
                              completedSlide: Bool, through bridge: any PeerCoreBridge) async throws -> ApprovalResolution {
        guard !Task.isCancelled, ticket.expiresAt > Date() else { throw MobileFailure.expired }
        guard choice != .allowWorkspace || ticket.allowsStandingGrant else { throw MobileFailure.denied }
        let highRisk = ticket.risk == .high && choice == .allowOnce
        guard !highRisk || completedSlide else { throw MobileFailure.denied }
        guard await bridge.isOnline(host: ticket.id.host), !Task.isCancelled else { throw MobileFailure.offline }
        return try await bridge.approve(ticket, choice: choice, useHardwareAttestation: highRisk)
    }
}
