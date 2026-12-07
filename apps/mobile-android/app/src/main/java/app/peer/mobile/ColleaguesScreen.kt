package app.peer.mobile

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp

@Composable
fun ColleaguesScreen(
    snapshot: PeerSnapshot, hostId: String?, selectHost: (String?) -> Unit,
    openApprovals: () -> Unit, openConversation: (HostedId) -> Unit,
) {
    var showHosts by remember { mutableStateOf(false) }
    val colleagues = snapshot.colleagues.filter { hostId == null || it.id.hostId == hostId }
    val pending = snapshot.pending.filter { hostId == null || it.id.hostId == hostId }
    val high = pending.count { it.risk == Risk.High }
    val decisions = pending.size - high + snapshot.questions.count { hostId == null || it.id.hostId == hostId }
    val label = snapshot.hosts.firstOrNull { it.id == hostId }?.name ?: "全部宿主机 (${snapshot.hosts.size})"
    Column(Modifier.fillMaxSize()) {
        Header("同事") {
            Box {
                Chip(label, enabled = snapshot.hosts.isNotEmpty(), dot = if (snapshot.authenticatedHosts.isNotEmpty()) frost.ok else null, icon = Glyph.Down) { showHosts = true }
                DropdownMenu(showHosts, { showHosts = false }, containerColor = frost.paper) {
                    DropdownMenuItem(text = { Ink("全部宿主机") }, onClick = { showHosts = false; selectHost(null) })
                    snapshot.hosts.forEach { host ->
                        DropdownMenuItem(text = { Ink(host.name) }, onClick = { showHosts = false; selectHost(host.id) })
                    }
                }
            }
        }
        val pinned = colleagues.filter { it.pinned }
        val recent = colleagues.filter { !it.pinned || it.detail.isNotBlank() }
        LazyColumn(
            Modifier.fillMaxSize(), contentPadding = PaddingValues(horizontal = 16.dp, vertical = 12.dp),
        ) {
            if (high + decisions > 0) {
                item("attention") {
                    Row(
                        Modifier.fillMaxWidth().heightIn(min = 48.dp).background(frost.warningWash, RoundedCornerShape(10.dp))
                            .clickable(onClick = openApprovals).padding(horizontal = 12.dp, vertical = 8.dp),
                        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        val summary = listOfNotNull("${high + decisions} 项待处理", if (high > 0) "$high 项高危审批" else null, if (decisions > 0) "$decisions 项待拍板" else null)
                        Ink(summary.joinToString(" · "), 12, weight = FontWeight.Medium, modifier = Modifier.weight(1f))
                        Ink("查看", 12)
                        FrostIcon(Glyph.Forward, Modifier.size(12.dp))
                    }
                    Spacer(Modifier.height(12.dp))
                }
            }
            pinned.chunked(3).forEachIndexed { index, group ->
                item("pinned-$index") {
                    Row(Modifier.fillMaxWidth().padding(top = 4.dp, bottom = 8.dp)) {
                        group.forEach { cat ->
                            Column(
                                Modifier.weight(1f).heightIn(min = 48.dp).clickable { openConversation(cat.id) },
                                horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(5.dp),
                            ) {
                                BotAvatar(cat.cats.firstOrNull() ?: Cat(Coat.Pearl))
                                Ink(cat.name, 12, lines = 1)
                            }
                        }
                        repeat(3 - group.size) { Spacer(Modifier.weight(1f)) }
                    }
                    if (index == (pinned.size - 1) / 3) Hair()
                }
            }
            if (colleagues.isEmpty()) item { EmptyBody(if (snapshot.hosts.isEmpty()) "配对宿主机后查看同事" else "暂无已同步的同事") }
            items(recent, key = { "${it.id.hostId}:${it.id.id}" }) { colleague ->
                Row(
                    Modifier.fillMaxWidth().heightIn(min = 48.dp).clickable { openConversation(colleague.id) }
                        .padding(vertical = 8.dp),
                    verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    val status = when {
                        colleague.needsAttention -> frost.warning
                        colleague.id.hostId in snapshot.authenticatedHosts -> frost.ok
                        else -> frost.muted
                    }
                    Dot(status)
                    if (colleague.cats.size > 1) CatStack(colleague.cats)
                    Column(Modifier.weight(1f)) {
                        Row(horizontalArrangement = Arrangement.spacedBy(5.dp), verticalAlignment = Alignment.CenterVertically) {
                            Ink(colleague.name, 13, weight = FontWeight.SemiBold, modifier = Modifier.weight(1f), lines = 1)
                            Ink(listOf(colleague.host, colleague.updated).filter(String::isNotBlank).joinToString(" · "), 11, frost.muted, lines = 1)
                        }
                        Ink(colleague.detail, 12, frost.soft, lines = 1)
                    }
                }
                if (colleague != recent.last()) Hair()
            }
        }
    }
}
