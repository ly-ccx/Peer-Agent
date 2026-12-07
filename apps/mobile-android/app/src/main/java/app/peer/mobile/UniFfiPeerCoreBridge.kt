package app.peer.mobile

import android.content.Context
import android.net.ConnectivityManager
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
import uniffi.peer_mobile_ffi.Endpoint
import uniffi.peer_mobile_ffi.EngineSelection as NativeEngineSelection
import uniffi.peer_mobile_ffi.HandoffTarget
import uniffi.peer_mobile_ffi.HostedProjection
import uniffi.peer_mobile_ffi.MessageInput
import uniffi.peer_mobile_ffi.MobileCoreHandle
import uniffi.peer_mobile_ffi.MobileException
import uniffi.peer_mobile_ffi.MobileSnapshot
import uniffi.peer_mobile_ffi.MutationStatus
import uniffi.peer_mobile_ffi.PairingExchange
import uniffi.peer_mobile_ffi.QueuedMessage
import uniffi.peer_mobile_ffi.RiskLevel
import uniffi.peer_mobile_ffi.PushPlatform
import uniffi.peer_mobile_ffi.RemoteOperationException
import uniffi.peer_mobile_ffi.StructuredProjection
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
    private val approvalReceipts = ConcurrentHashMap<HostedId, ClosedTicket>()
    @Volatile private var core: MobileCoreHandle? = null
    private val projection = MutableStateFlow(PeerSnapshot())
    override val state = projection.asStateFlow()

    private data class Pairing(
        val challenge: PairingChallenge, val exchange: PairingExchange, val socket: ULong, val hostId: String,
        val endpoint: Endpoint, val expiresAt: Long,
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
                    publish(update.snapshot, native.structuredSnapshot(null))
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
                        fingerprint = record.fingerprint, deviceId = grant.deviceId(), revoked = record.revoked,
                    )
                }
            }
        } catch (error: Throwable) {
            native.close()
            throw error
        }
        core = native
        projection.update { it.copy(hosts = restored, notice = if (stored.unreadable) Failure.Storage.text else null) }
        restored.filterNot { it.revoked }.forEach { observeHost(it.id) }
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
                    val pending = Pairing(challenge, candidate, connection, hostId, endpoint, offer.expiresAtMs().toLong())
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
                        val host = Host(hostId, challenge.host, pending.endpoint.channel(), null, challenge.fingerprint, grant.deviceId())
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
                    val result = reconnect(hostId)
                    if (result is Reply.Failed && result.reason == Failure.DeviceRevoked) break
                    delay(15_000)
                }
            }
        }
    }

    override suspend fun reconnect(hostId: String): Reply<Unit> = operation(hostId) {
        refresh.getOrPut(hostId) { Mutex() }.withLock {
            if (state.value.hosts.any { it.id == hostId && it.revoked }) throw BridgeFailure(Failure.DeviceRevoked)
            if (!networkAvailable()) throw MobileException.Offline()
            val native = handle()
            val endpoint = native.refreshConnection(hostId, wire)
            projection.update { state ->
                state.copy(
                    hosts = state.hosts.map { if (it.id == hostId) it.copy(channel = endpoint.channel()) else it },
                    authenticatedHosts = state.authenticatedHosts + hostId,
                )
            }
            native.snapshot(hostId).conversation.outbox.forEach { entry ->
                val status = entry.status as? MutationStatus.DispatchedUnknown ?: return@forEach
                try {
                    native.reconcileMessage(hostId, entry.clientMutationId, status.dispatchId)
                } catch (_: MobileException.Conflict) {
                    // A legacy dispatch without a host receipt stays visible for reconciliation.
                }
            }
        }
    }

    override suspend fun enqueue(message: SendMessage): Reply<PendingMessage> {
        val host = message.thread.hostId
        val result = remote(host) {
            require(message.text.isNotBlank())
            val thread = state.value.threads.firstOrNull { it.id == message.thread }
                ?: throw BridgeFailure(Failure.Invalid)
            val workspace = thread.workspaceId ?: throw BridgeFailure(Failure.Invalid)
            val selection = message.engine?.let { id ->
                if (id.hostId != host) throw BridgeFailure(Failure.Invalid)
                val engine = state.value.engines.firstOrNull { it.id == id } ?: thread.lock?.takeIf { it.id == id }
                val kind = engine?.family?.nativeKind() ?: throw BridgeFailure(Failure.Invalid)
                NativeEngineSelection(kind, id.id, message.model, null)
            }
            if (message.model != null && selection == null) throw BridgeFailure(Failure.Invalid)
            val attempt = handle().sendMessage(host, workspace, thread.id.id, message.clientMutationId, message.text, selection)
            PendingMessage(HostedId(host, message.clientMutationId), thread.id.id, message.text,
                withdrawable = false, acknowledgedAttemptId = attempt)
        }
        if (result is Reply.Failed && result.reason == Failure.ConversationRuntimeLocked) syncAfterReceipt(host)
        return if (result is Reply.Failed && result.reason == Failure.Offline) Reply.Failed(Failure.DraftOffline) else result
    }

    override suspend fun withdraw(message: HostedId): Reply<Unit> = operation {
        handle().withdrawMutation(message.hostId, message.id)
    }

    override suspend fun allow(ticket: Ticket, decision: Decision, gesture: ApprovalGesture?): Reply<ApprovalResult> {
        val host = ticket.id.hostId
        if (state.value.hosts.any { it.id == host && it.revoked }) return Reply.Failed(Failure.DeviceRevoked)
        val blocked = approvalPreflight(ticket, decision, gesture, connected(host), hardware.canUseBiometrics(), System.currentTimeMillis())
        if (blocked != null) return Reply.Failed(blocked)
        val result = remote(host) {
            val native = handle()
            val revision = ticket.approvalRevision ?: throw BridgeFailure(Failure.ApprovalStaleRevision)
            val current = native.structuredSnapshot(host).firstNotNullOfOrNull {
                (it.projection as? StructuredProjection.Approval)?.item?.takeIf { row ->
                    row.ticket.approvalTicketId == ticket.id.id && row.approvalRevision == revision
                }?.ticket
            } ?: throw BridgeFailure(Failure.ApprovalStaleRevision)
            if (current.riskLevel.risk() != ticket.risk || current.expiresAtMs.toLong() != ticket.expiresAt) {
                throw BridgeFailure(Failure.ApprovalStaleRevision)
            }
            val nativeDecision = when (decision) {
                Decision.Once -> ApprovalDecision.ALLOW_ONCE
                Decision.Workspace -> ApprovalDecision.ALLOW_WORKSPACE
                Decision.Deny -> ApprovalDecision.DENY
            }
            val needsSignature = current.riskLevel == RiskLevel.HIGH && decision == Decision.Once
            // Rust signs its bound nonce via the StrongBox/BiometricPrompt callback.
            val receipt = if (needsSignature) {
                hardware.attest { native.resolveApproval(host, ticket.id.id, revision, current.paramHash, nativeDecision, true) }
            } else {
                native.resolveApproval(host, ticket.id.id, revision, current.paramHash, nativeDecision, false)
            }
            val resolved = when (receipt) {
                is ApprovalReceipt.Resolved -> ApprovalResult(receipt.resolvedBy, false)
                is ApprovalReceipt.AlreadyResolved -> ApprovalResult(receipt.resolvedBy, true)
            }
            val closed = ClosedTicket(ticket.id, ticket.title, resolved.actor)
            approvalReceipts[ticket.id] = closed
            projection.update {
                it.copy(pending = it.pending.filterNot { row -> row.id == ticket.id },
                    completed = listOf(closed) + it.completed.filterNot { row -> row.id == ticket.id })
            }
            resolved
        }
        if (result is Reply.Failed && result.reason == Failure.ApprovalStaleRevision) syncAfterReceipt(host)
        return result
    }

    override suspend fun stop(thread: HostedId, run: ActiveRun, requestId: String): Reply<StopResult> = remote(thread.hostId) {
        when (val receipt = handle().stopRemoteRun(thread.hostId, requestId, run.runId, run.attemptId)) {
            is StopReceipt.Requested -> if (receipt.requestId == requestId) StopResult.Requested else StopResult.Unknown
            is StopReceipt.Stopped -> if (receipt.requestId == requestId) StopResult.Stopped else StopResult.Unknown
            is StopReceipt.Unknown -> StopResult.Unknown
        }
    }

    // The host's model catalog and interactive questions have no D3 operation.
    override suspend fun chooseModel(thread: HostedId, engine: HostedId, model: String): Reply<Unit> = Reply.Failed(Failure.Unavailable)
    override suspend fun answer(hostId: String, questionId: String, answer: String): Reply<Unit> = Reply.Failed(Failure.Unavailable)

    override suspend fun previewHandoff(thread: HostedId, engine: Engine): Reply<HandoffPack> = remote(thread.hostId) {
        val workspace = state.value.threads.firstOrNull { it.id == thread }?.workspaceId
            ?: throw BridgeFailure(Failure.Invalid)
        require(engine.id.hostId == thread.hostId)
        val target = HandoffTarget(workspace, thread.id, engine.id.id, null, null)
        handle().handoffPreview(thread.hostId, target).mobilePack(thread, workspace, engine)
    }

    override suspend fun commitHandoff(pack: HandoffPack): Reply<HostedId> = remote(pack.source.hostId) {
        val host = pack.source.hostId
        val sourceRevision = pack.sourceRevision ?: throw BridgeFailure(Failure.Invalid)
        val targetRevision = pack.targetRevision ?: throw BridgeFailure(Failure.Invalid)
        val receipt = handle().handoffCommit(host, pack.commitTarget(), sourceRevision, targetRevision, pack.id)
        val destination = receipt.destination(pack)
        syncAfterReceipt(host)
        destination
    }

    override suspend fun releaseIdle(hostId: String): Reply<Unit> = remote(hostId) {
        val receipt = handle().releaseRuntimePool(hostId, null).mobileReceipt()
        projection.update { state ->
            state.copy(hosts = state.hosts.map { if (it.id == hostId) it.copy(release = receipt) else it })
        }
        syncAfterReceipt(hostId)
    }

    override suspend fun listPairedDevices(hostId: String): Reply<List<PairedDeviceStatus>> = remote(hostId) {
        handle().listPairedDevices(hostId).map { it.mobileStatus() }
    }

    override suspend fun revoke(hostId: String, deviceId: String): Reply<Unit> = remote(hostId) {
        handle().revokePairedDevice(hostId, deviceId).requireDeviceRevoked(deviceId)
        if (state.value.hosts.any { it.id == hostId && it.deviceId == deviceId }) markRevoked(hostId)
    }

    override suspend fun subscribePush(subscription: PushSubscription): Reply<PushRoute> = remote(subscription.hostId) {
        val token = subscription.firebaseToken ?: throw BridgeFailure(Failure.Unavailable)
        handle().registerPushSubscription(subscription.hostId, PushPlatform.FCM, token)
        PushRoute(direct = null)
    }

    override suspend fun unsubscribePush(hostId: String): Reply<Boolean> = remote(hostId) {
        handle().unregisterPushSubscription(hostId)
    }

    private suspend fun syncAfterReceipt(hostId: String) {
        remote(hostId) { handle().syncStructured(hostId) }
    }

    private fun publish(snapshot: MobileSnapshot, structured: List<HostedProjection>) {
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
                    val cursor = snapshot.hostsEngines.hosts.firstOrNull { it.hostId == host.id }
                    host.copy(syncedAt = cursor?.lastSyncedAtMs?.toLong(), eventSeq = cursor?.lastSeenSeq)
                },
                colleagues = snapshot.colleagues.colleagues.map { row ->
                    Colleague(HostedId(row.hostId, row.id), row.title, row.detail, hosts[row.hostId]?.name.orEmpty())
                },
                threads = conversations,
                engines = snapshot.hostsEngines.runtimes.map { Engine(HostedId(it.hostId, it.id), it.title, it.detail) },
                pending = snapshot.approvals.pending.filterNot { HostedId(it.hostId, it.approvalTicketId) in approvalReceipts.keys }.map { row ->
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
                }.let { legacy -> (approvalReceipts.values + legacy).distinctBy { it.id } },
                ledgers = snapshot.hostsEngines.hostLedgers.associate { row ->
                    row.hostId to row.ledger.lines()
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
            ).withStructuredProjection(structured)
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

    private fun markRevoked(hostId: String) {
        projection.update { state ->
            state.copy(authenticatedHosts = state.authenticatedHosts - hostId,
                hosts = state.hosts.map {
                    if (it.id == hostId) it.copy(channel = null, latencyMs = null, revoked = true) else it
                },
                notice = Failure.DeviceRevoked.text)
        }
        try { credentials.markRevoked(hostId) }
        catch (_: Exception) { projection.update { it.copy(notice = Failure.DeviceRevoked.text + " · " + Failure.Storage.text) } }
    }

    private suspend fun <T> remote(hostId: String, block: suspend () -> T): Reply<T> = operation(hostId) {
        if (state.value.hosts.any { it.id == hostId && it.revoked }) throw BridgeFailure(Failure.DeviceRevoked)
        if (!connected(hostId)) throw MobileException.Offline()
        block()
    }

    private suspend fun <T> operation(hostId: String? = null, block: suspend () -> T): Reply<T> = try {
        Reply.Ok(withContext(Dispatchers.IO) { block() })
    } catch (_: TimeoutCancellationException) {
        Reply.Failed(Failure.Unknown)
    } catch (cancelled: CancellationException) {
        throw cancelled
    } catch (error: Exception) {
        val reason = when (error) {
            is BridgeFailure -> error.reason
            is RemoteOperationException -> error.mobileFailure()
            is HardwareUnavailable -> Failure.Hardware
            is BiometricCancelled -> Failure.Cancelled
            is MobileException.Offline -> Failure.Offline
            is MobileException.Revoked -> Failure.DeviceRevoked
            is MobileException.Authentication -> Failure.Authentication
            is MobileException.Conflict -> Failure.Denied
            is MobileException.Invalid, is MobileException.Expired, is MobileException.PairingUnavailable,
            is IllegalArgumentException -> Failure.Invalid
            else -> Failure.Storage
        }
        if (hostId != null) when (reason) {
            Failure.Offline -> markDisconnected(hostId)
            Failure.DeviceRevoked -> withContext(Dispatchers.IO) { markRevoked(hostId) }
            else -> Unit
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
    status is MutationStatus.PendingSend, dispatchId = (status as? MutationStatus.DispatchedUnknown)?.dispatchId,
)
