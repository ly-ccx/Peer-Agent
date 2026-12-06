import PeerMobileBindings
import CryptoKit
import SwiftUI
import UIKit
import XCTest
@testable import PeerMobileApp
@testable import PeerMobileKit

final class SimulatorTests: XCTestCase {
    func testLinkedRustDecryptorAuthenticatesAndRedactsHighRiskEnvelope() throws {
        let key = Data(repeating: 7, count: 32)
        let nonce = try ChaChaPoly.Nonce(data: Data(repeating: 3, count: 12))
        let plaintext = Data(#"{"kind":"highRiskApproval","hostId":"studio","ticketId":"ticket"}"#.utf8)
        let box = try ChaChaPoly.seal(plaintext, using: SymmetricKey(data: key), nonce: nonce,
                                     authenticating: Data("peer.push-envelope.v1".utf8))
        var envelope = Data([1]) + box.combined
        let authenticated = try decryptPushEnvelopeFfi(key: key, envelope: envelope)
        guard case let .highRiskApproval(host, ticket) = authenticated else {
            XCTFail("Expected the body-free Rust high-risk variant")
            return
        }
        XCTAssertEqual(host, "studio")
        XCTAssertEqual(ticket, "ticket")
        envelope[envelope.count - 1] ^= 1
        XCTAssertThrowsError(try decryptPushEnvelopeFfi(key: key, envelope: envelope))
        XCTAssertThrowsError(try parsePairingUri(uri: "peer://pair/invalid"))
    }

    @MainActor
    func testLinkedD3SendFailsOfflineWithoutCreatingALegacyOutboxEntry() async throws {
        let storage = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        try FileManager.default.createDirectory(at: storage, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: storage) }
        let keyStore = ForeignEnclaveKeys(SecureEnclaveKeyStore(keychain: Keychain(service: "test.peer.mobile.d3")))
        let core = try MobileCoreHandle.open(databasePath: storage.appending(path: "mirror.sqlite").path, keyStore: keyStore)
        XCTAssertTrue(try core.structuredSnapshot(hostId: nil).isEmpty)
        do {
            _ = try await core.sendMessage(hostId: "studio", workspaceId: "workspace", conversationId: "thread",
                                           clientMutationId: UUID().uuidString.lowercased(), text: "draft", engine: nil)
            XCTFail("An unpaired host cannot acknowledge a draft.")
        } catch RemoteOperationError.HostUnreachable {
            // The test bundle owns its own generated module. Catch the error at the call boundary.
        } catch {
            XCTFail("Expected HostUnreachable, got \(error)")
        }
        XCTAssertTrue(try core.snapshot(hostId: nil).conversation.outbox.isEmpty)
    }

    func testD3ErrorsAndHandoffRevisionMapFromGeneratedTypes() throws {
        XCTAssertEqual(RemoteOperationError.ConversationRuntimeLocked(instanceId: "codex").mobileFailure,
                       .conversationRuntimeLocked)
        XCTAssertEqual(RemoteOperationError.ApprovalStaleRevision.mobileFailure, .approvalStaleRevision)
        XCTAssertEqual(RemoteOperationError.BiometricAttestationRequired.mobileFailure, .biometricAttestationRequired)
        XCTAssertEqual(RemoteOperationError.DeviceRevoked.mobileFailure, .deviceRevoked)
        XCTAssertEqual(RemoteOperationError.HostUnreachable.mobileFailure, .offline)
        let content = RemoteContextHandoffPack(
            packVersion: 1, sourceRuntimeInstanceId: "codex", sourceRuntimeKind: .codex,
            sourceAttemptId: "attempt", matterId: nil, currentGoal: "目标", decisions: ["决定"],
            touchedFiles: ["App.swift"], fileRevisions: ["App.swift": "git-r2"], recentTurnsSummary: "最近对话",
            openQuestions: [], sourceLinks: ["original"]
        )
        let receipt = HandoffPreviewReceipt(
            version: 1, sourceRevision: "source-r3", settled: true, blockers: [], byteLength: 128,
            truncated: true, pack: content,
            targetAdmission: HandoffAdmission(admitted: true, revision: 42, code: nil, diagnostic: nil)
        )
        let source = HostedID("studio", "original")
        let target = EngineOption(id: "acp", generation: "manifest", label: "ACP", models: [], kind: .acp)
        let pack = try receipt.mobilePack(source: source, workspace: "workspace", target: target)
        XCTAssertEqual(pack.source, source)
        XCTAssertEqual(pack.workspaceID, "workspace")
        XCTAssertEqual(pack.sourceRevision, "source-r3")
        XCTAssertEqual(pack.targetRevision, "42")
        XCTAssertEqual(pack.content?.fileRevisions, ["App.swift": "git-r2"])
        XCTAssertTrue(pack.truncated)
    }

