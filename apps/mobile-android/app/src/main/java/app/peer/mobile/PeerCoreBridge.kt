package app.peer.mobile

import java.math.BigDecimal
import kotlinx.coroutines.flow.StateFlow

data class HostedId(val hostId: String, val id: String)
enum class Channel(val label: String) { Lan("LAN 直连"), Direct("Tailscale / TLS"), Relay("Relay") }
enum class Executor(val label: String) { Peer("Peer 内置引擎"), Codex("Codex CLI"), OpenCode("OpenCode (ACP)"), Other("外部引擎") }
enum class Coat { Pearl, Ginger, Mint, Slate, Cream, Smoke, Calico, Tuxedo }
enum class Accessory { None, Glasses, Cap, Bow, Bandana }
data class Cat(val coat: Coat, val accessory: Accessory = Accessory.None, val executor: Executor = Executor.Peer)
data class Colleague(
    val id: HostedId, val name: String, val detail: String, val host: String,
    val updated: String = "", val pinned: Boolean = false, val needsAttention: Boolean = false,
    val cats: List<Cat> = listOf(Cat(Coat.Pearl)), val conversation: HostedId? = null,
)
data class Host(
    val id: String, val name: String, val channel: Channel?, val latencyMs: Long?,
    val fingerprint: String? = null, val deviceId: String? = null, val cpu: String? = null,
    val rss: String? = null, val managed: Int? = null, val syncedAt: Long? = null,
    val eventSeq: ULong? = null, val revoked: Boolean = false, val release: RuntimeRelease? = null,
)
enum class RuntimeFamily { Peer, Codex, ClaudeCode, Acp }
data class Engine(
    val id: HostedId, val label: String, val status: String, val models: List<String> = emptyList(),
    val available: Boolean? = null, val family: RuntimeFamily? = null,
    val manifestId: String? = null, val busyProcesses: ULong? = null, val idleProcesses: ULong? = null,
)
data class Message(val id: String, val author: String, val body: String, val fromUser: Boolean, val streaming: Boolean = false)
data class DiffArtifact(val id: String, val title: String, val patch: String)
data class Question(val id: HostedId, val title: String, val detail: String)
data class WorkItem(val id: String, val title: String, val detail: String)
data class ActiveRun(val runId: String, val attemptId: String, val label: String)
data class Thread(
    val id: HostedId, val title: String, val host: String, val lock: Engine? = null, val model: String? = null,
    val messages: List<Message> = emptyList(), val tools: List<WorkItem> = emptyList(),
    val work: List<WorkItem> = emptyList(), val diffs: List<DiffArtifact> = emptyList(), val run: ActiveRun? = null,
    val engineStateKnown: Boolean = true, val readOnly: Boolean = false,
    val workspaceId: String? = null, val handoffOrigin: HostedId? = null, val handoffDestination: HostedId? = null,
)
enum class Risk(val label: String) { Low("低危"), Medium("中危"), High("高危") }
enum class Decision { Once, Workspace, Deny }
data class Ticket(
    val id: HostedId, val risk: Risk, val title: String, val source: String, val engine: String,
    val detail: String?, val allowWorkspace: Boolean, val expiresAt: Long,
    val approvalRevision: String? = null,
)
data class ClosedTicket(val id: HostedId, val title: String, val actor: String)
data class LedgerLine(val currency: String, val amount: BigDecimal, val subscription: Boolean = false)
data class LedgerAmounts(val actual: Map<String, BigDecimal>, val subscription: Map<String, BigDecimal>)
fun ledgerAmounts(lines: List<LedgerLine>): LedgerAmounts {
    val (subscriptions, actual) = lines.partition { it.subscription }
    fun group(entries: List<LedgerLine>) = entries.groupBy { it.currency }
        .mapValues { (_, values) -> values.fold(BigDecimal.ZERO) { total, entry -> total + entry.amount } }
    return LedgerAmounts(group(actual), group(subscriptions))
}

