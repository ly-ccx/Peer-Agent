package app.peer.mobile

import java.util.UUID
import uniffi.peer_mobile_ffi.DeviceChannel
import uniffi.peer_mobile_ffi.HandoffCommitReceipt
import uniffi.peer_mobile_ffi.HandoffPreviewReceipt
import uniffi.peer_mobile_ffi.HandoffTarget
import uniffi.peer_mobile_ffi.HostedProjection
import uniffi.peer_mobile_ffi.LedgerSnapshot
import uniffi.peer_mobile_ffi.PairedDevice
import uniffi.peer_mobile_ffi.ReleaseRuntimeReceipt
import uniffi.peer_mobile_ffi.RemoteOperationException
import uniffi.peer_mobile_ffi.RevocationReceipt
import uniffi.peer_mobile_ffi.RuntimeKind
import uniffi.peer_mobile_ffi.StructuredProjection

internal fun PeerSnapshot.withStructuredProjection(rows: List<HostedProjection>): PeerSnapshot {
    val scoped = rows.groupBy { it.hostId }
    val threadsById = rows.mapNotNull { (host, projection) ->
        (projection as? StructuredProjection.Conversation)?.item?.let { HostedId(host, it.conversationId) to it }
    }.toMap()
    val messages = rows.mapNotNull { (host, projection) ->
        (projection as? StructuredProjection.Message)?.let { HostedId(host, it.conversationId) to it }
    }.groupBy({ it.first }, { it.second })
    val approvals = rows.mapNotNull { (host, projection) ->
        (projection as? StructuredProjection.Approval)?.item?.let { HostedId(host, it.ticket.approvalTicketId) to it }
    }.toMap()
    val bots = rows.mapNotNull { (host, projection) ->
        (projection as? StructuredProjection.Bot)?.item?.let { HostedId(host, it.workspaceId) to it }
    }.toMap()
    val runtime = rows.mapNotNull { (host, projection) ->
        (projection as? StructuredProjection.Runtime)?.item?.let { HostedId(host, it.instanceId) to it }
    }.toMap()
    val matters = rows.mapNotNull { (host, projection) ->
        (projection as? StructuredProjection.Matter)?.item?.let { HostedId(host, it.matterId) to it }
    }.toMap()
    val usage = rows.mapNotNull { (host, projection) ->
        (projection as? StructuredProjection.Usage)?.item?.let { host to it.lines() }
    }.toMap()

    return copy(
        colleagues = colleagues.map { bot ->
            val item = bots[bot.id] ?: return@map bot
            bot.copy(conversation = item.conversationId?.let { HostedId(bot.id.hostId, it) })
        },
        threads = threads.map { thread ->
            val row = threadsById[thread.id] ?: return@map thread
            val host = thread.id.hostId
            val lock = row.lockedRuntime?.let {
                Engine(HostedId(host, it.instanceId), it.kind.label(), row.runtimeState,
                    family = it.kind.family(), manifestId = it.manifestId)
            }
            val run = row.activeRunId?.let { runId -> row.activeTurnId?.let { ActiveRun(runId, it, "正在运行") } }
            thread.copy(
                lock = lock,
                engineStateKnown = row.runtimeState == "empty" || row.runtimeState == "legacy_mixed_readonly" || lock != null,
                readOnly = row.handoffDestinationId != null || row.runtimeState == "legacy_mixed_readonly" || row.runtimeState == "unavailable",
                workspaceId = row.workspaceId, run = run,
                handoffOrigin = row.lockedRuntime?.handoffOrigin?.let { HostedId(host, it.sourceConversationId) },
                handoffDestination = row.handoffDestinationId?.let { HostedId(host, it) },
                messages = messages[thread.id].orEmpty().sortedWith(compareBy({ it.createdAtMs }, { it.item.messageId }))
                    .map { (_, _, item) -> Message(item.messageId, item.author, item.text, item.author == "user") },
            )
        },
        engines = engines.map { engine ->
            val row = runtime[engine.id] ?: return@map engine
            engine.copy(
                label = row.kind?.label() ?: row.manifestId,
                status = if (row.enabled) "运行中 ${row.busyProcesses} · 空闲 ${row.idleProcesses}" else "已停用",
                available = row.enabled && row.kind != null, family = row.kind?.family(),
                manifestId = row.manifestId, busyProcesses = row.busyProcesses, idleProcesses = row.idleProcesses,
            )
        },
        pending = pending.map { ticket -> ticket.copy(approvalRevision = approvals[ticket.id]?.approvalRevision) },
        ledgers = ledgers + usage,
        hostWork = hostWork.mapValues { (host, items) ->
            if (host !in scoped) items else items.map { item ->
                val matter = matters[HostedId(host, item.id)] ?: return@map item
                WorkItem(item.id, matter.title,
                    (listOf(matter.waitingReason ?: matter.status) + matter.externalLinks.map { it.title }).joinToString(" · "))
            }
        },
    )
}

