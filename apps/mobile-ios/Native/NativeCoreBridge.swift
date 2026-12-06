import PeerMobileBindings
import Foundation
import Security
import PeerMobileKit

final class ForeignEnclaveKeys: ForeignHardwareKeyStore, Sendable {
    private let store: any HardwareKeyStore

    init(_ store: any HardwareKeyStore) { self.store = store }

    func publicKey() throws -> HardwarePublicKey {
        do { return .p256(uncompressedSec1: try store.publicKey(for: .identity)) }
        catch { throw MobileError.Authentication }
    }

    func sign(challenge: Data) throws -> Data {
        do { return try store.signIdentity(challenge) }
        catch { throw MobileError.Authentication }
    }

    func biometricPublicKey() throws -> HardwarePublicKey? {
        // A device without enrolled biometrics can pair for read-only and
        // low-risk flows. High-risk approval requires a registered key.
        (try? store.publicKey(for: .biometric)).map { .p256(uncompressedSec1: $0) }
    }

    func signWithBiometrics(challenge: Data) async throws -> Data {
        do { return try await store.signWithBiometrics(challenge) }
        catch { throw MobileError.Authentication }
    }
}

actor NativeCoreBridge: PeerCoreBridge {
    private struct Credential: Codable {
        let displayName: String
        let grantBytes: Data
    }
    private struct PendingPairing {
        let preview: PairingPreview
        let exchange: PairingExchange
        let socket: UInt64
        let expiresAt: Date
    }

    private let core: MobileCoreHandle
    private let connector = NativeSocketConnector()
    private let credentials: Keychain
    private let pushKeys: Keychain?
    private let deviceID: String
    private var hosts: [String: HostStatus] = [:]
    private var pending: PendingPairing?
    private var isPairing = false
    private var refreshing: Set<String> = []

    static func load() async throws -> NativeCoreBridge {
        let manager = FileManager.default
        let storage = try manager.url(for: .applicationSupportDirectory, in: .userDomainMask,
                                      appropriateFor: nil, create: true).appending(path: "Peer Mobile")
        try manager.createDirectory(at: storage, withIntermediateDirectories: true)
        #if os(iOS)
        try manager.setAttributes([.protectionKey: FileProtectionType.completeUntilFirstUserAuthentication],
                                  ofItemAtPath: storage.path)
        #endif
        let identity = Keychain(service: "com.peeragent.mobile.hardware")
        let bridge = try NativeCoreBridge(storage: storage, identity: identity)
        try await bridge.restore()
        return bridge
    }

    private init(storage: URL, identity: Keychain) throws {
        credentials = Keychain(service: "com.peeragent.mobile.grants")
        pushKeys = Keychain.notificationKeys
        if let existing = try identity.read("device-id"), let id = String(data: existing, encoding: .utf8),
           UUID(uuidString: id) != nil {
            deviceID = id
        } else {
            guard try identity.read("device-id") == nil else { throw MobileFailure.storage }
            let id = UUID().uuidString.lowercased()
            try identity.write(Data(id.utf8), account: "device-id")
            deviceID = id
        }
        core = try MobileCoreHandle.open(databasePath: storage.appending(path: "mobile.sqlite").path,
                                        keyStore: ForeignEnclaveKeys(SecureEnclaveKeyStore(keychain: identity)))
    }

    private func restore() async throws {
        for hostID in try credentials.accounts() {
            guard let data = try credentials.read(hostID) else { throw MobileFailure.storage }
            let credential = try JSONDecoder().decode(Credential.self, from: data)
            let grant = try importDeviceGrant(credential: credential.grantBytes)
            guard grant.hostId() == hostID, grant.deviceId() == deviceID else { throw MobileFailure.storage }
            try await core.registerGrant(grant: grant)
            hosts[hostID] = HostStatus(id: hostID, name: credential.displayName, deviceID: grant.deviceId())
            provisionPushKey(grant)
        }
    }

    private func provisionPushKey(_ grant: MobileGrant) {
        do {
            guard let pushKeys else { throw MobileFailure.storage }
            try pushKeys.write(grant.exportPushKey(), account: grant.hostId(),
                               protection: kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly)
        } catch {
            hosts[grant.hostId()]?.diagnostic = "加密通知密钥暂未配置。"
        }
    }

    func nextRevision(after revision: UInt64?) async throws -> UInt64 {
        try await core.watchSnapshot(hostId: nil, afterRevision: revision).revision
    }

    func refreshHosts() async {
        let hostIDs = Array(hosts.keys)
        await withTaskGroup(of: Void.self) { group in
            for host in hostIDs {
                group.addTask { await self.refresh(host) }
            }
        }
    }

    private func refresh(_ host: String) async {
        guard refreshing.insert(host).inserted else { return }
        defer { refreshing.remove(host) }
        do {
            let started = ContinuousClock.now
            let endpoint = try await core.refreshConnection(hostId: host, connector: connector)
            let elapsed = started.duration(to: .now).components
            hosts[host]?.link = endpoint.link
            // Reuse probes include authenticated synchronization and queued dispatch.
            // Keep that wall time separate from a host-reported latency metric.
            hosts[host]?.diagnostic = "同步耗时 \(elapsed.seconds * 1000 + elapsed.attoseconds / 1_000_000_000_000_000) ms"
            let entries = try core.snapshot(hostId: host).conversation.outbox
            for entry in entries {
                guard case let .dispatchedUnknown(dispatchID) = entry.status else { continue }
                _ = try await core.reconcileMessage(hostId: host, clientMutationId: entry.clientMutationId,
                                                    dispatchId: dispatchID)
            }
        } catch {
            hosts[host]?.link = nil
            hosts[host]?.latencyMS = nil
            hosts[host]?.diagnostic = presentationError(error).localizedDescription
        }
    }

    func isOnline(host: String) async -> Bool { hosts[host]?.link != nil }

    func snapshot() async throws -> MobileState {
        var state = try core.snapshot(hostId: nil).mobileState
        let cursors = state.hosts.hosts
        state.hosts.hosts = hosts.values.sorted { $0.name.localizedStandardCompare($1.name) == .orderedAscending }.map { host in
            var entry = host
            entry.lastSync = cursors.first { $0.id == host.id }?.lastSync
            return entry
        }
        return state
    }

    func enqueue(target: HostedID, text: String, mutationID: UUID, engine: EngineOption?, model: String?) async throws {
        guard engine == nil, model == nil else { throw MobileFailure.featureUnavailable }
        guard hosts[target.host] != nil else { throw MobileFailure.denied }
        _ = try core.enqueueMessage(hostId: target.host, targetId: target.value, input: .text(text: text),
                                    clientMutationId: mutationID.uuidString.lowercased())
        if hosts[target.host]?.link != nil {
            // Durable enqueue is the receipt for accepting the local draft.
            // Rust preserves an uncertain dispatch until reconciliation.
            do { try await core.flushPendingMessages(hostId: target.host) }
            catch {
                hosts[target.host]?.link = nil
                hosts[target.host]?.diagnostic = presentationError(error).localizedDescription
            }
        }
    }

    func withdraw(_ message: HostedID) async throws {
        try core.withdrawMutation(hostId: message.host, clientMutationId: message.value)
    }

    func reconcile(_ message: HostedID, dispatchID: String) async throws {
        _ = try await core.reconcileMessage(hostId: message.host, clientMutationId: message.value,
                                            dispatchId: dispatchID)
    }

    func approve(_ ticket: ApprovalTicket, choice: ApprovalChoice,
                 useHardwareAttestation: Bool) async throws -> ApprovalResolution {
        guard hosts[ticket.id.host]?.link != nil else { throw MobileFailure.offline }
        guard ticket.expiresAt > Date() else { throw MobileFailure.expired }
        let needsSignature = ticket.risk == .high && choice == .allowOnce
        guard useHardwareAttestation == needsSignature,
              choice != .allowWorkspace || ticket.allowsStandingGrant else { throw MobileFailure.denied }
        let signature: BiometricAttestation?
        if needsSignature {
            do { signature = try await core.attestApproval(hostId: ticket.id.host, ticketId: ticket.id.value) }
            catch MobileError.Authentication { throw MobileFailure.biometricUnavailable }
        } else {
            signature = nil
        }
        try Task.checkCancellation()
        guard ticket.expiresAt > Date() else { throw MobileFailure.expired }
        guard hosts[ticket.id.host]?.link != nil else { throw MobileFailure.offline }
        let decision: ApprovalDecision = switch choice {
        case .allowOnce: .allowOnce
        case .allowWorkspace: .allowWorkspace
        case .deny: .deny
        }
        do {
            let receipt = try await core.submitApproval(hostId: ticket.id.host, submission: ApprovalSubmission(
                approvalTicketId: ticket.id.value, paramHash: ticket.parameterHash, decision: decision,
                biometricAttestation: signature))
            return receipt.resolution(ticket.id)
        } catch { throw presentationError(error) }
    }

    func stop(_ target: PeerMobileKit.StopTarget, requestID: UUID) async throws -> StopState {
        let receipt = try await core.requestRemoteStop(hostId: target.host, requestId: requestID.uuidString.lowercased(),
                                                       runId: target.runID, attemptId: target.attemptID)
        switch receipt {
        case let .requested(id) where UUID(uuidString: id) == requestID: return .requested(requestID)
        case let .stopped(id) where UUID(uuidString: id) == requestID: return .stopped(requestID)
        default: return .unknown(requestID)
        }
    }

    func beginPairing(_ uri: String) async throws -> PairingPreview {
        guard !isPairing, pending == nil else { throw MobileFailure.stale }
        isPairing = true
        defer { isPairing = false }
        do {
            let offer = try parsePairingUri(uri: uri)
            let host = offer.hostId()
            guard hosts[host] == nil else { throw MobileFailure.stale }
            let expires = Date(milliseconds: offer.expiresAtMs())
            for endpoint in offer.candidateEndpoints().sorted(by: { $0.priority < $1.priority }) {
                try Task.checkCancellation()
                do {
                    return try await pairingAttempt(offer, endpoint: endpoint, expires: expires)
                } catch is CancellationError {
                    throw CancellationError()
                } catch MobileError.Authentication {
                    throw MobileError.Authentication
                } catch {
                    guard expires > Date() else { throw MobileFailure.expired }
                }
            }
            throw MobileFailure.offline
        } catch { throw presentationError(error) }
    }

    private func pairingAttempt(_ offer: PairingOffer, endpoint: Endpoint, expires: Date) async throws -> PairingPreview {
        let exchange = try core.beginPairing(offer: offer, deviceId: deviceID)
        let tunnel = endpoint.link == .relay
        let connector = self.connector
        let (socket, fingerprint) = try await bounded(seconds: 3) {
            let socket = try await connector.dial(hostId: offer.hostId(), endpoint: endpoint,
                                                  relay: tunnel ? offer.relayAccess() : nil)
            do {
                let fingerprint = try await withTaskCancellationHandler {
                    try await connector.send(socketId: socket, frame: exchange.helloFrame(useRelay: tunnel))
                    return try exchange.receiveHostHello(frame: await connector.receive(socketId: socket))
                } onCancel: {
                    connector.close(socketId: socket)
                }
                return (socket, fingerprint)
            } catch {
                connector.close(socketId: socket)
                throw error
            }
        } discard: { connector.close(socketId: $0.0) }
        let preview = PairingPreview(id: UUID(), hostName: offer.hostDisplayName(), fingerprint: fingerprint, link: endpoint.link)
        pending = PendingPairing(preview: preview, exchange: exchange, socket: socket, expiresAt: expires)
        return preview
    }

    func confirmPairing(_ pairingID: UUID, fingerprint: String) async throws {
        guard !isPairing, let attempt = pending, attempt.preview.id == pairingID else { throw MobileFailure.stale }
        isPairing = true
        defer {
            isPairing = false
            pending = nil
            connector.close(socketId: attempt.socket)
        }
        do {
            guard attempt.expiresAt > Date() else { throw MobileFailure.expired }
            let connector = self.connector
            let grant = try await bounded(seconds: attempt.expiresAt.timeIntervalSinceNow) {
                try await withTaskCancellationHandler {
                    let proof = try attempt.exchange.confirmFingerprint(fingerprint: fingerprint)
                    try await connector.send(socketId: attempt.socket, frame: proof)
                    return try attempt.exchange.finish(receipt: await connector.receive(socketId: attempt.socket))
                } onCancel: {
                    connector.close(socketId: attempt.socket)
                }
            } discard: { _ in }
            let credential = Credential(displayName: attempt.preview.hostName, grantBytes: try grant.exportCredential())
            try credentials.write(JSONEncoder().encode(credential), account: grant.hostId())
            try await core.registerGrant(grant: grant)
            hosts[grant.hostId()] = HostStatus(id: grant.hostId(), name: credential.displayName, deviceID: grant.deviceId())
            provisionPushKey(grant)
        } catch { throw presentationError(error) }
    }

    func cancelPairing(_ pairingID: UUID) async {
        guard let attempt = pending, attempt.preview.id == pairingID else { return }
        connector.close(socketId: attempt.socket)
        if !isPairing { pending = nil }
    }
}