    @MainActor
    func testCapturePaperAndObsidianAtNativeScale() async throws {
        let fixture = MobileFixture()
        let model = MobileModel(bridge: fixture)
        await model.refresh()
        for colleague in model.state.colleagues.colleagues.prefix(3) { model.togglePin(colleague.id) }
        let themeCases: [(String, ColorScheme)] = [("paper", .light), ("obsidian", .dark)]
        for (theme, scheme) in themeCases {
            for (tab, name): (MobileModel.Tab, String) in [
                (.colleagues, "colleagues"), (.conversation, "conversation-stop"),
                (.approvals, "approvals"), (.hosts, "hosts-ledger")
            ] {
                model.tab = tab
                try capture(MobileShell(model: model) {}, theme: theme, scheme: scheme, name: name)
            }
            let high = try XCTUnwrap(model.state.approvals.pending.first { $0.risk == .high })
            try capture(ScrollView {
                ApprovalCard(ticket: high, model: model, initiallyExpanded: true)
                    .padding(FrostTheme.gutter)
            }, theme: theme, scheme: scheme, name: "high-risk-expanded")
            try capture(WorksiteSheet(model: model, host: MobileFixture.host,
                                      showArtifact: { _ in }, showDiff: { _ in }, close: {}),
                        theme: theme, scheme: scheme, name: "worksite")
            try await model.previewHandoff(to: MobileFixture.openCode)
            try capture(HandoffSheet(model: model) {}, theme: theme, scheme: scheme, name: "handoff")
            model.clearHandoff()
            try capture(NativeDiffViewer(title: "Diff", document: DiffDocument(MobileFixture.diff), comment: { _ in }, close: {}),
                        theme: theme, scheme: scheme, name: "diff-unified")
            try capture(NativeDiffViewer(title: "Diff", document: DiffDocument(MobileFixture.diff), comment: { _ in }, close: {}),
                        theme: theme, scheme: scheme, name: "diff-split", size: CGSize(width: 844, height: 390))
        }
    }

    @MainActor
    private func capture(_ view: some View, theme: String, scheme: ColorScheme, name: String,
                         size: CGSize = CGSize(width: 390, height: 760)) throws {
        let frost = scheme == .dark ? FrostTheme.obsidian : .paper
        let host = UIHostingController(rootView: view
            .foregroundStyle(frost.ink.color)
            .background(frost.sheet.color.ignoresSafeArea())
            .environment(\.colorScheme, scheme)
            .environment(\.dynamicTypeSize, .large))
        let window = UIWindow(frame: CGRect(origin: .zero, size: size))
        window.rootViewController = host
        window.isHidden = false
        defer { window.isHidden = true }
        host.overrideUserInterfaceStyle = scheme == .dark ? .dark : .light
        host.view.frame = window.bounds
        host.view.setNeedsLayout()
        host.view.layoutIfNeeded()
        let format = UIGraphicsImageRendererFormat()
        format.scale = 3
        format.opaque = true
        let image = UIGraphicsImageRenderer(size: size, format: format).image { renderer in
            host.view.layer.render(in: renderer.cgContext)
        }
        XCTAssertEqual(image.cgImage?.width, Int(size.width * 3))
        XCTAssertEqual(image.cgImage?.height, Int(size.height * 3))
        let png = try XCTUnwrap(image.pngData())
        XCTAssertGreaterThan(png.count, 10_000)
        let attachment = XCTAttachment(data: png, uniformTypeIdentifier: "public.png")
        attachment.name = "\(theme)-\(name).png"
        attachment.lifetime = .keepAlways
        add(attachment)
    }
}

