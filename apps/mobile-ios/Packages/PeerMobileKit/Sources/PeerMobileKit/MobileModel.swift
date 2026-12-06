import Foundation
import Observation

@MainActor @Observable
public final class MobileModel {
    public enum Tab: String, CaseIterable, Identifiable {
        case colleagues = "同事", conversation = "对话", approvals = "审批", hosts = "宿主机"
        public var id: Self { self }
    }

    public var tab: Tab = .colleagues
    public var selectedHost: String?
    public var thread: HostedID?
    public var draft: String {
        get { thread.flatMap { drafts[$0] } ?? "" }
        set { if let thread { drafts[thread] = newValue } }
    }
    public private(set) var state = MobileState()
    public private(set) var pendingApprovals: Set<HostedID> = []
    public private(set) var stopStates: [StopTarget: StopState] = [:]
    public private(set) var handoff: ContextHandoffPack?
    public var pairing: PairingPreview?
    public var errorMessage: String?
    public private(set) var sending: Set<HostedID> = []
    public private(set) var pins: [HostedID] = []
    public var handoffBusy = false

    @ObservationIgnored private let bridge: any PeerCoreBridge
    @ObservationIgnored private let defaults: UserDefaults?
    private var drafts: [HostedID: String] = [:] {
        didSet { persist(drafts.map { SavedDraft(target: $0.key, text: $0.value) }, key: "mobile.drafts") }
    }
    private var modelSelections: [HostedID: String] = [:]
    private var engineSelections: [HostedID: EngineOption] = [:]
    @ObservationIgnored private var readRevision: UInt64 = 0
    @ObservationIgnored private var handoffRevision: UUID?
    @ObservationIgnored private var handoffOperationID: UUID?

    private struct SavedDraft: Codable {
        let target: HostedID
        let text: String
    }

    public init(bridge: any PeerCoreBridge, defaults: UserDefaults? = nil) {
        self.bridge = bridge
        self.defaults = defaults
        if let data = defaults?.data(forKey: "mobile.pins"), let saved = try? JSONDecoder().decode([HostedID].self, from: data) {
            pins = saved
        }
        if let data = defaults?.data(forKey: "mobile.drafts"), let saved = try? JSONDecoder().decode([SavedDraft].self, from: data) {
            drafts = Dictionary(saved.map { ($0.target, $0.text) }, uniquingKeysWith: { _, last in last })
        }
    }

    private func persist(_ value: some Encodable, key: String) {
        if let encoded = try? JSONEncoder().encode(value) { defaults?.set(encoded, forKey: key) }
    }

    public func refresh() async {
        readRevision += 1
        let requested = readRevision
        do {
            let snapshot = try await bridge.snapshot()
            guard requested == readRevision, !Task.isCancelled else { return }
            state = snapshot
            if thread == nil {
                thread = snapshot.conversation.threads.first?.id ?? snapshot.colleagues.colleagues.first?.id
            }
        } catch { show(error) }
    }

    public func show(_ error: Error) {
        guard !(error is CancellationError), !Task.isCancelled else { return }
        errorMessage = error.localizedDescription
    }

    public func hostName(_ id: String) -> String {
        state.hosts.hosts.first { $0.id == id }?.name ?? id
    }

    public func isOnline(_ host: String) -> Bool {
        state.hosts.hosts.contains { $0.id == host && $0.link != nil }
    }

    public func open(_ target: HostedID) {
        thread = target
        tab = .conversation
    }

    public func togglePin(_ id: HostedID) {
        if let index = pins.firstIndex(of: id) { pins.remove(at: index) }
        else { pins.append(id) }
        persist(pins, key: "mobile.pins")
    }

    public func movePin(_ id: HostedID, by offset: Int) {
        guard let index = pins.firstIndex(of: id), pins.indices.contains(index + offset) else { return }
        pins.swapAt(index, index + offset)
        persist(pins, key: "mobile.pins")
    }

    public func send() async {
        guard let target = thread,
              !draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
              sending.insert(target).inserted else { return }
        let input = draft
        let binding = engineBinding
        let selection: EngineOption? = if case let .empty(option) = binding { option } else { nil }
        let model = selectedModel
        defer { sending.remove(target) }
        if case .readOnly = binding { show(MobileFailure.denied); return }
        do {
            try await bridge.enqueue(target: target, text: input, mutationID: UUID(),
                                     engine: selection, model: model)
            if drafts[target] == input { drafts.removeValue(forKey: target) }
            await refresh()
        } catch { show(error) }
    }

    public func updateOutbox(_ entry: OutboxEntry) async {
        do {
            switch entry.status {
            case .pending:
                try await bridge.withdraw(entry.id)
            case let .unknown(dispatchID):
                try await bridge.reconcile(entry.id, dispatchID: dispatchID)
            default: return
            }
            await refresh()
        } catch { show(error) }
    }

