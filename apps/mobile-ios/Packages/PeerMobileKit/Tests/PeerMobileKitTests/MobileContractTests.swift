import Foundation
import Testing
@testable import PeerMobileKit

@Suite struct MobileContractTests {
    @Test func themesMeetAccessibleContrast() {
        for theme in [FrostTheme.paper, .obsidian] {
            for background in [theme.sheet, theme.backdrop, theme.sunken, theme.active, theme.hover,
                               theme.warningWash, theme.dangerWash, theme.diffAdded, theme.diffRemoved] {
                for foreground in [theme.ink, theme.soft, theme.muted] {
                    #expect(foreground.contrast(against: background) >= 4.5)
                }
            }
            #expect(theme.dangerInk.contrast(against: theme.dangerWash) >= 4.5)
            #expect(theme.dangerInk.contrast(against: theme.sheet) >= 4.5)
            #expect(theme.keycapInk.contrast(against: theme.keycap) >= 4.5)
            #expect(theme.dangerKeycapInk.contrast(against: theme.dangerKeycap) >= 4.5)
        }
    }

    @Test func slidingRequiresTheEndpointAndOnlineState() {
        var slider = ApprovalSlide()
        slider.move(distance: 99, travel: 100)
        #expect(slider.release(isOnline: true) == false)
        #expect(slider.progress == 0)
        slider.move(distance: 100, travel: 100)
        #expect(slider.release(isOnline: false) == false)
        slider.move(distance: 100, travel: 0)
        #expect(slider.release(isOnline: true) == false)
        slider.move(distance: 105, travel: 100)
        #expect(slider.release(isOnline: true) == true)
        #expect(slider.release(isOnline: true) == false)
        slider.reset()
        #expect(slider.phase == .ready)
    }