data class PeerSnapshot(
    val colleagues: List<Colleague> = emptyList(), val hosts: List<Host> = emptyList(),
    val engines: List<Engine> = emptyList(), val threads: List<Thread> = emptyList(),
    val pending: List<Ticket> = emptyList(), val questions: List<Question> = emptyList(),
    val completed: List<ClosedTicket> = emptyList(), val ledgers: Map<String, List<LedgerLine>> = emptyMap(),
    val hostWork: Map<String, List<WorkItem>> = emptyMap(), val hostDiffs: Map<String, List<DiffArtifact>> = emptyMap(),
    val outbox: List<PendingMessage> = emptyList(), val authenticatedHosts: Set<String> = emptySet(),
    val notice: String? = null,
)
data class PendingMessage(
    val id: HostedId, val targetId: String, val text: String, val withdrawable: Boolean,
    val dispatchId: String? = null, val acknowledgedAttemptId: String? = null,
)
data class PairingChallenge(val id: String, val host: String, val fingerprint: String)

data class HandoffContent(
    val version: UInt, val sourceEngineId: String, val sourceEngineFamily: RuntimeFamily?,
    val sourceAttemptId: String?, val matterId: String?, val currentGoal: String,
    val decisions: List<String>, val touchedFiles: List<String>, val fileRevisions: Map<String, String>,
    val recentTurnsSummary: String, val openQuestions: List<String>, val sourceLinks: List<String>,
)

data class HandoffPack(
    val id: String, val source: HostedId, val destination: Engine, val utf8: String,
    val workspaceId: String? = null, val sourceRevision: String? = null, val targetRevision: ULong? = null,
    val content: HandoffContent? = null, val truncated: Boolean = false,
) {
    init {
        require(source.hostId == destination.id.hostId)
        require(utf8.toByteArray(Charsets.UTF_8).size <= MAX_BYTES)
    }
    companion object { const val MAX_BYTES = 8 * 1024 }
}
fun engineChoices(thread: Thread?, available: List<Engine>): List<Engine> =
    if (thread == null) available else available.filter { it.id.hostId == thread.id.hostId && it.available != false }

sealed interface EngineSelection {
    data class Choose(val engine: Engine) : EngineSelection
    data class Models(val engine: Engine) : EngineSelection
    data class Handoff(val engine: Engine) : EngineSelection
}
fun selectEngine(thread: Thread, engine: Engine): EngineSelection? {
    if (!thread.engineStateKnown || thread.id.hostId != engine.id.hostId) return null
    val lock = thread.lock ?: return if (thread.readOnly) EngineSelection.Handoff(engine) else EngineSelection.Choose(engine)
    return if (engine.id == lock.id) EngineSelection.Models(engine) else EngineSelection.Handoff(engine)
}

enum class Failure(val text: String) {
    Offline("宿主机离线，请重连后再试"),
    Unavailable("当前宿主机尚未开放此操作"),
    Invalid("请求已失效，请刷新后再试"),
    Authentication("设备身份或验证未通过"),
    Hardware("此设备的 StrongBox 或强生物识别不可用"),
    Cancelled("已取消"),
    NotificationPermission("请允许系统通知，再开启 Peer 通知"),
    Denied("宿主机拒绝了请求"),
    Unknown("尚无宿主机回执，请核对工作现场"),
    Storage("设备安全存储不可用"),
    ConversationRuntimeLocked("此对话已锁定引擎。要切换引擎，请选择「交接上下文…」"),
    ApprovalStaleRevision("审批内容已更新，请刷新后重新核对"),
    BiometricAttestationRequired("缺少本次审批的生物识别凭证，请核对设备授权后重新验签"),
    BiometricAttestationReplayed("本次验签已使用，请重新核对审批并验签"),
    DeviceRevoked("此设备的授权已吊销，请重新扫码配对"),
    DraftOffline("宿主机暂不可达。草稿已保留，重连后点发送即可重试"),
    HandoffBlocked("宿主机暂未准入交接，请核对来源和目标引擎状态"),
}
sealed interface Reply<out T> {
    data class Ok<T>(val value: T) : Reply<T>
    data class Failed(val reason: Failure) : Reply<Nothing>
}

