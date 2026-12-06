import Foundation
import PeerMobileBindings
import PeerMobileKit

extension MobileState {
    mutating func applyStructuredProjection(_ rows: [HostedProjection]) {
        var structuredTargets: Set<HostedID> = []
        var messages: [(UInt64, ChatMessage)] = []
        var enginesByHost: [String: [EngineOption]] = [:]

        for row in rows {
            let host = row.hostId
            switch row.projection {
            case let .bot(bot):
                let id = HostedID(host, bot.workspaceId)
                if let index = colleagues.colleagues.firstIndex(where: { $0.id == id }) {
                    colleagues.colleagues[index].conversation = bot.conversationId.map { HostedID(host, $0) }
                }
                conversation.workspaces[id] = bot.workspaceId
            case let .conversation(thread):
                let id = HostedID(host, thread.conversationId)
                structuredTargets.insert(id)
                structuredTargets.insert(HostedID(host, thread.workspaceId))
                conversation.workspaces[id] = thread.workspaceId
                let locked = thread.lockedRuntime.map {
                    EngineOption(id: $0.instanceId, generation: $0.manifestId, label: $0.kind.mobileLabel,
                                 models: [], kind: $0.kind.mobileKind)
                }
                conversation.engineBindings[id] = switch (thread.runtimeState, locked, thread.handoffDestinationId) {
                case ("empty", _, nil): .empty(nil)
                case let ("locked", engine?, nil): .locked(engine)
                case ("legacy_mixed_readonly", _, _), ("unavailable", .some, _), (_, _, .some): .readOnly(locked)
                default: .unavailable
                }
                if let origin = thread.lockedRuntime?.handoffOrigin {
                    conversation.handoffOrigins[id] = HostedID(host, origin.sourceConversationId)
                }
                if let destination = thread.handoffDestinationId {
                    conversation.handoffDestinations[id] = HostedID(host, destination)
                }
                if let run = thread.activeRunId, let turn = thread.activeTurnId {
                    conversation.currentRuns[id] = StopTarget(host: host, runID: run, attemptID: turn)
                }
            case let .message(conversationID, createdAt, message):
                messages.append((createdAt, ChatMessage(id: HostedID(host, message.messageId),
                                                        target: HostedID(host, conversationID),
                                                        isUser: message.author == "user", text: message.text)))
            case let .matter(matter):
                let id = HostedID(host, matter.matterId)
                if let index = colleagues.matters.firstIndex(where: { $0.id == id }) {
                    let detail = [matter.waitingReason ?? matter.status] + matter.externalLinks.map(\.title)
                    colleagues.matters[index] = PeerMobileKit.Projection(id: id, title: matter.title,
                                                                          detail: detail.joined(separator: " · "))
                }
            case let .approval(approval):
                let ticket = approval.ticket
                let id = HostedID(host, ticket.approvalTicketId)
                if let index = approvals.pending.firstIndex(where: { $0.id == id }) {
                    approvals.pending[index].approvalRevision = approval.approvalRevision
                    if approvals.pending[index].risk != .high { approvals.pending[index].scope = approval.workspaceId }
                }
            case let .usage(usage):
                hosts.hostLedgers[host] = usage.mobileLedger
            case let .runtime(runtime):
                let id = HostedID(host, runtime.instanceId)
                let label = runtime.kind?.mobileLabel ?? runtime.manifestId
                let detail = runtime.enabled
                    ? "运行中 \(runtime.busyProcesses) · 空闲 \(runtime.idleProcesses)" : "已停用"
                if let index = hosts.engines.firstIndex(where: { $0.id == id }) {
                    hosts.engines[index] = PeerMobileKit.Projection(id: id, title: label, detail: detail)
                }
                if runtime.enabled, let kind = runtime.kind {
                    enginesByHost[host, default: []].append(EngineOption(
                        id: runtime.instanceId, generation: runtime.manifestId, label: label, models: [], kind: kind.mobileKind
                    ))
                }
            }
        }
        conversation.messages.removeAll { structuredTargets.contains($0.target) }
        conversation.messages += messages.sorted {
            ($0.0, $0.1.id.value) < ($1.0, $1.1.id.value)
        }.map(\.1)
        for id in conversation.engineBindings.keys {
            conversation.eligibleEngines[id] = (enginesByHost[id.host] ?? []).sorted { $0.id < $1.id }
        }
    }
}

extension LedgerSnapshot {
    var mobileLedger: Ledger {
        Ledger(today.compactMap {
            guard let amount = Decimal(string: $0.amount, locale: Locale(identifier: "en_US_POSIX")) else { return nil }
            return PeerMobileKit.LedgerEntry(currency: $0.currency, amount: amount,
                                             isSubscriptionReference: $0.subscriptionEquivalent)
        })
    }
}

extension RuntimeKind {
    var mobileKind: RemoteEngineKind {
        switch self {
        case .peer: .peer
        case .codex: .codex
        case .claudeCode: .claudeCode
        case .acp: .acp
        }
    }

    var mobileLabel: String {
        switch self {
        case .peer: "Peer 内置引擎"
        case .codex: "Codex CLI"
        case .claudeCode: "Claude Code"
        case .acp: "ACP 引擎"
        }
    }
}

extension RemoteEngineKind {
    var ffiKind: RuntimeKind {
        switch self {
        case .peer: .peer
        case .codex: .codex
        case .claudeCode: .claudeCode
        case .acp: .acp
        }
    }
}

extension HandoffPreviewReceipt {
    func mobilePack(source: HostedID, workspace: String, target: EngineOption) throws -> ContextHandoffPack {
        guard settled, blockers.isEmpty, targetAdmission.admitted, let revision = targetAdmission.revision,
              let pack, let byteLength, byteLength <= ContextHandoffPack.byteLimit else {
            throw MobileFailure.handoffBlocked
        }
        let content = ContextHandoffContent(
            version: pack.packVersion, sourceEngineID: pack.sourceRuntimeInstanceId,
            sourceEngineKind: pack.sourceRuntimeKind?.mobileKind, sourceAttemptID: pack.sourceAttemptId,
            matterID: pack.matterId, currentGoal: pack.currentGoal, decisions: pack.decisions,
            touchedFiles: pack.touchedFiles, fileRevisions: pack.fileRevisions,
            recentTurnsSummary: pack.recentTurnsSummary, openQuestions: pack.openQuestions, sourceLinks: pack.sourceLinks
        )
        let preview = ([pack.currentGoal, pack.recentTurnsSummary] + pack.decisions + pack.touchedFiles
                       + pack.openQuestions + pack.sourceLinks).filter { !$0.isEmpty }.joined(separator: "\n")
        return try ContextHandoffPack(source: source, sourceRevision: sourceRevision, target: target,
                                      targetRevision: String(revision), preview: preview, omitted: blockers,
                                      truncated: truncated, content: content, workspaceID: workspace)
    }
}
