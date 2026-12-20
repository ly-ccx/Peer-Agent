package app.peer.mobile

import java.nio.file.Files
import java.nio.file.Paths
import java.util.UUID
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Test
import uniffi.peer_mobile_ffi.ApprovalProjection
import uniffi.peer_mobile_ffi.ConversationHandoffOrigin
import uniffi.peer_mobile_ffi.ConversationProjection
import uniffi.peer_mobile_ffi.ForeignHardwareKeyStore
import uniffi.peer_mobile_ffi.HandoffAdmission
import uniffi.peer_mobile_ffi.HandoffCommitReceipt
import uniffi.peer_mobile_ffi.HandoffPreviewReceipt
import uniffi.peer_mobile_ffi.HardwarePublicKey
import uniffi.peer_mobile_ffi.HostedProjection
import uniffi.peer_mobile_ffi.LockedConversationRuntime
import uniffi.peer_mobile_ffi.MobileCoreHandle
import uniffi.peer_mobile_ffi.PendingApproval
import uniffi.peer_mobile_ffi.ReleaseRuntimeReceipt
import uniffi.peer_mobile_ffi.RemoteContextHandoffPack
import uniffi.peer_mobile_ffi.RemoteOperationException
import uniffi.peer_mobile_ffi.RevocationReceipt
import uniffi.peer_mobile_ffi.RiskLevel
import uniffi.peer_mobile_ffi.RuntimeKind
import uniffi.peer_mobile_ffi.StructuredProjection
import uniffi.peer_mobile_ffi.Message as NativeMessage

class MobileD3ContractsTest {
    private val host = "studio"
    private val source = HostedId(host, "original")
    private val target = Engine(HostedId(host, "acp"), "ACP", "enabled")

    @Test fun conversationRuntimeLockedPointsToHandoff() {
        val failure = RemoteOperationException.ConversationRuntimeLocked("codex").mobileFailure()
        assertEquals(Failure.ConversationRuntimeLocked, failure)
        assertTrue(failure.text.contains("交接上下文"))
    }

    @Test fun staleRevisionAndBiometricFailuresHaveDistinctRecoveries() {
        assertEquals(Failure.ApprovalStaleRevision, RemoteOperationException.ApprovalStaleRevision().mobileFailure())
        assertEquals(Failure.BiometricAttestationRequired, RemoteOperationException.BiometricAttestationRequired().mobileFailure())
        assertEquals(Failure.BiometricAttestationReplayed, RemoteOperationException.BiometricAttestationReplayed().mobileFailure())
    }

    @Test fun handoffCommitBindsPreviewAndRequiresTheExpectedDestination() {
        val preview = HandoffPreviewReceipt(
            1u, "source-r3", true, emptyList(), 128uL, true,
            RemoteContextHandoffPack(1u, "codex", RuntimeKind.CODEX, "attempt", null,
                "目标", listOf("决定"), listOf("src/main.kt"), mapOf("src/main.kt" to "git-r2"),
                "最近对话", emptyList(), listOf("source")),
            HandoffAdmission(true, 42uL, null, null),
        )
        val pack = preview.mobilePack(source, "workspace", target)
        assertEquals("source-r3", pack.sourceRevision)
        assertEquals(42uL, pack.targetRevision)
        assertEquals("workspace", pack.commitTarget().workspaceId)
        assertEquals(source.id, pack.commitTarget().sourceConversationId)
        assertEquals(target.id.id, pack.commitTarget().targetInstanceId)
        assertEquals("git-r2", pack.content?.fileRevisions?.get("src/main.kt"))
        assertTrue(pack.truncated)
        assertEquals(pack.id, UUID.fromString(pack.id).toString())

        val receipt = HandoffCommitReceipt(1u, "new", locked("acp", RuntimeKind.ACP))
        assertEquals(HostedId(host, "new"), receipt.destination(pack))
        assertEquals(Failure.Unknown, assertThrows(BridgeFailure::class.java) {
            receipt.copy(conversationId = source.id).destination(pack)
        }.reason)
        assertEquals(Failure.HandoffBlocked, assertThrows(BridgeFailure::class.java) {
            preview.copy(targetAdmission = HandoffAdmission(false, null, "UNAVAILABLE", null))
                .mobilePack(source, "workspace", target)
        }.reason)
    }

    @Test fun runtimeReleasePreservesReleasedAndSkippedBusyCounts() {
        assertEquals(RuntimeRelease(0uL, 2uL), ReleaseRuntimeReceipt(0uL, 2uL).mobileReceipt())
        assertEquals(RuntimeRelease(3uL, 0uL), ReleaseRuntimeReceipt(3uL, 0uL).mobileReceipt())
    }

