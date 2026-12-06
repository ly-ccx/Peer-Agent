package app.peer.mobile

import android.content.Context
import android.net.ConnectivityManager
import android.os.SystemClock
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicReference
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.TimeoutCancellationException
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeout
import uniffi.peer_mobile_ffi.ApprovalDecision
import uniffi.peer_mobile_ffi.ApprovalReceipt
import uniffi.peer_mobile_ffi.ApprovalSubmission
import uniffi.peer_mobile_ffi.Endpoint
import uniffi.peer_mobile_ffi.MessageInput
import uniffi.peer_mobile_ffi.MobileCoreHandle
import uniffi.peer_mobile_ffi.MobileException
import uniffi.peer_mobile_ffi.MobileSnapshot
import uniffi.peer_mobile_ffi.MutationStatus
import uniffi.peer_mobile_ffi.PairingExchange
import uniffi.peer_mobile_ffi.QueuedMessage
import uniffi.peer_mobile_ffi.RiskLevel
import uniffi.peer_mobile_ffi.StopReceipt
import uniffi.peer_mobile_ffi.parsePairingUri

internal class UniFfiPeerCoreBridge(
    context: Context,
    private val hardware: AndroidHardware,
    private val credentials: AndroidGrantStore,
    private val scope: CoroutineScope,
) : PeerCoreBridge {
    private val app = context.applicationContext
    private val connectivity = app.getSystemService(ConnectivityManager::class.java)
    private val wire = AndroidTransport(app)
    private val opening = Mutex()
    private val refresh = ConcurrentHashMap<String, Mutex>()
    private val observers = ConcurrentHashMap<String, Job>()
    private val pairing = AtomicReference<Pairing?>(null)
    @Volatile private var core: MobileCoreHandle? = null
    private val projection = MutableStateFlow(PeerSnapshot())
    override val state = projection.asStateFlow()

    private data class Pairing(
        val challenge: PairingChallenge, val exchange: PairingExchange, val socket: ULong, val hostId: String,
        val endpoint: Endpoint, val latency: Long, val expiresAt: Long,
    ) {
        fun close(wire: AndroidTransport) {
            wire.close(socket)
            exchange.close()
        }
    }

    fun activate() {
        scope.launch {
            try {
                val native = handle()
                var revision: ULong? = null
                while (isActive) {
                    val update = native.watchSnapshot(null, revision)
                    revision = update.revision
                    publish(update.snapshot)
                }
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (_: Exception) {
                projection.update { it.copy(notice = Failure.Storage.text) }
            }
        }
    }

    private suspend fun handle(): MobileCoreHandle = opening.withLock {
        core?.let { return@withLock it }
        val native = MobileCoreHandle.open(app.filesDir.resolve("peer-mobile.sqlite").path, hardware)
        val restored = mutableListOf<Host>()
        val stored = credentials.loadAll()
        try {
            stored.available.forEach { record ->
                record.grant.use { grant ->
                    native.registerGrant(grant)
                    restored += Host(
                        grant.hostId(), record.name, channel = null, latencyMs = null,
                        fingerprint = record.fingerprint, deviceId = grant.deviceId(),
                    )
                }
            }
        } catch (error: Throwable) {
            native.close()
            throw error
        }
        core = native
        projection.update { it.copy(hosts = restored, notice = if (stored.unreadable) Failure.Storage.text else null) }
        restored.forEach { observeHost(it.id) }
        native
    }

    override suspend fun startPairing(uri: String): Reply<PairingChallenge> = operation {
        require(uri.length <= 24000)
        hardware.requireIdentity()
        pairing.getAndSet(null)?.close(wire)
        parsePairingUri(uri).use { offer ->
            val hostId = offer.hostId()
            val native = handle()
            var failure: Exception = MobileException.Offline()
            for (endpoint in offer.candidateEndpoints().sortedBy { it.priority() }) {
                val started = SystemClock.elapsedRealtime()
                val relay = if (endpoint is Endpoint.Relay) offer.relayAccess() else null
                var socket: ULong? = null
                var exchange: PairingExchange? = null
                var retained = false
                try {
                    val connection = withTimeout(2_600) {
                        wire.dial(hostId, endpoint, relay).also { socket = it }
                    }
                    val candidate = native.beginPairing(offer, credentials.deviceId())
                    exchange = candidate
                    val fingerprint = withTimeout(3_000) {
                        wire.send(connection, candidate.helloFrame(endpoint is Endpoint.Relay))
                        candidate.receiveHostHello(wire.receive(connection))
                    }
                    check(fingerprint.matches(Regex("[0-9]{6}")))
                    val challenge = PairingChallenge(UUID.randomUUID().toString(), offer.hostDisplayName(), fingerprint)
                    val pending = Pairing(challenge, candidate, connection, hostId, endpoint, SystemClock.elapsedRealtime() - started, offer.expiresAtMs().toLong())
                    pairing.getAndSet(pending)?.close(wire)
                    retained = true
                    scope.launch {
                        delay((pending.expiresAt - System.currentTimeMillis()).coerceAtLeast(0))
                        if (pairing.compareAndSet(pending, null)) pending.close(wire)
                    }
                    return@operation challenge
                } catch (timeout: TimeoutCancellationException) {
                    failure = timeout
                } catch (cancelled: CancellationException) {
                    throw cancelled
                } catch (error: Exception) {
                    failure = error
                } finally {
                    relay?.close()
                    if (!retained) {
                        socket?.let(wire::close)
                        exchange?.close()
                    }
                }
            }
            throw failure
        }
    }

    override suspend fun confirmPairing(challenge: PairingChallenge): Reply<Host> = operation {
        val pending = pairing.get() ?: throw MobileException.PairingUnavailable()
        if (pending.challenge != challenge || !pairing.compareAndSet(pending, null)) throw MobileException.PairingUnavailable()
        try {
            val remaining = pending.expiresAt - System.currentTimeMillis()
            if (remaining <= 0) throw MobileException.Expired()
            wire.send(pending.socket, pending.exchange.confirmFingerprint(challenge.fingerprint))
            val receipt = withTimeout(remaining) { wire.receive(pending.socket) }
            pending.exchange.finish(receipt).use { grant ->
                check(grant.hostId() == pending.hostId)
                // Once a grant arrives the host may already have consumed the offer.
                withContext(NonCancellable) {
                    val hostId = grant.hostId()
                    val native = handle()
                    refresh.getOrPut(hostId) { Mutex() }.withLock {
                        credentials.save(hostId, challenge.host, challenge.fingerprint, grant.exportCredential())
                        if (state.value.hosts.any { it.id == hostId }) {
                            native.forgetGrant(hostId)
                            markDisconnected(hostId)
                        }
                        native.registerGrant(grant)
                        val host = Host(hostId, challenge.host, pending.endpoint.channel(), pending.latency, challenge.fingerprint, grant.deviceId())
                        projection.update { it.copy(hosts = it.hosts.filterNot { row -> row.id == host.id } + host) }
                        observeHost(hostId)
                        host
                    }
                }
            }
        } finally {
            pending.close(wire)
        }
    }

    override fun cancelPairing(id: String) {
        val pending = pairing.get() ?: return
        if (pending.challenge.id == id && pairing.compareAndSet(pending, null)) pending.close(wire)
    }

    private fun observeHost(hostId: String) {
        observers.compute(hostId) { _, existing ->
            existing?.takeIf { it.isActive } ?: scope.launch {
                while (isActive) {
                    reconnect(hostId)
                    delay(15_000)
                }
            }
        }
    }

    override suspend fun reconnect(hostId: String): Reply<Unit> = operation {
        refresh.getOrPut(hostId) { Mutex() }.withLock {
            val started = SystemClock.elapsedRealtime()
            try {
                if (!networkAvailable()) throw MobileException.Offline()
                val endpoint = handle().refreshConnection(hostId, wire)
                projection.update { state ->
                    state.copy(
                        hosts = state.hosts.map { if (it.id == hostId) it.copy(channel = endpoint.channel(), latencyMs = SystemClock.elapsedRealtime() - started) else it },
                        authenticatedHosts = state.authenticatedHosts + hostId,
                    )
                }
            } catch (error: Exception) {
                markDisconnected(hostId)
                throw error
            }
        }
    }

    override suspend fun enqueue(message: SendMessage): Reply<PendingMessage> {
        if (message.engine != null || message.model != null) return Reply.Failed(Failure.Unavailable)
        return operation {
            require(message.text.isNotBlank())
            require(state.value.threads.any { it.id == message.thread })
            val native = handle()
            val queued = native.enqueueMessage(message.thread.hostId, message.thread.id, MessageInput.Text(message.text), UUID.randomUUID().toString())
            if (connected(message.thread.hostId)) {
                scope.launch { reconnect(message.thread.hostId) }
            }
            queued.pending()
        }
    }

    override suspend fun withdraw(message: HostedId): Reply<Unit> = operation {
        handle().withdrawMutation(message.hostId, message.id)
    }

    override suspend fun allow(ticket: Ticket, decision: Decision, gesture: ApprovalGesture?): Reply<ApprovalResult> {
        val blocked = approvalPreflight(ticket, decision, gesture, connected(ticket.id.hostId), hardware.canUseBiometrics(), System.currentTimeMillis())
        if (blocked != null) return Reply.Failed(blocked)
        return operation {
            val native = handle()
            val current = native.snapshot(ticket.id.hostId).approvals.pending.firstOrNull { it.approvalTicketId == ticket.id.id }
                ?: throw MobileException.Conflict()
            if (current.riskLevel.risk() != ticket.risk || current.expiresAtMs.toLong() != ticket.expiresAt) throw MobileException.Conflict()
            val attestation = if (current.riskLevel == RiskLevel.HIGH && decision == Decision.Once) {
                hardware.attest { native.attestApproval(ticket.id.hostId, ticket.id.id) }
            } else null
            if (!connected(ticket.id.hostId)) throw MobileException.Offline()
            val submission = ApprovalSubmission(
                ticket.id.id, current.paramHash, when (decision) {
                    Decision.Once -> ApprovalDecision.ALLOW_ONCE
                    Decision.Workspace -> ApprovalDecision.ALLOW_WORKSPACE
                    Decision.Deny -> ApprovalDecision.DENY
                }, attestation,
            )
            when (val receipt = native.submitApproval(ticket.id.hostId, submission)) {
                is ApprovalReceipt.Resolved -> ApprovalResult(receipt.resolvedBy, false)
                is ApprovalReceipt.AlreadyResolved -> ApprovalResult(receipt.resolvedBy, true)
            }
        }
    }

    override suspend fun stop(thread: HostedId, run: ActiveRun): Reply<StopResult> {
        if (!connected(thread.hostId)) return Reply.Failed(Failure.Offline)
        return operation {
            val native = core ?: throw MobileException.Offline()
            when (withTimeout(500) { native.requestRemoteStop(thread.hostId, UUID.randomUUID().toString(), run.runId, run.attemptId) }) {
                is StopReceipt.Requested -> StopResult.Requested
                is StopReceipt.Stopped -> StopResult.Stopped
                is StopReceipt.Unknown -> StopResult.Unknown
            }
        }
    }

    // These are explicit host protocol seams. Current UniFFI has no corresponding RPC.
    override suspend fun chooseModel(thread: HostedId, engine: HostedId, model: String): Reply<Unit> = unavailable()
    override suspend fun previewHandoff(thread: HostedId, engine: Engine): Reply<HandoffPack> = unavailable()
    override suspend fun commitHandoff(pack: HandoffPack): Reply<HostedId> = unavailable()
    override suspend fun releaseIdle(hostId: String): Reply<Unit> = unavailable()
    override suspend fun revoke(hostId: String, deviceId: String): Reply<Unit> = unavailable()
    override suspend fun answer(hostId: String, questionId: String, answer: String): Reply<Unit> = unavailable()
    override suspend fun subscribePush(subscription: PushSubscription): Reply<PushRoute> = unavailable()

    private fun unavailable() = Reply.Failed(Failure.Unavailable)

    private fun publish(snapshot: MobileSnapshot) {
        projection.update { current ->
            val hosts = current.hosts.associateBy { it.id }
            val conversations = snapshot.conversation.conversations.map { row ->
                Thread(
                    HostedId(row.hostId, row.id), row.title, hosts[row.hostId]?.name.orEmpty(),
                    engineStateKnown = false,
                    messages = snapshot.conversation.messages.filter { it.hostId == row.hostId && it.botId == row.id }
                        .map { Message(it.messageId, it.author, it.text, it.author == "user") },
                )
            }
            current.copy(
                hosts = current.hosts.map { host ->
                    host.copy(syncedAt = snapshot.hostsEngines.hosts.firstOrNull { it.hostId == host.id }?.lastSyncedAtMs?.toLong())
                },
                colleagues = snapshot.colleagues.colleagues.map { row ->
                    Colleague(HostedId(row.hostId, row.id), row.title, row.detail, hosts[row.hostId]?.name.orEmpty())
                },
                threads = conversations,
                engines = snapshot.hostsEngines.runtimes.map { Engine(HostedId(it.hostId, it.id), it.title, it.detail) },
                pending = snapshot.approvals.pending.map { row ->
                    val risk = row.riskLevel.risk()
                    Ticket(
                        HostedId(row.hostId, row.approvalTicketId), risk,
                        if (risk == Risk.High) "高危审批" else row.summary,
                        hosts[row.hostId]?.name.orEmpty(), "", null, row.eligibleForStandingGrant, row.expiresAtMs.toLong(),
                    )
                },
                completed = snapshot.approvals.resolved.map { row ->
                    val actor = when (val receipt = row.receipt) {
                        is ApprovalReceipt.Resolved -> receipt.resolvedBy
                        is ApprovalReceipt.AlreadyResolved -> receipt.resolvedBy
                    }
                    ClosedTicket(HostedId(row.hostId, row.approvalTicketId), "审批 · ${row.approvalTicketId}", actor)
                },
                ledgers = snapshot.hostsEngines.hostLedgers.associate { row ->
                    row.hostId to row.ledger.today.map { LedgerLine(it.currency, it.amount.toBigDecimal(), it.subscriptionEquivalent) }
                },
                hostWork = (snapshot.colleagues.matters + snapshot.conversation.artifacts).groupBy(
                    { it.hostId }, { WorkItem(it.id, it.title, it.detail) },
                ),
                hostDiffs = snapshot.conversation.diffs.groupBy(
                    { it.hostId }, { DiffArtifact(it.id, it.title, it.detail) },
                ),
                outbox = snapshot.conversation.outbox.filter {
                    it.status is MutationStatus.PendingSend || it.status is MutationStatus.DispatchedUnknown
                }.map { it.pending() },
            )
        }
    }

    private fun networkAvailable() = connectivity.activeNetwork != null
    private fun connected(hostId: String) = networkAvailable() && hostId in state.value.authenticatedHosts
    private fun markDisconnected(hostId: String) {
        projection.update { state ->
            state.copy(
                authenticatedHosts = state.authenticatedHosts - hostId,
                hosts = state.hosts.map { if (it.id == hostId) it.copy(channel = null, latencyMs = null) else it },
            )
        }
    }

    private suspend fun <T> operation(block: suspend () -> T): Reply<T> = try {
        Reply.Ok(withContext(Dispatchers.IO) { block() })
    } catch (_: TimeoutCancellationException) {
        Reply.Failed(Failure.Unknown)
    } catch (cancelled: CancellationException) {
        throw cancelled
    } catch (error: Exception) {
        val reason = when (error) {
            is HardwareUnavailable -> Failure.Hardware
            is BiometricCancelled -> Failure.Cancelled
            is MobileException.Offline -> Failure.Offline
            is MobileException.Authentication, is MobileException.Revoked -> Failure.Authentication
            is MobileException.Conflict -> Failure.Denied
            is MobileException.Invalid, is MobileException.Expired, is MobileException.PairingUnavailable,
            is IllegalArgumentException -> Failure.Invalid
            else -> Failure.Storage
        }
        Reply.Failed(reason)
    }
}

private fun Endpoint.priority() = when (this) {
    is Endpoint.LanMdns -> 0
    is Endpoint.DirectTls -> 1
    is Endpoint.Relay -> 2
}

private fun Endpoint.channel() = when (this) {
    is Endpoint.LanMdns -> Channel.Lan
    is Endpoint.DirectTls -> Channel.Direct
    is Endpoint.Relay -> Channel.Relay
}

private fun RiskLevel.risk() = when (this) {
    RiskLevel.LOW -> Risk.Low
    RiskLevel.MEDIUM -> Risk.Medium
    RiskLevel.HIGH -> Risk.High
}

private fun QueuedMessage.pending() = PendingMessage(
    HostedId(hostId, clientMutationId), targetId, (input as? MessageInput.Text)?.text ?: "语音消息",
    status is MutationStatus.PendingSend,
)
