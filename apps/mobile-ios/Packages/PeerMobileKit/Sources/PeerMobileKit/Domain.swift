import Foundation

public enum MobileFailure: Error, Equatable, LocalizedError {
    case invalidInput, offline, denied, featureUnavailable, biometricUnavailable, expired, stale, storage

    case conversationRuntimeLocked, approvalStaleRevision, biometricAttestationRequired, biometricAttestationReplayed
    case deviceRevoked, draftOffline, outcomeUnknown, handoffBlocked

    public var errorDescription: String? {
        switch self {
        case .invalidInput: "输入无效，请核对后重试。"
        case .offline: "宿主机离线，等待重新连接。"
        case .denied: "宿主机拒绝了请求，请核对当前状态。"
        case .featureUnavailable: "当前宿主机未提供此操作。"
        case .biometricUnavailable: "生物识别验签未完成。"
        case .expired: "请求已过期，请获取新的请求。"
        case .stale: "来源已变化，请重新查看。"
        case .storage: "无法读取或保存本机凭据。"
        case .conversationRuntimeLocked: "此对话已锁定引擎。要切换引擎，请选择「交接上下文…」。"
        case .approvalStaleRevision: "审批内容已更新，请刷新后重新核对。"
        case .biometricAttestationRequired: "缺少本次审批的生物识别凭证，请核对设备授权后重新验签。"
        case .biometricAttestationReplayed: "本次验签已使用，请重新核对审批并验签。"
        case .deviceRevoked: "此设备的授权已吊销，请重新扫码配对。"
        case .draftOffline: "宿主机暂不可达。草稿已保留，重连后点发送即可重试。"
        case .outcomeUnknown: "尚未收到宿主机回执，请核对工作现场后重试。"
        case .handoffBlocked: "宿主机暂未准入交接，请核对来源和目标引擎状态。"
        }
    }
}

public struct HostedID: Hashable, Codable, Sendable {
    public let host: String
    public let value: String

    public init(_ host: String, _ value: String) {
        self.host = host
        self.value = value
    }
}

public enum WorkStatus: Sendable { case running, needsAttention, idle }

public struct Projection: Identifiable, Sendable {
    public let id: HostedID
    public let title: String
    public let detail: String
    public var executor: String?
    public var status: WorkStatus?
    public var groupMembers: [HostedID] = []
    public var coat: BotAvatar.Coat?
    public var conversation: HostedID?

    public init(id: HostedID, title: String, detail: String) {
        self.id = id
        self.title = title
        self.detail = detail
    }
}

public struct ChatMessage: Identifiable, Sendable {
    public let id: HostedID
    public let target: HostedID
    public let isUser: Bool
    public let text: String

    public init(id: HostedID, target: HostedID, isUser: Bool, text: String) {
        self.id = id
        self.target = target
        self.isUser = isUser
        self.text = text
    }
}

public enum DeliveryStatus: Equatable, Sendable {
    case pending, unknown(dispatchID: String), acknowledged(attemptID: String), withdrawn
}

public struct OutboxEntry: Identifiable, Sendable {
    public let id: HostedID
    public let target: HostedID
    public let text: String?
    public let status: DeliveryStatus

    public init(id: HostedID, target: HostedID, text: String?, status: DeliveryStatus) {
        self.id = id
        self.target = target
        self.text = text
        self.status = status
    }
}

public enum ApprovalRisk: String, Sendable {
    case low = "低危", medium = "中危", high = "高危"
}

public enum ApprovalChoice: Equatable, Sendable { case allowOnce, allowWorkspace, deny }

public struct ApprovalTicket: Identifiable, Sendable {
    public let id: HostedID
    public let parameterHash: Data
    public let risk: ApprovalRisk
    public let eligibleForStandingGrant: Bool
    public let expiresAt: Date
    public let summary: String
    public var approvalRevision: String?
    public var command: String?
    public var scope: String?
    public var executor: String?

    public var allowsStandingGrant: Bool { risk != .high && eligibleForStandingGrant }

    public init(id: HostedID, parameterHash: Data, risk: ApprovalRisk,
                eligibleForStandingGrant: Bool, expiresAt: Date, summary: String, approvalRevision: String? = nil) {
        self.id = id
        self.parameterHash = parameterHash
        self.risk = risk
        self.eligibleForStandingGrant = eligibleForStandingGrant
        self.expiresAt = expiresAt
        self.summary = summary
        self.approvalRevision = approvalRevision
    }
}