    @MainActor @Test func biometricFailuresAndConnectivityLossPreventSubmission() async throws {
        let bridge = ContractBridge()
        let high = ticket(.high, eligible: true)
        await #expect(throws: MobileFailure.denied) {
            try await ApprovalFlow.submit(high, choice: .allowOnce, completedSlide: false, through: bridge)
        }
        await bridge.setOnline(false)
        await #expect(throws: MobileFailure.offline) {
            try await ApprovalFlow.submit(high, choice: .allowOnce, completedSlide: true, through: bridge)
        }
        await bridge.setOnline(true)
        await bridge.setBiometricMode(.cancel)
        await #expect(throws: CancellationError.self) {
            try await ApprovalFlow.submit(high, choice: .allowOnce, completedSlide: true, through: bridge)
        }
        await bridge.setBiometricMode(.unavailable)
        await #expect(throws: MobileFailure.biometricUnavailable) {
            try await ApprovalFlow.submit(high, choice: .allowOnce, completedSlide: true, through: bridge)
        }
        await bridge.setBiometricMode(.disconnect)
        await #expect(throws: MobileFailure.offline) {
            try await ApprovalFlow.submit(high, choice: .allowOnce, completedSlide: true, through: bridge)
        }
        #expect(await bridge.decisions.isEmpty)
        await bridge.setOnline(true)
        await bridge.setBiometricMode(.pass)
        let receipt = try await ApprovalFlow.submit(high, choice: .allowOnce, completedSlide: true, through: bridge)
        #expect(receipt.alreadyResolved)
        #expect(await bridge.decisions == [.allowOnce])
    }

    @MainActor @Test func standingGrantDependsOnTicketEligibilityAndRisk() async throws {
        let bridge = ContractBridge()
        for risk in [ApprovalRisk.low, .medium, .high] {
            for flag in [false, true] {
                let entry = ticket(risk, eligible: flag)
                if risk == .high || !flag {
                    await #expect(throws: MobileFailure.denied) {
                        try await ApprovalFlow.submit(entry, choice: .allowWorkspace, completedSlide: false, through: bridge)
                    }
                } else {
                    _ = try await ApprovalFlow.submit(entry, choice: .allowWorkspace, completedSlide: false, through: bridge)
                }
            }
        }
        #expect(await bridge.decisions == [.allowWorkspace, .allowWorkspace])
    }

    @Test func currencyAndSubscriptionBucketsRemainIndependent() {
        let ledger = Ledger([
            .init(currency: "USD", amount: Decimal(string: "2.13")!),
            .init(currency: "CNY", amount: Decimal(string: "9.27")!),
            .init(currency: "USD", amount: Decimal(string: "1.20")!, isSubscriptionReference: true)
        ])
        #expect(ledger.actual.map(\.currency) == ["CNY", "USD"])
        #expect(ledger.actual.map(\.amount) == [Decimal(string: "9.27")!, Decimal(string: "2.13")!])
        #expect(ledger.subscription.map(\.displayedAmount) == ["$1.20"])
    }

    @MainActor @Test func lockedConversationPreviewsHandoffAndWaitsForAnotherThreadReceipt() async throws {
        let bridge = ContractBridge()
        let original = HostedID("studio", "conversation")
        let other = EngineOption(id: "acp", generation: "g1", label: "OpenCode", models: ["model-b"])
        let existing = EngineOption(id: "codex", generation: "g1", label: "Codex", models: ["model-a"])
        var state = MobileState()
        state.conversation.engineBindings[original] = .locked(existing)
        state.conversation.eligibleEngines[original] = [existing, other]
        await bridge.setSnapshot(state)
        let model = MobileModel(bridge: bridge)
        model.open(original)
        await model.refresh()
        model.draft = "保留这份草稿"
        model.selectEngine(other)
        #expect(model.engineBinding == .locked(existing))
        #expect(model.handoff == nil)
        model.selectModel("model-b")
        #expect(model.selectedModel == nil)
        model.selectModel("model-a")
        #expect(model.selectedModel == "model-a")
        try await model.previewHandoff(to: other)
        #expect(model.handoff?.target == other)
        #expect(model.thread == original)
        #expect(await model.commitHandoff())
        #expect(model.thread == HostedID("studio", "new-thread"))
        model.open(original)
        #expect(model.draft == "保留这份草稿")
        #expect(model.engineBinding == .locked(existing))
        #expect(throws: MobileFailure.invalidInput) {
            try ContextHandoffPack(source: original, sourceRevision: "a", target: other, targetRevision: "b",
                                   preview: String(repeating: "中", count: 2731), omitted: [], truncated: false)
        }
    }

    @MainActor @Test func alreadyResolvedArchivesOnlyTheHostedTicket() async {
        let bridge = ContractBridge()
        let original = ticket(.low, eligible: false)
        let onAnotherHost = ApprovalTicket(id: HostedID("other-host", original.id.value), parameterHash: original.parameterHash,
                                           risk: .low, eligibleForStandingGrant: false,
                                           expiresAt: original.expiresAt, summary: "另一台主机")
        var state = MobileState()
        state.approvals.pending = [original, onAnotherHost]
        await bridge.setSnapshot(state)
        let model = MobileModel(bridge: bridge)
        await model.refresh()
        await model.approve(original, choice: .allowOnce)
        #expect(model.state.approvals.pending.map(\.id) == [onAnotherHost.id])
        #expect(model.state.approvals.resolved.first?.id == original.id)
        #expect(model.state.approvals.resolved.first?.alreadyResolved == true)
    }

    @MainActor @Test func unreachableThreadRetryRestoresDraftAndMutationIdentity() async throws {
        let bridge = ContractBridge()
        let target = HostedID("studio", "thread")
        let engine = EngineOption(id: "codex", generation: "g1", label: "Codex", models: [], kind: .codex)
        var state = MobileState()
        state.conversation.engineBindings[target] = .empty(nil)
        state.conversation.eligibleEngines[target] = [engine]
        await bridge.setSnapshot(state)
        let suite = "mobile-retry-\(UUID())"
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let first = MobileModel(bridge: bridge, defaults: defaults)
        first.open(target)
        await first.refresh()
        first.selectEngine(engine)
        first.draft = "保留给这个线程"
        await bridge.setSendFailure(.draftOffline)
        await first.send()
        #expect(first.draft == "保留给这个线程")
        #expect(first.errorMessage == MobileFailure.draftOffline.localizedDescription)

        let restored = MobileModel(bridge: bridge, defaults: defaults)
        restored.open(target)
        await restored.refresh()
        await bridge.setSendFailure(nil)
        await restored.send()
        let sends = await bridge.sends
        #expect(sends.count == 2)
        #expect(sends.first?.target == target)
        #expect(sends.first?.mutation == sends.last?.mutation)
        #expect(sends.first?.engine == engine && sends.last?.engine == engine)
        #expect(restored.draft.isEmpty)
    }

    @MainActor @Test func newerApprovalRevisionRejectsTheOldCardWithoutSubmitting() async {
        let bridge = ContractBridge()
        var original = ticket(.low, eligible: false)
        original.approvalRevision = "old"
        var current = original
        current.approvalRevision = "new"
        var snapshot = MobileState()
        snapshot.approvals.pending = [current]
        await bridge.setSnapshot(snapshot)
        let model = MobileModel(bridge: bridge)
        await model.refresh()
        await model.approve(original, choice: .allowOnce)
        #expect(await bridge.decisions.isEmpty)
        #expect(model.state.approvals.pending.first?.approvalRevision == "new")
        #expect(model.errorMessage == MobileFailure.approvalStaleRevision.localizedDescription)
    }

    @Test func diffPreservesCodeThatLooksLikeAPathHeaderAndHandlesQuotedPaths() throws {
        let diff = DiffDocument("""
            diff --git "a/long path.swift" "b/long path.swift"
            --- "a/long path.swift"
            +++ "b/long path.swift"
            @@ -8,2 +8,3 @@
            --- old line
            +++ new line
             context
            +second
            diff --git a/new b/new
            --- /dev/null
            +++ b/new
            @@ -0,0 +1 @@
            +hello
            """)
        #expect(diff.files.map(\.path) == ["long path.swift", "new"])
        let file = try #require(diff.files.first)
        #expect(file.visibleLines.first?.text == "@@ -8,2 +8,3 @@")
        let change = try #require(file.pairedLines.first { $0.old?.kind == .deletion })
        #expect(change.old?.oldNumber == 8)
        #expect(change.new?.newNumber == 8)
        #expect(change.old?.text == "-- old line")
        #expect(change.new?.text == "++ new line")
        #expect(file.lines.last?.newNumber == 10)
        #expect(diff.files.last?.lines.last?.oldNumber == nil)
    }

    @Test func pushRedactionAndEnvelopeLimitsFailClosed() {
        let ciphertext = Data(repeating: 1, count: 30).base64EncodedString()
        let key = Data(repeating: 7, count: 32)
        let result = PushDecryption.preview(hostID: "studio", encoded: ciphertext, key: { _ in key }) { _, _ in
            .highRisk(hostID: "studio")
        }
        #expect(result == .highRisk(hostID: "studio"))
        #expect(result.body == "打开 Peer 查看风险详情并完成生物识别。")
        let untrusted = PushDecryption.preview(hostID: "studio", encoded: ciphertext, key: { _ in key }) { _, _ in
            .summary(hostID: "another-host", title: "未经核验", body: "来自错误宿主机")
        }
        #expect(untrusted == .safeFallback)
        let oversized = Data(repeating: 1, count: 2048).base64EncodedString()
        #expect(PushDecryption.preview(hostID: "studio", encoded: oversized, key: { _ in key }) { _, _ in
            Issue.record("Oversize envelope reached the decryptor")
            return .highRisk(hostID: "studio")
        } == .safeFallback)
    }

    @Test func unavailableSecureEnclaveHasNoSoftwareFallback() throws {
        // A non-existent key must never be created as a side effect of signing.
        let store: any HardwareKeyStore = SecureEnclaveKeyStore(keychain: Keychain(service: UUID().uuidString))
        #expect(throws: (any Error).self) { try store.signIdentity(Data([8])) }
    }

    private func ticket(_ risk: ApprovalRisk, eligible: Bool) -> ApprovalTicket {
        ApprovalTicket(id: HostedID("studio", "ticket"), parameterHash: Data(repeating: 0, count: 32),
                       risk: risk, eligibleForStandingGrant: eligible, expiresAt: Date().addingTimeInterval(60),
                       summary: "Write")
    }
}

