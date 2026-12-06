package app.peer.mobile

import androidx.compose.ui.graphics.Color
import java.math.BigDecimal
import java.nio.file.Paths
import javax.crypto.Cipher
import javax.crypto.spec.IvParameterSpec
import javax.crypto.spec.SecretKeySpec
import org.junit.Assert.*
import org.junit.Assume.assumeTrue
import org.junit.Test

class MobileContractsTest {
    @Test fun paperReadable() = readable(Paper)
    @Test fun obsidianReadable() = readable(Obsidian)

    private fun readable(palette: FrostPalette) {
        for (surface in listOf(palette.paper, palette.sunken, palette.hover, palette.warningWash, palette.dangerWash, palette.diffAdd, palette.diffDel)) {
            for (text in listOf(palette.ink, palette.soft, palette.muted)) {
                assertTrue("contrast ${contrast(text, surface)} for $text on $surface", contrast(text, surface) >= 4.5f)
            }
        }
        assertTrue(contrast(palette.danger, palette.dangerWash) >= 4.5f)
        assertTrue(contrast(palette.keycap, palette.keycapInk) >= 4.5f)
        assertTrue(contrast(palette.stop, Color.White) >= 4.5f)
    }

    private val high = FixtureBridge().state.value.pending.last()

    @Test fun highRiskMustReachEndWithTicketBoundSingleUseGesture() {
        assertNull(ApprovalGesture.released(high.id, 49f, 50f))
        assertNull(ApprovalGesture.released(high.id, Float.NaN, 50f))
        val complete = ApprovalGesture.released(high.id, 50f, 50f)
        assertEquals(Failure.Denied, approvalPreflight(high.copy(id = HostedId(mac, "other")), Decision.Once, complete, true, true, 42))
        assertNull(approvalPreflight(high, Decision.Once, complete, true, true, 42))
        assertEquals(Failure.Denied, approvalPreflight(high, Decision.Once, complete, true, true, 42))
    }

    @Test fun highRiskOfflineExpiredHardwareAndStandingGrantFailClosed() {
        fun newGesture() = ApprovalGesture.released(high.id, 50f, 50f)
        assertEquals(Failure.Offline, approvalPreflight(high, Decision.Once, newGesture(), false, true, 42))
        assertEquals(Failure.Hardware, approvalPreflight(high, Decision.Once, newGesture(), true, false, 42))
        assertEquals(Failure.Invalid, approvalPreflight(high.copy(expiresAt = 42), Decision.Once, newGesture(), true, true, 42))
        assertEquals(Failure.Denied, approvalPreflight(high, Decision.Workspace, newGesture(), true, true, 42))
    }

    @Test fun moneyAggregatesByCurrencyAndCostBasis() {
        val grouped = ledgerAmounts(listOf(
            LedgerLine("USD", BigDecimal("2.13")), LedgerLine("CNY", BigDecimal("9.27")),
            LedgerLine("USD", BigDecimal("0.50")), LedgerLine("USD", BigDecimal("1.20"), true),
        ))
        assertEquals(mapOf("USD" to BigDecimal("2.63"), "CNY" to BigDecimal("9.27")), grouped.actual)
        assertEquals(mapOf("USD" to BigDecimal("1.20")), grouped.subscription)
    }

    @Test fun lockedEngineOnlyChangesModelsAndRequiresExplicitHandoff() {
        val existing = FixtureBridge().state.value.threads.single()
        assertEquals(EngineSelection.Models(codex), selectEngine(existing, codex))
        assertEquals(EngineSelection.Handoff(open), selectEngine(existing, open))
        assertEquals(EngineSelection.Choose(open), selectEngine(existing.copy(lock = null), open))
        assertNull(selectEngine(existing, open.copy(id = HostedId(cloud, "opencode"))))
        assertNull(selectEngine(existing.copy(lock = null, engineStateKnown = false), open))
    }

    @Test fun handoffPackEnforcesUtf8AndSameHost() {
        val exact = "猫".repeat(2730) + "ab"
        assertEquals(8192, HandoffPack("p", bot, open, exact).utf8.toByteArray().size)
        assertThrows(IllegalArgumentException::class.java) { HandoffPack("p", bot, open, exact + "c") }
        assertThrows(IllegalArgumentException::class.java) { HandoffPack("p", bot, open.copy(id = HostedId(cloud, "other")), "") }
    }