public struct ApprovalResolution: Identifiable, Equatable, Sendable {
    public let id: HostedID
    public let resolvedBy: String
    public let at: Date
    public let alreadyResolved: Bool

    public init(id: HostedID, resolvedBy: String, at: Date, alreadyResolved: Bool) {
        self.id = id
        self.resolvedBy = resolvedBy
        self.at = at
        self.alreadyResolved = alreadyResolved
    }
}

public enum RemoteEngineKind: String, Codable, Sendable { case peer, codex, claudeCode, acp }

public struct EngineOption: Identifiable, Equatable, Codable, Sendable {
    public let id: String
    public let generation: String
    public let label: String
    public let models: [String]
    public let kind: RemoteEngineKind?

    public init(id: String, generation: String, label: String, models: [String], kind: RemoteEngineKind? = nil) {
        self.id = id
        self.generation = generation
        self.label = label
        self.models = models
        self.kind = kind
    }

    public func matchesIdentity(_ other: Self) -> Bool {
        id == other.id && generation == other.generation
    }
}

public enum ThreadEngine: Equatable, Sendable {
    case unavailable
    case empty(EngineOption?)
    case locked(EngineOption)
    case readOnly(EngineOption?)

    public mutating func select(_ engine: EngineOption) throws {
        guard case .empty = self else { throw MobileFailure.denied }
        self = .empty(engine)
    }

    public var engine: EngineOption? {
        switch self {
        case .unavailable: nil
        case let .empty(engine), let .readOnly(engine): engine
        case let .locked(engine): engine
        }
    }

    public var permitsHandoff: Bool {
        switch self {
        case .locked, .readOnly: true
        default: false
        }
    }
}

public struct ContextHandoffContent: Equatable, Sendable {
    public let version: UInt32
    public let sourceEngineID: String
    public let sourceEngineKind: RemoteEngineKind?
    public let sourceAttemptID: String?
    public let matterID: String?
    public let currentGoal: String
    public let decisions: [String]
    public let touchedFiles: [String]
    public let fileRevisions: [String: String]
    public let recentTurnsSummary: String
    public let openQuestions: [String]
    public let sourceLinks: [String]

    public init(version: UInt32, sourceEngineID: String, sourceEngineKind: RemoteEngineKind?,
                sourceAttemptID: String?, matterID: String?, currentGoal: String, decisions: [String],
                touchedFiles: [String], fileRevisions: [String: String], recentTurnsSummary: String,
                openQuestions: [String], sourceLinks: [String]) {
        self.version = version
        self.sourceEngineID = sourceEngineID
        self.sourceEngineKind = sourceEngineKind
        self.sourceAttemptID = sourceAttemptID
        self.matterID = matterID
        self.currentGoal = currentGoal
        self.decisions = decisions
        self.touchedFiles = touchedFiles
        self.fileRevisions = fileRevisions
        self.recentTurnsSummary = recentTurnsSummary
        self.openQuestions = openQuestions
        self.sourceLinks = sourceLinks
    }
}

public struct ContextHandoffPack: Equatable, Sendable {
    public static let byteLimit = 8192
    public let source: HostedID
    public let sourceRevision: String
    public let target: EngineOption
    public let targetRevision: String
    public let preview: String
    public let omitted: [String]
    public let truncated: Bool
    public let content: ContextHandoffContent?
    public let workspaceID: String?

    public init(source: HostedID, sourceRevision: String, target: EngineOption,
                targetRevision: String, preview: String, omitted: [String], truncated: Bool,
                content: ContextHandoffContent? = nil, workspaceID: String? = nil) throws {
        guard preview.utf8.count <= Self.byteLimit else { throw MobileFailure.invalidInput }
        self.source = source
        self.sourceRevision = sourceRevision
        self.target = target
        self.targetRevision = targetRevision
        self.preview = preview
        self.omitted = omitted
        self.truncated = truncated
        self.content = content
        self.workspaceID = workspaceID
    }
}

public struct StopTarget: Hashable, Sendable {
    public let host: String
    public let runID: String
    public let attemptID: String

    public init(host: String, runID: String, attemptID: String) {
        self.host = host
        self.runID = runID
        self.attemptID = attemptID
    }
}

public enum StopState: Equatable, Sendable {
    case idle, sending(UUID), requested(UUID), stopped(UUID), unknown(UUID), rejected
}