    @Test fun revocationRequiresAnAuthoritativeReceiptForTheExactDevice() {
        RevocationReceipt("device", true, true).requireDeviceRevoked("device")
        assertEquals(Failure.Unknown, assertThrows(BridgeFailure::class.java) {
            RevocationReceipt("other", true, false).requireDeviceRevoked("device")
        }.reason)
        assertEquals(Failure.Invalid, assertThrows(BridgeFailure::class.java) {
            RevocationReceipt("device", false, false).requireDeviceRevoked("device")
        }.reason)
        assertEquals(Failure.DeviceRevoked, RemoteOperationException.DeviceRevoked().mobileFailure())
    }

    @Test fun structuredMessagesApprovalRevisionAndStopIdentityStayInTheirHostThread() {
        val destination = HostedId(host, "new")
        val other = HostedId("other", destination.id)
        val ticket = Ticket(HostedId(host, "ticket"), Risk.Low, "标题", host, "", null, false, 1234)
        val nativeTicket = PendingApproval(host, ticket.id.id, ByteArray(32), RiskLevel.LOW, false, 1234uL, "body")
        val snapshot = PeerSnapshot(
            threads = listOf(Thread(source, "原对话", host), Thread(destination, "新对话", host), Thread(other, "其他", "other")),
            pending = listOf(ticket, ticket.copy(id = HostedId("other", ticket.id.id))),
        ).withStructuredProjection(listOf(
            HostedProjection(host, StructuredProjection.Conversation(ConversationProjection(
                "workspace", source.id, "原对话", "locked", locked("codex", RuntimeKind.CODEX),
                destination.id, null, null,
            ))),
            HostedProjection(host, StructuredProjection.Conversation(ConversationProjection(
                "workspace", destination.id, "新对话", "locked", locked("acp", RuntimeKind.ACP).copy(
                    handoffOrigin = ConversationHandoffOrigin(source.id, "原对话", "codex", RuntimeKind.CODEX, 128uL, "now"),
                ), null, "turn", "run",
            ))),
            HostedProjection(host, StructuredProjection.Message(destination.id, 42uL,
                NativeMessage(host, "workspace", "message", "user", "new message"))),
            HostedProjection(host, StructuredProjection.Approval(ApprovalProjection("workspace", "revision", nativeTicket))),
        ))
        assertEquals(destination, snapshot.threads[0].handoffDestination)
        assertTrue(snapshot.threads[0].readOnly)
        assertEquals(source, snapshot.threads[1].handoffOrigin)
        assertEquals(ActiveRun("run", "turn", "正在运行"), snapshot.threads[1].run)
        assertEquals(listOf("new message"), snapshot.threads[1].messages.map { it.body })
        assertTrue(snapshot.threads[2].messages.isEmpty())
        assertEquals(listOf("revision", null), snapshot.pending.map { it.approvalRevision })
    }

    @Test fun linkedUniFfiReportsOfflineWithoutCreatingAQueuedD3Message() = runBlocking {
        val native = Paths.get("build/native-test/libpeer_mobile_ffi.so").toAbsolutePath().toFile()
        assumeTrue("Linux host UniFFI library is built by mobile Android CI", native.isFile)
        System.setProperty("uniffi.component.peer_mobile_ffi.libraryOverride", native.path)
        val storage = Files.createTempDirectory("peer-mobile-d3")
        try {
            MobileCoreHandle.open(storage.resolve("mirror.sqlite").toString(), object : ForeignHardwareKeyStore {
                override fun publicKey(): HardwarePublicKey = error("Offline lookup must not use a key")
                override fun sign(challenge: ByteArray): ByteArray = error("Offline lookup must not sign")
                override fun biometricPublicKey(): HardwarePublicKey? = error("Offline lookup must not use biometrics")
                override suspend fun signWithBiometrics(challenge: ByteArray): ByteArray = error("Offline lookup must not sign")
            }).use { core ->
                assertTrue(core.structuredSnapshot(null).isEmpty())
                val failure = runCatching {
                    core.sendMessage(host, "workspace", source.id, UUID.randomUUID().toString(), "draft", null)
                }.exceptionOrNull()
                assertTrue(failure is RemoteOperationException.HostUnreachable)
                assertTrue(core.snapshot(null).conversation.outbox.isEmpty())
            }
        } finally {
            storage.toFile().deleteRecursively()
        }
        Unit
    }

    private fun locked(id: String, kind: RuntimeKind) = LockedConversationRuntime(kind, id, "manifest", "now", null)
}