    @Test fun diffTracksBothLineNumbersAndFileBoundaries() {
        val files = parseDiff(examplePatch + "\n--- /dev/null\n+++ b/new.txt\n@@ -0,0 +1 @@\n+new", "fallback")
        assertEquals(listOf("remote_access_rpc/relay.rs", "new.txt"), files.map { it.path })
        val lines = files.first().lines
        assertEquals(10, lines[1].old)
        assertEquals(10, lines[2].new)
        assertEquals(11, lines[3].new)
        assertEquals(11, lines[4].old)
        assertEquals(12, lines[4].new)
        val sideBySide = pairedLines(lines)
        assertEquals(DiffKind.Removed, sideBySide[1].first?.kind)
        assertEquals(DiffKind.Added, sideBySide[1].second?.kind)
        assertNull(sideBySide[2].first)
    }

    @Test fun directAndFirebaseShareVerifiedCiphertextDeduplication() {
        val seen = mutableSetOf<String>()
        val encoded = ByteArray(50) { 1 }
        val reader = { _: ByteArray, frame: ByteArray ->
            if (frame[0] != 1.toByte()) error("failed authentication")
            PushNotice(mac, "高危审批", null)
        }
        val first = PushInbox({ ByteArray(32) }, seen::add, reader)
        val second = PushInbox({ ByteArray(32) }, seen::add, reader)
        assertNull(first.receive(cloud, encoded))
        assertNull(first.receive(mac, ByteArray(2048)))
        assertNull(first.receive(mac, ByteArray(50)))
        assertEquals(PushNotice(mac, "高危审批", null), first.receive(mac, encoded))
        assertNull(second.receive(mac, encoded))
        assertEquals(1, seen.size)
    }

    @Test fun relayFramesRequireMatchingRouteAndBoundedCiphertext() {
        val token = ByteArray(32) { (it * 3).toByte() }
        val alice = RelayWire("host-one", "device-1", token.copyOf())
        val bob = RelayWire("host-two", "device-1", token.copyOf())
        val ciphertext = ByteArray(3200) { 42 }
        assertArrayEquals(byteArrayOf(1, 4, 8), alice.admission().take(3).toByteArray())
        assertArrayEquals(ciphertext, alice.unwrap(alice.wrap(ciphertext)))
        assertThrows(Exception::class.java) { bob.unwrap(alice.wrap(ciphertext)) }
        assertThrows(IllegalArgumentException::class.java) { alice.wrap(ByteArray(3201)) }
    }

    @Test fun nativeRustDecryptsSignedFixtureAndRejectsTamperAndHighRiskBody() {
        val native = Paths.get("build/native-test/libpeer_mobile_ffi.so").toAbsolutePath().toFile()
        assumeTrue("Linux host UniFFI library is built by mobile Android CI", native.isFile)
        System.setProperty("uniffi.component.peer_mobile_ffi.libraryOverride", native.path)
        val key = ByteArray(32) { it.toByte() }
        val highRisk = """{"kind":"highRiskApproval","hostId":"mac-studio","ticketId":"high"}"""
        val sealed = seal(key, highRisk)
        assertEquals(PushNotice(mac, "高危审批", null), decodePush(key, sealed))
        assertThrows(Exception::class.java) { decodePush(key, sealed.copyOf().also { it[it.lastIndex] = (it.last().toInt() xor 1).toByte() }) }
        assertThrows(Exception::class.java) { decodePush(key, seal(key, highRisk.dropLast(1) + ""","summary":"secret"}""")) }
        val lowRisk = """{"kind":"approval","hostId":"mac-studio","ticketId":"low","summary":"Write a file"}"""
        assertEquals(PushNotice(mac, "审批待处理", "Write a file"), decodePush(key, seal(key, lowRisk)))
    }

    private fun seal(key: ByteArray, plaintext: String): ByteArray {
        val nonce = ByteArray(12) { (20 + it).toByte() }
        val cipher = Cipher.getInstance("ChaCha20-Poly1305")
        cipher.init(Cipher.ENCRYPT_MODE, SecretKeySpec(key, "ChaCha20"), IvParameterSpec(nonce))
        cipher.updateAAD("peer.push-envelope.v1".toByteArray())
        return byteArrayOf(1) + nonce + cipher.doFinal(plaintext.toByteArray())
    }
}