private actor MobileFixture: PeerCoreBridge {
    static let host = "studio"
    static let thread = HostedID(host, "peer-dev")
    static let openCode = EngineOption(id: "opencode", generation: "1", label: "OpenCode (ACP)", models: ["model-a"])
    static let codex = EngineOption(id: "codex", generation: "2", label: "Codex CLI", models: ["gpt-6.2-sol"])
    static let diff = """
        diff --git a/remote_access_rpc/relay.rs b/remote_access_rpc/relay.rs
        --- a/remote_access_rpc/relay.rs
        +++ b/remote_access_rpc/relay.rs
        @@ -8,2 +8,3 @@
         fn revoke_routes() {
        -    self.routes.mark_stale(device_id);
        +    self.routes.revoke_and_close_now(device_id).await;
        +    audit::record_revocation(device_id, elapsed_ms);
        diff --git a/app/very-long-workspace-path/remote-access/another-extremely-long-file-name-for-narrow-width.swift b/app/very-long-workspace-path/remote-access/another-extremely-long-file-name-for-narrow-width.swift
        --- a/app/very-long-workspace-path/remote-access/another-extremely-long-file-name-for-narrow-width.swift
        +++ b/app/very-long-workspace-path/remote-access/another-extremely-long-file-name-for-narrow-width.swift
        @@ -18 +18 @@
        -let old = inactiveRoute
        +let new = activeRoute
        """

    func snapshot() async throws -> MobileState {
        var state = MobileState()
        let studio = Self.host
        let thread = Self.thread
        var peer = PeerMobileKit.Projection(id: HostedID(studio, "peer"), title: "Peer", detail: "ADR 155 配对测试已通过")
        peer.status = .idle
        peer.coat = .ragdoll
        var dev = PeerMobileKit.Projection(id: thread, title: "peer-dev", detail: "任务书 #14 待你拍板 · Codex CLI · 已锁定")
        dev.executor = "codex"
        dev.coat = .ginger
        dev.status = .needsAttention
        var ios = PeerMobileKit.Projection(id: HostedID("macbook", "ios-core"), title: "ios-core", detail: "正在运行 UniFFI 绑定检查 · OpenCode")
        ios.executor = "acp"
        ios.coat = .silver
        ios.status = .running
        var group = PeerMobileKit.Projection(id: HostedID(studio, "release-review"), title: "发版评审群（3）", detail: "Peer：ADR 155 配对测试已通过")
        group.groupMembers = [peer.id, dev.id, ios.id]
        group.status = .running
        state.colleagues.colleagues = [peer, dev, ios, group]
        state.colleagues.matters = [.init(id: HostedID(studio, "matter"), title: "远程访问", detail: "核验吊销与断线")]
        state.conversation.threads = [dev]
        state.conversation.messages = [
            .init(id: HostedID(studio, "1"), target: thread, isUser: true, text: "把远程吊销断线时延压到 50 ms 以内并补回归。"),
            .init(id: HostedID(studio, "2"), target: thread, isUser: false, text: "已完成中继路由即时吊销，实测断线 18.49 ms，旧令牌重连被拒。")
        ]
        state.conversation.toolTraces[thread] = [
            .init(id: HostedID(studio, "tool"), title: "集成测试", detail: "检查通过")
        ]
        state.conversation.diffs = [.init(id: HostedID(studio, "diff"), title: "remote_access_rpc/relay.rs", detail: Self.diff)]
        state.conversation.currentRuns[thread] = PeerMobileKit.StopTarget(host: studio, runID: "run", attemptID: "attempt")
        state.conversation.engineBindings[thread] = .locked(Self.codex)
        state.conversation.eligibleEngines[thread] = [Self.codex, Self.openCode]
        let expires = Date().addingTimeInterval(600)
        var edit = ApprovalTicket(id: HostedID(studio, "edit"), parameterHash: Data(repeating: 1, count: 32), risk: .medium,
                                  eligibleForStandingGrant: true, expiresAt: expires, summary: "写入文件 remote_access_rpc.rs")
        edit.command = "crates/peer-core-rpc/src/remote_access_rpc.rs"
        edit.executor = "Codex CLI"
        var high = ApprovalTicket(id: HostedID("macbook", "remove"), parameterHash: Data(repeating: 2, count: 32), risk: .high,
                                  eligibleForStandingGrant: false, expiresAt: expires, summary: "删除远程分支并清理历史 Worktree")
        high.command = "git push origin --delete feat/old-relay-experiment-with-an-extra-long-branch-name"
        high.scope = "远端 origin · 删除一个分支"
        high.executor = "Codex CLI"
        state.approvals.pending = [edit, high]
        var first = HostStatus(id: studio, name: "Mac Studio", deviceID: "iphone")
        first.link = .lan
        first.latencyMS = 14
        first.cpu = "13%"
        first.rss = "229 MB"
        first.processes = 2
        var second = HostStatus(id: "macbook", name: "MacBook Pro", deviceID: "iphone")
        second.link = .relay
        second.latencyMS = 82
        state.hosts.hosts = [first, second]
        state.hosts.engines = [
            .init(id: HostedID(studio, "peer-builtin"), title: "Peer 内置引擎", detail: "v0.1.0-rc.54"),
            .init(id: HostedID(studio, "codex"), title: "Codex CLI", detail: "v0.174.0 · 1 空闲"),
            .init(id: HostedID(studio, "opencode"), title: "OpenCode (ACP)", detail: "v2.4.5")
        ]
        let ledger = PeerMobileKit.Ledger([
            .init(currency: "USD", amount: Decimal(string: "2.13")!),
            .init(currency: "CNY", amount: Decimal(string: "9.27")!),
            .init(currency: "USD", amount: Decimal(string: "1.20")!, isSubscriptionReference: true)
        ])
        state.hosts.ledger = ledger
        state.hosts.hostLedgers[studio] = ledger
        return state
    }

    func isOnline(host: String) async -> Bool { true }
    func enqueue(target: HostedID, text: String, mutationID: UUID, engine: EngineOption?, model: String?) async throws {}
    func withdraw(_ message: HostedID) async throws {}
    func reconcile(_ message: HostedID, dispatchID: String) async throws {}
    func approve(_ ticket: ApprovalTicket, choice: ApprovalChoice, useHardwareAttestation: Bool) async throws -> ApprovalResolution {
        throw MobileFailure.featureUnavailable
    }
    func stop(_ target: PeerMobileKit.StopTarget, requestID: UUID) async throws -> StopState { .unknown(requestID) }
    func handoffPreview(source: HostedID, target: EngineOption) async throws -> ContextHandoffPack {
        try ContextHandoffPack(source: source, sourceRevision: "23", target: target, targetRevision: "29",
                               preview: "核验配对、吊销和重连。继续检查 relay.rs 的断线回执。",
                               omitted: ["凭据", "旧审批"], truncated: false)
    }
    func beginPairing(_ uri: String) async throws -> PairingPreview { throw MobileFailure.featureUnavailable }
    func confirmPairing(_ pairingID: UUID, fingerprint: String) async throws { throw MobileFailure.featureUnavailable }
    func cancelPairing(_ pairingID: UUID) async {}
}