private actor ContractBridge: PeerCoreBridge {
    enum BiometricMode { case pass, cancel, unavailable, disconnect }
    private var online = true
    private var state = MobileState()
    private var biometricMode = BiometricMode.pass
    private(set) var decisions: [ApprovalChoice] = []
    private(set) var sends: [(target: HostedID, mutation: UUID, engine: EngineOption?)] = []
    private var sendFailure: MobileFailure?

    func setSendFailure(_ failure: MobileFailure?) { sendFailure = failure }

    func setSnapshot(_ value: MobileState) { state = value }
    func setOnline(_ value: Bool) { online = value }
    func setBiometricMode(_ mode: BiometricMode) { biometricMode = mode }
    func snapshot() async throws -> MobileState { state }
    func isOnline(host: String) async -> Bool { online }
    func enqueue(target: HostedID, text: String, mutationID: UUID, engine: EngineOption?, model: String?) async throws {
        sends.append((target, mutationID, engine))
        if let sendFailure { throw sendFailure }
    }
    func withdraw(_ message: HostedID) async throws {}
    func reconcile(_ message: HostedID, dispatchID: String) async throws {}
    func approve(_ ticket: ApprovalTicket, choice: ApprovalChoice, useHardwareAttestation: Bool) async throws -> ApprovalResolution {
        if useHardwareAttestation {
            switch biometricMode {
            case .pass: break
            case .cancel: throw CancellationError()
            case .unavailable: throw MobileFailure.biometricUnavailable
            case .disconnect: throw MobileFailure.offline
            }
        }
        decisions.append(choice)
        return ApprovalResolution(id: ticket.id, resolvedBy: "desktop", at: Date(), alreadyResolved: true)
    }
    func stop(_ target: StopTarget, requestID: UUID) async throws -> StopState { .unknown(requestID) }
    func handoffPreview(source: HostedID, target: EngineOption) async throws -> ContextHandoffPack {
        try ContextHandoffPack(source: source, sourceRevision: "11", target: target, targetRevision: "17",
                               preview: "目标：修复漏洞", omitted: ["密钥"], truncated: false)
    }
    func commitHandoff(_ pack: ContextHandoffPack, operationID: UUID) async throws -> HostedID {
        HostedID(pack.source.host, "new-thread")
    }
    func beginPairing(_ uri: String) async throws -> PairingPreview { throw MobileFailure.featureUnavailable }
    func confirmPairing(_ pairingID: UUID, fingerprint: String) async throws { throw MobileFailure.featureUnavailable }
    func cancelPairing(_ pairingID: UUID) async {}
}