private func bounded<Value: Sendable>(seconds: Double, operation: @escaping @Sendable () async throws -> Value,
                                      discard: @escaping @Sendable (Value) -> Void) async throws -> Value {
    try await withThrowingTaskGroup(of: Value.self) { group in
        group.addTask {
            let result = try await operation()
            if Task.isCancelled { discard(result); throw CancellationError() }
            return result
        }
        group.addTask {
            try await Task.sleep(for: .seconds(max(0, seconds)))
            throw MobileFailure.offline
        }
        defer { group.cancelAll() }
        do {
            guard let result = try await group.next() else { throw MobileFailure.offline }
            if Task.isCancelled { discard(result); throw CancellationError() }
            return result
        } catch {
            group.cancelAll()
            // A success already queued alongside the timeout still owns its socket.
            while !group.isEmpty {
                if let result = try? await group.next() { discard(result) }
            }
            throw error
        }
    }
}

extension Date {
    fileprivate init(milliseconds: UInt64) {
        self.init(timeIntervalSince1970: Double(milliseconds) / 1000)
    }
}

private extension Endpoint {
    var link: HostLink {
        switch self {
        case .lanMdns: .lan
        case .directTls: .direct
        case .relay: .relay
        }
    }

    var priority: Int {
        switch self {
        case .lanMdns: 0
        case .directTls: 1
        case .relay: 2
        }
    }
}

