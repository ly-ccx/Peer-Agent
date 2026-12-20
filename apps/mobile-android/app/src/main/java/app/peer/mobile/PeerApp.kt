package app.peer.mobile

import androidx.activity.compose.PredictiveBackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle

enum class Tab(val label: String) { Colleagues("同事"), Conversation("对话"), Approvals("审批"), Hosts("宿主机") }

@Composable
fun PeerApp(
    bridge: PeerCoreBridge, scan: ((String) -> Unit) -> Unit = {},
    enablePush: suspend (String) -> Reply<Unit> = { Reply.Failed(Failure.Unavailable) },
) {
    val snapshot by bridge.state.collectAsStateWithLifecycle()
    var tab by rememberSaveable { mutableStateOf(Tab.Colleagues) }
    var hostId by rememberSaveable { mutableStateOf<String?>(null) }
    var selectedHost by rememberSaveable { mutableStateOf<String?>(null) }
    var selectedThread by rememberSaveable { mutableStateOf<String?>(null) }
    val tabs = rememberSaveableStateHolder()
    val current = snapshot.threads.firstOrNull { it.id.hostId == selectedHost && it.id.id == selectedThread }
        ?: snapshot.threads.firstOrNull { selectedThread == null && (hostId == null || it.id.hostId == hostId) }
    fun openConversation(id: HostedId) {
        val target = snapshot.colleagues.firstOrNull { it.id == id }?.conversation ?: id
        selectedHost = target.hostId
        selectedThread = target.id
        tab = Tab.Conversation
    }

    PredictiveBackHandler(enabled = tab != Tab.Colleagues) { progress ->
        progress.collect {}
        tab = Tab.Colleagues
    }
    Column(
        Modifier.fillMaxSize().background(frost.paper).safeDrawingPadding().imePadding().testTag("peer-app"),
    ) {
        val route = snapshot.hosts.firstOrNull { it.id == (hostId ?: current?.id?.hostId) } ?: snapshot.hosts.firstOrNull()
        route?.channel?.let { channel ->
            Box(Modifier.fillMaxWidth().padding(top = 4.dp), contentAlignment = Alignment.Center) {
                Ink(listOfNotNull(channel.label.replace(" 直连", ""), route.latencyMs?.let { "$it ms" }).joinToString(" · "), 11, frost.soft)
            }
        }
        snapshot.notice?.let { notice ->
            Ink(notice, 12, frost.soft, modifier = Modifier.padding(horizontal = 16.dp, vertical = 6.dp))
        }
        Box(Modifier.weight(1f).fillMaxWidth()) {
            tabs.SaveableStateProvider(tab.name) {
                when (tab) {
                    Tab.Colleagues -> ColleaguesScreen(snapshot, hostId, { hostId = it }, { tab = Tab.Approvals }, ::openConversation)
                    Tab.Conversation -> ConversationScreen(snapshot, current, bridge, ::openConversation)
                    Tab.Approvals -> ApprovalsScreen(snapshot, bridge)
                    Tab.Hosts -> HostsEnginesScreen(snapshot, bridge, scan, enablePush)
                }
            }
        }
        Hair()
        Row(Modifier.fillMaxWidth().selectableGroup().padding(horizontal = 6.dp, vertical = 4.dp)) {
            Tab.entries.forEach { item ->
                Box(
                    Modifier.weight(1f).heightIn(min = 48.dp).selectable(tab == item, role = Role.Tab) { tab = item }
                        .padding(vertical = 4.dp).testTag(item.name),
                    contentAlignment = Alignment.Center,
                ) { Ink(item.label, 11, if (tab == item) frost.ink else frost.muted, if (tab == item) FontWeight.SemiBold else FontWeight.Normal) }
            }
        }
    }

}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun FrostSheet(title: String, dismiss: () -> Unit, content: @Composable ColumnScope.() -> Unit) {
    ModalBottomSheet(
        onDismissRequest = dismiss,
        sheetState = rememberModalBottomSheetState(),
        containerColor = frost.paper,
        contentColor = frost.ink,
        tonalElevation = 0.dp,
    ) {
        Column(Modifier.fillMaxWidth().padding(start = 16.dp, end = 16.dp, bottom = 16.dp)) {
            Ink(title, 16, weight = FontWeight.SemiBold, modifier = Modifier.padding(bottom = 10.dp))
            content()
        }
    }
}

@Composable
fun EmptyBody(label: String) = Ink(label, 13, frost.soft, modifier = Modifier.padding(vertical = 8.dp))
