package app.peer.mobile

import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.createComposeRule
import com.github.takahirom.roborazzi.captureRoboImage
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34], qualifiers = "w344dp-h672dp-xxhdpi", application = android.app.Application::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@OptIn(ExperimentalTestApi::class)
class FrostScreensTest {
    @get:Rule val compose = createComposeRule()
    private val bridge = FixtureBridge()

    @Test fun paperFourTabs() = snapshots(dark = false)
    @Test fun obsidianFourTabs() = snapshots(dark = true)

    private fun snapshots(dark: Boolean) {
        val theme = if (dark) "obsidian" else "paper"
        compose.setContent { FrostTheme(dark) { PeerApp(bridge) } }
        val tabs = listOf(Tab.Colleagues to "colleagues", Tab.Conversation to "conversation", Tab.Approvals to "approvals", Tab.Hosts to "hosts")
        tabs.forEach { (tab, file) ->
            compose.onNodeWithTag(tab.name).performClick().assertIsSelected()
            compose.onNodeWithTag("peer-app").captureRoboImage("build/roborazzi/$theme-$file.png")
        }
    }

    @Test fun crossEnginePreviewRequiresCommitAndRetainsOriginalDraft() {
        compose.setContent { FrostTheme { PeerApp(bridge) } }
        compose.onNodeWithTag(Tab.Conversation.name).performClick()
        compose.onNode(hasSetTextAction()).performTextInput("保留原草稿")
        compose.onNodeWithText("Codex CLI · 已锁定 · 交接上下文…").performClick()
        compose.onNodeWithText("OpenCode (ACP)").performClick()
        compose.onNodeWithText("目标：核对中继吊销回归。保留原对话与产物。").assertIsDisplayed()
        compose.runOnIdle { assertEquals(0, bridge.requests) }
        compose.onNodeWithText("确认交接并开始新对话").performClick()
        compose.onNodeWithText("交接后的新会话").assertIsDisplayed()
        compose.onNodeWithText("会话").performClick()
        compose.onAllNodesWithText("peer-dev").filter(hasClickAction()).onFirst().performClick()
        compose.onNodeWithText("保留原草稿").assertIsDisplayed()
        compose.runOnIdle { assertEquals(1, bridge.requests) }
    }

    @Test fun handoffUnavailableKeepsOriginalThreadAndHasNoConfirmation() {
        bridge.failHandoff = Failure.Unavailable
        compose.setContent { FrostTheme { PeerApp(bridge) } }
        compose.onNodeWithTag(Tab.Conversation.name).performClick()
        compose.onNodeWithText("Codex CLI · 已锁定 · 交接上下文…").performClick()
        compose.onNodeWithText("OpenCode (ACP)").performClick()
        compose.onNodeWithText(Failure.Unavailable.text).assertIsDisplayed()
        compose.onNodeWithText("确认交接并开始新对话").assertDoesNotExist()
        compose.runOnIdle { assertEquals(0, bridge.requests) }
    }

    @Test fun shortSlideNeverRequestsBiometricApproval() {
        compose.setContent { FrostTheme { PeerApp(bridge) } }
        compose.onNodeWithTag(Tab.Approvals.name).performClick()
        compose.onNodeWithText("secret command").assertDoesNotExist()
        compose.onNodeWithTag("biometric-track").performTouchInput {
            swipe(Offset(left + 25f, centerY), Offset(centerX, centerY))
        }
        compose.runOnIdle { assertEquals(0, bridge.highApprovals) }
    }

    @Test fun biometricCancellationKeepsTicketUntilAlreadyResolvedReceipt() {
        bridge.approvalFailure = Failure.Cancelled
        compose.setContent { FrostTheme { PeerApp(bridge) } }
        compose.onNodeWithTag(Tab.Approvals.name).performClick()
        fun slide() = compose.onNodeWithTag("biometric-track").performTouchInput {
            swipe(Offset(left + 25f, centerY), Offset(right - 1f, centerY), 500)
        }
        slide()
        compose.onNodeWithText(Failure.Cancelled.text).assertExists()
        compose.runOnIdle {
            assertEquals(1, bridge.highApprovals)
            assertEquals(2, bridge.state.value.pending.size)
            bridge.approvalFailure = null
        }
        slide()
        compose.onNodeWithText("Mac Studio 已处理，审批已归档").assertIsDisplayed()
        compose.onNodeWithTag("biometric-track").assertDoesNotExist()
        compose.runOnIdle { assertEquals(1, bridge.state.value.pending.size) }
    }

    @Test fun nativeDiffReturnsDraftToExactFile() {
        compose.setContent { FrostTheme { PeerApp(bridge) } }
        compose.onNodeWithTag(Tab.Conversation.name).performClick()
        compose.onNodeWithText("remote_access_rpc/relay.rs").performClick()
        compose.onNodeWithText("Diff 审查").assertIsDisplayed()
        compose.onNodeWithText("回到对话并评论此文件").performClick()
        compose.onNodeWithText("关于 `remote_access_rpc/relay.rs`：").assertIsDisplayed()
    }
}