public enum HostLink: String, Sendable { case lan = "LAN 直连", direct = "Tailscale / 直连", relay = "Relay" }

public struct HostStatus: Identifiable, Sendable {
    public let id: String
    public let name: String
    public let deviceID: String?
    public var link: HostLink?
    public var latencyMS: Int?
    public var cpu: String?
    public var rss: String?
    public var processes: Int?
    public var lastSync: Date?
    public var eventSeq: UInt64?
    public var revoked = false
    public var diagnostic: String?

    public init(id: String, name: String, deviceID: String? = nil) {
        self.id = id
        self.name = name
        self.deviceID = deviceID
    }
}

public struct PairedDeviceStatus: Identifiable, Sendable {
    public let id: String
    public let name: String
    public let pairedAt: Date
    public let lastActiveAt: Date
    public let link: HostLink?
    public let activeConnections: UInt64

    public init(id: String, name: String, pairedAt: Date, lastActiveAt: Date, link: HostLink?, activeConnections: UInt64) {
        self.id = id
        self.name = name
        self.pairedAt = pairedAt
        self.lastActiveAt = lastActiveAt
        self.link = link
        self.activeConnections = activeConnections
    }
}

public struct LedgerEntry: Identifiable, Equatable, Sendable {
    public let currency: String
    public let amount: Decimal
    public let isSubscriptionReference: Bool
    public var id: String { "\(currency):\(isSubscriptionReference)" }
    public var displayedAmount: String {
        amount.formatted(.currency(code: currency).locale(Locale(identifier: "en_US")))
    }

    public init(currency: String, amount: Decimal, isSubscriptionReference: Bool = false) {
        self.currency = currency
        self.amount = amount
        self.isSubscriptionReference = isSubscriptionReference
    }
}

public struct Ledger: Sendable {
    public let actual: [LedgerEntry]
    public let subscription: [LedgerEntry]

    /// Input comes from separate authoritative Rust buckets. Keep the original precision and currency.
    public init(_ entries: [LedgerEntry] = []) {
        actual = entries.filter { !$0.isSubscriptionReference }.sorted { $0.currency < $1.currency }
        subscription = entries.filter(\.isSubscriptionReference).sorted { $0.currency < $1.currency }
    }
}

public struct PairingPreview: Identifiable, Sendable {
    public let id: UUID
    public let hostName: String
    public let fingerprint: String
    public let link: HostLink

    public init(id: UUID, hostName: String, fingerprint: String, link: HostLink) {
        self.id = id
        self.hostName = hostName
        self.fingerprint = fingerprint
        self.link = link
    }
}

public struct ColleaguesTabViewModel: Sendable {
    public var colleagues: [Projection] = []
    public var matters: [Projection] = []
    public init() {}
}

public struct ConversationTabViewModel: Sendable {
    public var threads: [Projection] = []
    public var messages: [ChatMessage] = []
    public var artifacts: [Projection] = []
    public var diffs: [Projection] = []
    public var routines: [Projection] = []
    public var outbox: [OutboxEntry] = []
    public var toolTraces: [HostedID: [Projection]] = [:]
    public var currentRuns: [HostedID: StopTarget] = [:]
    public var engineBindings: [HostedID: ThreadEngine] = [:]
    public var eligibleEngines: [HostedID: [EngineOption]] = [:]
    public var workspaces: [HostedID: String] = [:]
    public var handoffOrigins: [HostedID: HostedID] = [:]
    public var handoffDestinations: [HostedID: HostedID] = [:]
    public init() {}
}

public struct ApprovalsTabViewModel: Sendable {
    public var pending: [ApprovalTicket] = []
    public var questions: [Projection] = []
    public var resolved: [ApprovalResolution] = []
    public init() {}

    public mutating func archive(_ resolution: ApprovalResolution) {
        pending.removeAll { $0.id == resolution.id }
        resolved.removeAll { $0.id == resolution.id }
        resolved.insert(resolution, at: 0)
    }
}

public struct HostsAndEnginesTabViewModel: Sendable {
    public var hosts: [HostStatus] = []
    public var engines: [Projection] = []
    public var ledger = Ledger()
    public var hostLedgers: [String: Ledger] = [:]
    public init() {}
}

public struct MobileState: Sendable {
    public var colleagues = ColleaguesTabViewModel()
    public var conversation = ConversationTabViewModel()
    public var approvals = ApprovalsTabViewModel()
    public var hosts = HostsAndEnginesTabViewModel()
    public init() {}
}