    public var engineBinding: ThreadEngine {
        guard let thread else { return .unavailable }
        let binding = state.conversation.engineBindings[thread] ?? .unavailable
        if case .empty = binding, let chosen = engineSelections[thread],
           eligibleEngines.contains(chosen) { return .empty(chosen) }
        return binding
    }

    public var eligibleEngines: [EngineOption] {
        thread.flatMap { state.conversation.eligibleEngines[$0] } ?? []
    }

    public var selectedModel: String? {
        guard let thread, let selected = modelSelections[thread],
              engineBinding.engine?.models.contains(selected) == true else { return nil }
        return selected
    }

    public func selectModel(_ name: String) {
        guard let thread, engineBinding.engine?.models.contains(name) == true else { return }
        if case .readOnly = engineBinding { return }
        modelSelections[thread] = name
    }

    public func selectEngine(_ engine: EngineOption) {
        guard let thread, eligibleEngines.contains(engine) else { return }
        var binding = engineBinding
        do {
            try binding.select(engine)
            engineSelections[thread] = engine
            modelSelections.removeValue(forKey: thread)
        } catch { show(error) }
    }

    public func previewHandoff(to target: EngineOption) async throws {
        guard !handoffBusy, let thread, engineBinding.permitsHandoff, eligibleEngines.contains(target),
              engineBinding.engine?.matchesIdentity(target) != true else { throw MobileFailure.denied }
        let revision = UUID()
        handoffRevision = revision
        handoff = nil
        handoffOperationID = nil
        let preview = try await bridge.handoffPreview(source: thread, target: target)
        guard !Task.isCancelled, self.thread == thread, handoffRevision == revision, preview.source == thread,
              preview.target.matchesIdentity(target) else { throw MobileFailure.stale }
        handoff = preview
        handoffOperationID = UUID()
    }

    public func clearHandoff() {
        guard !handoffBusy else { return }
        handoffRevision = nil
        handoff = nil
        handoffOperationID = nil
    }

    @discardableResult public func commitHandoff() async -> Bool {
        guard !handoffBusy, let handoff, let operationID = handoffOperationID,
              thread == handoff.source, engineBinding.permitsHandoff else { return false }
        handoffBusy = true
        defer { handoffBusy = false }
        do {
            let destination = try await bridge.commitHandoff(handoff, operationID: operationID)
            guard destination != handoff.source, destination.host == handoff.source.host else { throw MobileFailure.stale }
            if thread == handoff.source { open(destination) }
            self.handoff = nil
            handoffOperationID = nil
            await refresh()
            return true
        } catch { show(error); return false }
    }

    public func approve(_ ticket: ApprovalTicket, choice: ApprovalChoice, completedSlide: Bool = false) async {
        guard state.approvals.pending.contains(where: { $0.id == ticket.id && $0.parameterHash == ticket.parameterHash }),
              pendingApprovals.insert(ticket.id).inserted else { return }
        defer { pendingApprovals.remove(ticket.id) }
        do {
            let receipt = try await ApprovalFlow.submit(ticket, choice: choice, completedSlide: completedSlide, through: bridge)
            guard receipt.id == ticket.id else { throw MobileFailure.stale }
            readRevision += 1
            state.approvals.archive(receipt)
        } catch { show(error) }
    }

    public func stop(thread: HostedID, target: StopTarget) async {
        guard thread.host == target.host, state.conversation.currentRuns[thread] == target else { return }
        let request: UUID
        switch stopStates[target] {
        case .sending, .stopped, .requested: return
        case let .unknown(previous): request = previous
        default: request = UUID()
        }
        stopStates[target] = .sending(request)
        do { stopStates[target] = try await bridge.stop(target, requestID: request) }
        catch { stopStates[target] = .rejected; show(error) }
    }

    public func beginPairing(_ uri: String) async throws -> PairingPreview {
        let result = try await bridge.beginPairing(uri.trimmingCharacters(in: .whitespacesAndNewlines))
        if Task.isCancelled {
            await bridge.cancelPairing(result.id)
            throw CancellationError()
        }
        pairing = result
        return result
    }

    public func confirmPairing(_ preview: PairingPreview, fingerprint: String) async throws {
        guard pairing?.id == preview.id, fingerprint == preview.fingerprint else { throw MobileFailure.denied }
        defer { pairing = nil }
        try await bridge.confirmPairing(preview.id, fingerprint: fingerprint)
        await refresh()
    }

    public func cancelPairing() async {
        guard let pairing else { return }
        self.pairing = nil
        await bridge.cancelPairing(pairing.id)
    }

    public func revoke(_ host: String) async {
        do { try await bridge.revoke(host); await refresh() }
        catch { show(error) }
    }

    public func releaseIdle(_ host: String) async {
        do { try await bridge.releaseIdleProcesses(host); await refresh() }
        catch { show(error) }
    }

    public func comment(on path: String) {
        guard !path.isEmpty else { return }
        let reference = "关于「\(path)」："
        let previous = draft
        draft = previous.isEmpty ? reference : previous + "\n" + reference
    }
}