internal fun LedgerSnapshot.lines() = today.map { LedgerLine(it.currency, it.amount.toBigDecimal(), it.subscriptionEquivalent) }

internal fun RuntimeKind.family() = when (this) {
    RuntimeKind.PEER -> RuntimeFamily.Peer
    RuntimeKind.CODEX -> RuntimeFamily.Codex
    RuntimeKind.CLAUDE_CODE -> RuntimeFamily.ClaudeCode
    RuntimeKind.ACP -> RuntimeFamily.Acp
}

internal fun RuntimeFamily.nativeKind() = when (this) {
    RuntimeFamily.Peer -> RuntimeKind.PEER
    RuntimeFamily.Codex -> RuntimeKind.CODEX
    RuntimeFamily.ClaudeCode -> RuntimeKind.CLAUDE_CODE
    RuntimeFamily.Acp -> RuntimeKind.ACP
}

private fun RuntimeKind.label() = when (this) {
    RuntimeKind.PEER -> "Peer 内置引擎"
    RuntimeKind.CODEX -> "Codex CLI"
    RuntimeKind.CLAUDE_CODE -> "Claude Code"
    RuntimeKind.ACP -> "ACP 引擎"
}

internal fun HandoffPreviewReceipt.mobilePack(source: HostedId, workspace: String, engine: Engine): HandoffPack {
    val targetRevision = targetAdmission.revision
    val context = pack
    val encodedLength = byteLength
    if (!settled || blockers.isNotEmpty() || !targetAdmission.admitted || targetRevision == null ||
        context == null || encodedLength == null || encodedLength > HandoffPack.MAX_BYTES.toULong()
    ) throw BridgeFailure(Failure.HandoffBlocked)
    val content = with(context) {
        HandoffContent(packVersion, sourceRuntimeInstanceId, sourceRuntimeKind?.family(), sourceAttemptId, matterId,
            currentGoal, decisions, touchedFiles, fileRevisions, recentTurnsSummary, openQuestions, sourceLinks)
    }
    val preview = with(content) {
        (listOf(currentGoal, recentTurnsSummary) + decisions + touchedFiles + openQuestions + sourceLinks)
            .filter(String::isNotEmpty).joinToString("\n")
    }
    return HandoffPack(UUID.randomUUID().toString(), source, engine, preview,
        workspace, sourceRevision, targetRevision, content, truncated)
}

internal fun HandoffPack.commitTarget(): HandoffTarget =
    HandoffTarget(workspaceId ?: throw BridgeFailure(Failure.Invalid), source.id, destination.id.id, null, null)

internal fun HandoffCommitReceipt.destination(pack: HandoffPack): HostedId {
    if (conversationId.isEmpty() || conversationId == pack.source.id || lockedRuntime.instanceId != pack.destination.id.id) {
        throw BridgeFailure(Failure.Unknown)
    }
    return HostedId(pack.source.hostId, conversationId)
}

internal fun ReleaseRuntimeReceipt.mobileReceipt() = RuntimeRelease(releasedCount, skippedBusyCount)

internal fun RevocationReceipt.requireDeviceRevoked(deviceId: String) {
    if (this.deviceId != deviceId) throw BridgeFailure(Failure.Unknown)
    if (!revoked) throw BridgeFailure(Failure.Invalid)
}

internal fun PairedDevice.mobileStatus() = PairedDeviceStatus(
    deviceId, deviceName, pairedAtMs.toLong(), lastActiveAtMs.toLong(),
    when (channel) {
        DeviceChannel.LAN -> Channel.Lan
        DeviceChannel.DIRECT -> Channel.Direct
        DeviceChannel.RELAY -> Channel.Relay
        null -> null
    }, activeConnections,
)

internal class BridgeFailure(val reason: Failure) : Exception()

internal fun RemoteOperationException.mobileFailure() = when (this) {
    is RemoteOperationException.ConversationRuntimeLocked -> Failure.ConversationRuntimeLocked
    is RemoteOperationException.ApprovalStaleRevision -> Failure.ApprovalStaleRevision
    is RemoteOperationException.BiometricAttestationRequired -> Failure.BiometricAttestationRequired
    is RemoteOperationException.BiometricAttestationReplayed -> Failure.BiometricAttestationReplayed
    is RemoteOperationException.DeviceRevoked -> Failure.DeviceRevoked
    is RemoteOperationException.HostUnreachable -> Failure.Offline
    is RemoteOperationException.Conflict, is RemoteOperationException.InvalidInput, is RemoteOperationException.NotFound -> Failure.Invalid
    is RemoteOperationException.Denied, is RemoteOperationException.CoreRejected -> Failure.Denied
    is RemoteOperationException.OutcomeUnknown -> Failure.Unknown
}
