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
        var revoked: Bool? = nil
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
    private var approvalReceipts: [HostedID: ApprovalResolution] = [:]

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
            if credential.revoked == true { markRevoked(hostID) }
            else { provisionPushKey(grant) }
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

    func refreshHosts() async {
        let hostIDs = Array(hosts.keys)
        await withTaskGroup(of: Void.self) { group in
            for host in hostIDs {
                group.addTask { await self.refresh(host) }
            }
        }
    }

    private func refresh(_ host: String) async {
        guard hosts[host]?.revoked != true, refreshing.insert(host).inserted else { return }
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
                do {
                    _ = try await core.reconcileMessage(hostId: host, clientMutationId: entry.clientMutationId,
                                                        dispatchId: dispatchID)
                } catch MobileError.Conflict {
                    // Keep uncertain legacy dispatches visible until their original receipt is available.
                }
            }
        } catch {
            _ = recordFailure(error, host: host)
        }
    }

    func isOnline(host: String) async -> Bool { hosts[host]?.link != nil }

    func snapshot() async throws -> MobileState {
        var state = try core.snapshot(hostId: nil).mobileState
        state.applyStructuredProjection(try core.structuredSnapshot(hostId: nil))
        let cursors = state.hosts.hosts
        state.hosts.hosts = hosts.values.sorted { $0.name.localizedStandardCompare($1.name) == .orderedAscending }.map { host in
            var entry = host
            let cursor = cursors.first { $0.id == host.id }
            entry.lastSync = cursor?.lastSync
            entry.eventSeq = cursor?.eventSeq
            return entry
        }
        for receipt in approvalReceipts.values where !state.approvals.resolved.contains(where: { $0.id == receipt.id }) {
            state.approvals.archive(receipt)
        }
        return state
    }

    func enqueue(target: HostedID, text: String, mutationID: UUID, engine: EngineOption?, model: String?) async throws {
        do {
            try ensureConnected(target.host)
            let rows = try core.structuredSnapshot(hostId: target.host)
            let thread = rows.lazy.compactMap { row -> ConversationProjection? in
                guard case let .conversation(item) = row.projection, item.conversationId == target.value else { return nil }
                return item
            }.first
            let workspace = thread?.workspaceId ?? rows.lazy.compactMap { row -> String? in
                guard case let .bot(item) = row.projection, item.workspaceId == target.value else { return nil }
                return item.workspaceId
            }.first
            guard let workspace else { throw MobileFailure.stale }
            let selection: EngineSelection?
            if let engine, let kind = engine.kind {
                selection = EngineSelection(kind: kind.ffiKind, instanceId: engine.id, model: model, effort: nil)
            } else {
                guard engine == nil, model == nil else { throw MobileFailure.stale }
                selection = nil
            }
            _ = try await core.sendMessage(hostId: target.host, workspaceId: workspace,
                                           conversationId: thread?.conversationId,
                                           clientMutationId: mutationID.uuidString.lowercased(), text: text, engine: selection)
        } catch {
            let failure = recordFailure(error, host: target.host)
            if failure as? MobileFailure == .offline { throw MobileFailure.draftOffline }
            throw failure
        }
    }

    func withdraw(_ message: HostedID) async throws {
        do { try core.withdrawMutation(hostId: message.host, clientMutationId: message.value) }
        catch { throw presentationError(error) }
    }

    func reconcile(_ message: HostedID, dispatchID: String) async throws {
        try await remote(message.host) {
            do {
                _ = try await core.reconcileMessage(hostId: message.host, clientMutationId: message.value,
                                                    dispatchId: dispatchID)
            } catch MobileError.Conflict { throw MobileFailure.outcomeUnknown }
        }
    }

    func approve(_ ticket: ApprovalTicket, choice: ApprovalChoice,
                 useHardwareAttestation: Bool) async throws -> ApprovalResolution {
        try ensureConnected(ticket.id.host)
        guard ticket.expiresAt > Date() else { throw MobileFailure.expired }
        guard let revision = ticket.approvalRevision else { throw MobileFailure.approvalStaleRevision }
        let needsSignature = ticket.risk == .high && choice == .allowOnce
        guard useHardwareAttestation == needsSignature,
              choice != .allowWorkspace || ticket.allowsStandingGrant else { throw MobileFailure.denied }
        let decision: ApprovalDecision = switch choice {
        case .allowOnce: .allowOnce
        case .allowWorkspace: .allowWorkspace
        case .deny: .deny
        }
        do {
            try Task.checkCancellation()
            // Rust binds the one-use nonce to this exact revision and invokes the Secure Enclave callback.
            let receipt = try await core.resolveApproval(
                hostId: ticket.id.host, ticketId: ticket.id.value, approvalRevision: revision,
                paramHash: ticket.parameterHash, decision: decision, authenticateBiometric: needsSignature
            ).resolution(ticket.id)
            approvalReceipts[ticket.id] = receipt
            return receipt
        } catch {
            throw recordFailure(error, host: ticket.id.host)
        }
    }

    func stop(_ target: PeerMobileKit.StopTarget, requestID: UUID) async throws -> StopState {
        try await remote(target.host) {
            let receipt = try await core.stopRemoteRun(hostId: target.host, requestId: requestID.uuidString.lowercased(),
                                                       runId: target.runID, attemptId: target.attemptID)
            switch receipt {
            case let .requested(id) where UUID(uuidString: id) == requestID: return .requested(requestID)
            case let .stopped(id) where UUID(uuidString: id) == requestID: return .stopped(requestID)
            default: return .unknown(requestID)
            }
        }
    }

    func handoffPreview(source: HostedID, target: EngineOption) async throws -> ContextHandoffPack {
        try await remote(source.host) {
            let rows = try core.structuredSnapshot(hostId: source.host)
            guard let thread = rows.lazy.compactMap({ row -> ConversationProjection? in
                guard case let .conversation(item) = row.projection, item.conversationId == source.value else { return nil }
                return item
            }).first else { throw MobileFailure.stale }
            let request = HandoffTarget(workspaceId: thread.workspaceId, sourceConversationId: source.value,
                                        targetInstanceId: target.id, targetModel: nil, targetEffort: nil)
            let receipt = try await core.handoffPreview(hostId: source.host, target: request)
            return try receipt.mobilePack(source: source, workspace: thread.workspaceId, target: target)
        }
    }

    func commitHandoff(_ pack: ContextHandoffPack, operationID: UUID) async throws -> HostedID {
        let host = pack.source.host
        return try await remote(host) {
            guard let workspace = pack.workspaceID, let revision = UInt64(pack.targetRevision) else {
                throw MobileFailure.stale
            }
            let request = HandoffTarget(workspaceId: workspace, sourceConversationId: pack.source.value,
                                        targetInstanceId: pack.target.id, targetModel: nil, targetEffort: nil)
            let receipt = try await core.handoffCommit(hostId: host, target: request, sourceRevision: pack.sourceRevision,
                                                      targetRevision: revision, operationId: operationID.uuidString.lowercased())
            guard !receipt.conversationId.isEmpty, receipt.conversationId != pack.source.value,
                  receipt.lockedRuntime.instanceId == pack.target.id else { throw MobileFailure.outcomeUnknown }
            await syncAfterReceipt(host)
            return HostedID(host, receipt.conversationId)
        }
    }

    func releaseIdleProcesses(_ host: String) async throws {
        try await remote(host) {
            let receipt = try await core.releaseRuntimePool(hostId: host, instanceId: nil)
            hosts[host]?.diagnostic = "已释放 \(receipt.releasedCount) 个空闲进程，\(receipt.skippedBusyCount) 个仍在运行。"
            await syncAfterReceipt(host)
        }
    }

    func listPairedDevices(_ host: String) async throws -> [PairedDeviceStatus] {
        try await remote(host) {
            try await core.listPairedDevices(hostId: host).map { device in
                let link: HostLink? = switch device.channel {
                case .lan: .lan
                case .direct: .direct
                case .relay: .relay
                case nil: nil
                }
                return PairedDeviceStatus(id: device.deviceId, name: device.deviceName,
                                          pairedAt: Date(milliseconds: device.pairedAtMs),
                                          lastActiveAt: Date(milliseconds: device.lastActiveAtMs),
                                          link: link, activeConnections: device.activeConnections)
            }
        }
    }

    func revoke(_ host: String) async throws {
        guard let device = hosts[host]?.deviceID else { throw MobileFailure.stale }
        try await revokePairedDevice(HostedID(host, device))
    }

    func revokePairedDevice(_ device: HostedID) async throws {
        try await remote(device.host) {
            let receipt = try await core.revokePairedDevice(hostId: device.host, deviceId: device.value)
            guard receipt.deviceId == device.value else { throw MobileFailure.outcomeUnknown }
            guard receipt.revoked else { throw MobileFailure.stale }
            if device.value == hosts[device.host]?.deviceID { markRevoked(device.host) }
        }
    }

    @discardableResult func registerPushSubscription(_ host: String, apnsDeviceToken: Data) async throws -> Bool {
        try await remote(host) {
            guard !apnsDeviceToken.isEmpty, let pushKeys, try pushKeys.read(host) != nil else {
                throw MobileFailure.storage
            }
            return try await core.registerPushSubscription(hostId: host, platform: .apns,
                                                           devicePushToken: apnsDeviceToken.map { String(format: "%02x", $0) }.joined())
        }
    }

    @discardableResult func unregisterPushSubscription(_ host: String) async throws -> Bool {
        try await remote(host) { try await core.unregisterPushSubscription(hostId: host) }
    }

    private func syncAfterReceipt(_ host: String) async {
        do { _ = try await core.syncStructured(hostId: host) }
        catch { _ = recordFailure(error, host: host) }
    }

    private func ensureConnected(_ host: String) throws {
        if hosts[host]?.revoked == true { throw MobileFailure.deviceRevoked }
        guard hosts[host]?.link != nil else { throw MobileFailure.offline }
    }

    private func remote<T>(_ host: String, _ operation: () async throws -> T) async throws -> T {
        do {
            try ensureConnected(host)
            return try await operation()
        } catch { throw recordFailure(error, host: host) }
    }

    private func markRevoked(_ host: String) {
        hosts[host]?.revoked = true
        hosts[host]?.link = nil
        hosts[host]?.latencyMS = nil
        hosts[host]?.diagnostic = MobileFailure.deviceRevoked.localizedDescription
        do {
            try pushKeys?.remove(host)
            if let data = try credentials.read(host) {
                var credential = try JSONDecoder().decode(Credential.self, from: data)
                if credential.revoked != true {
                    credential.revoked = true
                    try credentials.write(JSONEncoder().encode(credential), account: host)
                }
            }
        } catch {
            hosts[host]?.diagnostic = MobileFailure.deviceRevoked.localizedDescription + " " + MobileFailure.storage.localizedDescription
        }
    }

    private func recordFailure(_ error: Error, host: String) -> Error {
        let failure = presentationError(error)
        switch failure as? MobileFailure {
        case .deviceRevoked: markRevoked(host)
        case .offline:
            hosts[host]?.link = nil
            hosts[host]?.latencyMS = nil
            hosts[host]?.diagnostic = failure.localizedDescription
        default: break
        }
        return failure
    }

    func beginPairing(_ uri: String) async throws -> PairingPreview {
        guard !isPairing, pending == nil else { throw MobileFailure.stale }
        isPairing = true
        defer { isPairing = false }
        do {
            let offer = try parsePairingUri(uri: uri)
            let host = offer.hostId()
            guard hosts[host] == nil || hosts[host]?.revoked == true else { throw MobileFailure.stale }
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
            if hosts[grant.hostId()]?.revoked == true {
                try await core.forgetGrant(hostId: grant.hostId())
            }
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
    init(milliseconds: UInt64) {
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

func presentationError(_ error: Error) -> Error {
    if let remote = error as? RemoteOperationError {
        return switch remote {
        case .ConversationRuntimeLocked: MobileFailure.conversationRuntimeLocked
        case .ApprovalStaleRevision: MobileFailure.approvalStaleRevision
        case .BiometricAttestationRequired: MobileFailure.biometricAttestationRequired
        case .BiometricAttestationReplayed: MobileFailure.biometricAttestationReplayed
        case .DeviceRevoked: MobileFailure.deviceRevoked
        case .HostUnreachable: MobileFailure.offline
        case .Conflict, .NotFound: MobileFailure.stale
        case .InvalidInput: MobileFailure.invalidInput
        case .Denied, .CoreRejected: MobileFailure.denied
        case .OutcomeUnknown: MobileFailure.outcomeUnknown
        }
    }
    return switch error {
    case MobileError.Expired, MobileError.PairingUnavailable: MobileFailure.expired
    case MobileError.Offline, is URLError: MobileFailure.offline
    case MobileError.Revoked: MobileFailure.deviceRevoked
    case MobileError.Authentication, MobileError.Conflict: MobileFailure.denied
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
        func projection(_ value: PeerMobileBindings.Projection) -> PeerMobileKit.Projection {
            .init(id: HostedID(value.hostId, value.id), title: value.title, detail: value.detail)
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
            status.eventSeq = $0.lastSeenSeq
            return status
        }
        state.hosts.engines = hostsEngines.runtimes.map(projection)
        state.hosts.ledger = hostsEngines.aggregate.mobileLedger
        state.hosts.hostLedgers = Dictionary(hostsEngines.hostLedgers.map { ($0.hostId, $0.ledger.mobileLedger) },
                                              uniquingKeysWith: { current, _ in current })
        return state
    }
}