private func presentationError(_ error: Error) -> Error {
    switch error {
    case MobileError.Expired, MobileError.PairingUnavailable: MobileFailure.expired
    case MobileError.Offline, is URLError: MobileFailure.offline
    case MobileError.Authentication, MobileError.Revoked, MobileError.Conflict: MobileFailure.denied
    case MobileError.Invalid: MobileFailure.invalidInput
    case MobileError.Storage: MobileFailure.storage
    default: error
    }
}

private extension ApprovalReceipt {
    func resolution(_ id: HostedID) -> ApprovalResolution {
        switch self {
        case let .resolved(device, time):
            ApprovalResolution(id: id, resolvedBy: device, at: Date(milliseconds: time), alreadyResolved: false)
        case let .alreadyResolved(device, time):
            ApprovalResolution(id: id, resolvedBy: device, at: Date(milliseconds: time), alreadyResolved: true)
        }
    }
}

private extension MobileSnapshot {
    var mobileState: MobileState {
        var state = MobileState()
        func projection(_ value: Projection) -> PeerMobileKit.Projection {
            .init(id: HostedID(value.hostId, value.id), title: value.title, detail: value.detail)
        }
        func ledger(_ value: LedgerSnapshot) -> Ledger {
            Ledger(value.today.compactMap {
                guard let amount = Decimal(string: $0.amount, locale: Locale(identifier: "en_US_POSIX")) else { return nil }
                return PeerMobileKit.LedgerEntry(currency: $0.currency, amount: amount,
                                                isSubscriptionReference: $0.subscriptionEquivalent)
            })
        }

        state.colleagues.colleagues = colleagues.colleagues.map(projection)
        state.colleagues.matters = colleagues.matters.map(projection)
        state.conversation.threads = conversation.conversations.map(projection)
        state.conversation.messages = conversation.messages.map {
            ChatMessage(id: HostedID($0.hostId, $0.messageId), target: HostedID($0.hostId, $0.botId),
                        isUser: $0.author == "user", text: $0.text)
        }
        state.conversation.artifacts = conversation.artifacts.map(projection)
        state.conversation.diffs = conversation.diffs.map(projection)
        state.conversation.outbox = conversation.outbox.map {
            let status: DeliveryStatus = switch $0.status {
            case .pendingSend: .pending
            case let .dispatchedUnknown(id): .unknown(dispatchID: id)
            case let .acknowledged(id): .acknowledged(attemptID: id)
            case .withdrawn: .withdrawn
            }
            let text: String? = if case let .text(value) = $0.input { value } else { nil }
            return OutboxEntry(id: HostedID($0.hostId, $0.clientMutationId), target: HostedID($0.hostId, $0.targetId),
                               text: text, status: status)
        }
        state.approvals.pending = approvals.pending.map {
            let risk: ApprovalRisk = switch $0.riskLevel {
            case .low: .low
            case .medium: .medium
            case .high: .high
            }
            return ApprovalTicket(id: HostedID($0.hostId, $0.approvalTicketId), parameterHash: $0.paramHash,
                                  risk: risk, eligibleForStandingGrant: $0.eligibleForStandingGrant,
                                  expiresAt: Date(milliseconds: $0.expiresAtMs), summary: $0.summary)
        }
        state.approvals.resolved = approvals.resolved.map {
            $0.receipt.resolution(HostedID($0.hostId, $0.approvalTicketId))
        }
        state.hosts.hosts = hostsEngines.hosts.map {
            var status = HostStatus(id: $0.hostId, name: $0.hostId)
            status.lastSync = $0.lastSyncedAtMs.map(Date.init(milliseconds:))
            return status
        }
        state.hosts.engines = hostsEngines.runtimes.map(projection)
        state.hosts.ledger = ledger(hostsEngines.aggregate)
        state.hosts.hostLedgers = Dictionary(hostsEngines.hostLedgers.map { ($0.hostId, ledger($0.ledger)) },
                                              uniquingKeysWith: { current, _ in current })
        return state
    }
}