data class ApprovalResult(val actor: String, val alreadyResolved: Boolean)
enum class StopResult { Requested, Stopped, Unknown }
data class SendMessage(
    val thread: HostedId, val text: String, val engine: HostedId?, val model: String?,
    val clientMutationId: String = java.util.UUID.randomUUID().toString(),
)
data class PairedDeviceStatus(
    val id: String, val name: String, val pairedAt: Long, val lastActiveAt: Long,
    val channel: Channel?, val activeConnections: ULong,
)
data class RuntimeRelease(val released: ULong, val skippedBusy: ULong)
data class PushSubscription(val hostId: String, val firebaseToken: String?) {
    override fun toString(): String = "PushSubscription"
}
data class DirectPushRoute(val endpoint: String, val credential: String) {
    override fun toString(): String = "DirectPushRoute"
}
data class PushRoute(val direct: DirectPushRoute?)

interface PeerCoreBridge {
    val state: StateFlow<PeerSnapshot>
    suspend fun startPairing(uri: String): Reply<PairingChallenge>
    suspend fun confirmPairing(challenge: PairingChallenge): Reply<Host>
    fun cancelPairing(id: String)
    suspend fun reconnect(hostId: String): Reply<Unit>
    suspend fun enqueue(message: SendMessage): Reply<PendingMessage>
    suspend fun withdraw(message: HostedId): Reply<Unit>
    suspend fun allow(ticket: Ticket, decision: Decision, gesture: ApprovalGesture?): Reply<ApprovalResult>
    suspend fun stop(thread: HostedId, run: ActiveRun, requestId: String): Reply<StopResult>
    suspend fun chooseModel(thread: HostedId, engine: HostedId, model: String): Reply<Unit>
    suspend fun previewHandoff(thread: HostedId, engine: Engine): Reply<HandoffPack>
    suspend fun commitHandoff(pack: HandoffPack): Reply<HostedId>
    suspend fun releaseIdle(hostId: String): Reply<Unit>
    suspend fun revoke(hostId: String, deviceId: String): Reply<Unit>
    suspend fun answer(hostId: String, questionId: String, answer: String): Reply<Unit>
    suspend fun subscribePush(subscription: PushSubscription): Reply<PushRoute>
    suspend fun unsubscribePush(hostId: String): Reply<Boolean> = Reply.Failed(Failure.Unavailable)
    suspend fun listPairedDevices(hostId: String): Reply<List<PairedDeviceStatus>> = Reply.Failed(Failure.Unavailable)
}

// A one-use UI intent is bound to the ticket. Rust still requires its signed attestation.
class ApprovalGesture private constructor(private val ticket: HostedId) {
    private val used = java.util.concurrent.atomic.AtomicBoolean()
    fun consume(forTicket: HostedId): Boolean = ticket == forTicket && used.compareAndSet(false, true)
    companion object {
        fun released(ticket: HostedId, distance: Float, end: Float): ApprovalGesture? =
            if (distance.isFinite() && end.isFinite() && end > 0 && distance >= end) ApprovalGesture(ticket) else null
    }
}

fun approvalPreflight(
    ticket: Ticket, decision: Decision, gesture: ApprovalGesture?, connected: Boolean,
    hardwareReady: Boolean, now: Long,
): Failure? {
    if (!connected) return Failure.Offline
    if (ticket.expiresAt <= now) return Failure.Invalid
    if (decision == Decision.Workspace && (!ticket.allowWorkspace || ticket.risk == Risk.High)) return Failure.Denied
    if (ticket.risk != Risk.High || decision == Decision.Deny) return null
    if (gesture?.consume(ticket.id) != true) return Failure.Denied
    return if (hardwareReady) null else Failure.Hardware
}
