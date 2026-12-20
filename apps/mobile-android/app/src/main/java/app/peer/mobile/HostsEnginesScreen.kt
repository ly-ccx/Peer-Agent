package app.peer.mobile

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import java.text.DateFormat
import java.util.Date
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch

@Composable
fun HostsEnginesScreen(
    snapshot: PeerSnapshot, bridge: PeerCoreBridge, scan: ((String) -> Unit) -> Unit,
    enablePush: suspend (String) -> Reply<Unit>,
) {
    val scope = rememberCoroutineScope()
    var pairing by remember { mutableStateOf(false) }
    var input by remember { mutableStateOf("") }
    var pending by remember { mutableStateOf<PairingChallenge?>(null) }
    var operation by remember { mutableStateOf<Job?>(null) }
    var feedback by remember { mutableStateOf<String?>(null) }
    var confirmRevocation by remember { mutableStateOf<Host?>(null) }
    var busyHost by remember { mutableStateOf<String?>(null) }
    var pairBusy by remember { mutableStateOf(false) }
    var pairFeedback by remember { mutableStateOf<String?>(null) }

    DisposableEffect(bridge) {
        onDispose { pending?.let { bridge.cancelPairing(it.id) } }
    }

    fun dismissPairing() {
        operation?.cancel()
        pending?.let { bridge.cancelPairing(it.id) }
        pending = null
        input = ""
        pairing = false
        pairBusy = false
        pairFeedback = null
    }
    fun begin(value: String) {
        if (!pairing || pairBusy || !value.startsWith("peer://pair/")) {
            if (pairing && !pairBusy) pairFeedback = "请输入有效的 Peer 配对链接"
            return
        }
        input = ""
        pairBusy = true
        pairFeedback = null
        operation = scope.launch {
            try {
                when (val result = bridge.startPairing(value.trim())) {
                    is Reply.Ok -> pending = result.value
                    is Reply.Failed -> pairFeedback = result.reason.text
                }
            } finally { pairBusy = false }
        }
    }
    fun hostAction(host: Host, action: suspend () -> Reply<Unit>) {
        busyHost = host.id
        feedback = null
        scope.launch {
            try {
                val result = action()
                if (result is Reply.Failed) feedback = result.reason.text
            } finally { busyHost = null }
        }
    }
    Column(Modifier.fillMaxSize()) {
        Header("宿主机与引擎") { Chip("扫码配对", icon = Glyph.Qr) { pairing = true } }
        feedback?.let { Ink(it, 12, frost.soft, modifier = Modifier.padding(horizontal = 16.dp, vertical = 6.dp)) }
        LazyColumn(
            Modifier.fillMaxSize(), contentPadding = PaddingValues(horizontal = 16.dp, vertical = 12.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            if (snapshot.hosts.isEmpty()) item { EmptyBody("扫码或粘贴宿主机发送的配对链接") }
            items(snapshot.hosts, key = { it.id }) { host ->
                Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    HostSummary(host, host.id in snapshot.authenticatedHosts)
                    Column {
                        snapshot.engines.filter { it.id.hostId == host.id }.forEach { engine ->
                            ValueRow(engine.label, engine.status, available = engine.available)
                        }
                        Ledger("今日 API 实耗（分币种）", snapshot.ledgers[host.id].orEmpty())
                    }
                    Keycap(
                        "释放空闲 CLI 进程（保留运行中回合）", Modifier.fillMaxWidth(),
                        enabled = busyHost == null && (host.deviceId != null || host.id in snapshot.authenticatedHosts),
                    ) { hostAction(host) { bridge.releaseIdle(host.id) } }
                    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                        if (host.id !in snapshot.authenticatedHosts) {
                            Keycap("重新连接", Modifier.weight(1f), enabled = busyHost == null) {
                                hostAction(host) { bridge.reconnect(host.id) }
                            }
                        }
                        if (host.deviceId != null) Keycap("吊销此设备", Modifier.weight(1f), enabled = busyHost == null) { confirmRevocation = host }
                    }
                    if (host.deviceId != null) Chip("开启加密通知", enabled = busyHost == null) {
                        hostAction(host) { enablePush(host.id) }
                    }
                }
                if (host != snapshot.hosts.last()) Hair()
            }
        }
    }

    confirmRevocation?.let { host ->
        FrostSheet("吊销配对设备", { confirmRevocation = null }) {
            Ink("宿主机将撤销此手机访问 ${host.name} 的授权。", 13, frost.soft)
            Spacer(Modifier.height(8.dp))
            Keycap("确认吊销", Modifier.fillMaxWidth(), primary = true) {
                val device = host.deviceId ?: return@Keycap
                confirmRevocation = null
                hostAction(host) { bridge.revoke(host.id, device) }
            }
        }
    }

    if (pairing) FrostSheet("配对宿主机", ::dismissPairing) {
        val challenge = pending
        if (challenge == null) {
            Keycap("扫描宿主机二维码", Modifier.fillMaxWidth(), enabled = !pairBusy) { scan(::begin) }
            Spacer(Modifier.height(8.dp))
            FrostField(input, { input = it }, "粘贴 peer://pair/…", enabled = !pairBusy)
            Spacer(Modifier.height(8.dp))
            Keycap("核对安全指纹", Modifier.fillMaxWidth(), primary = true, enabled = input.isNotBlank() && !pairBusy) { begin(input.trim()) }
        } else {
            Ink(challenge.host, 14, weight = FontWeight.SemiBold)
            Ink(challenge.fingerprint.chunked(3).joinToString(" "), 28, mono = true, weight = FontWeight.SemiBold)
            Ink("确认宿主机也显示相同的 6 位指纹，再在两端确认。", 13, frost.soft)
            Spacer(Modifier.height(8.dp))
            Keycap("指纹相同，确认配对", Modifier.fillMaxWidth(), primary = true, enabled = !pairBusy) {
                pairBusy = true
                operation = scope.launch {
                    try {
                        when (val result = bridge.confirmPairing(challenge)) {
                            is Reply.Ok -> {
                                pending = null
                                pairing = false
                                feedback = "已与 ${result.value.name} 配对"
                            }
                            is Reply.Failed -> {
                                pending = null
                                pairFeedback = result.reason.text
                            }
                        }
                    } finally { pairBusy = false }
                }
            }
        }
        if (pairBusy) EmptyBody("正在等待安全握手…")
        pairFeedback?.let { EmptyBody(it) }
        Keycap("取消", Modifier.fillMaxWidth(), background = frost.paper, onClick = ::dismissPairing)
    }
}

@Composable
private fun HostSummary(host: Host, authenticated: Boolean) {
    Row(
        Modifier.fillMaxWidth().background(frost.sunken, RoundedCornerShape(11.dp)).padding(horizontal = 12.dp, vertical = 11.dp),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Box(Modifier.size(48.dp).background(frost.paper, RoundedCornerShape(8.dp)), contentAlignment = Alignment.Center) {
            FrostIcon(Glyph.Qr, Modifier.size(34.dp))
        }
        Column(Modifier.weight(1f)) {
            val channel = listOfNotNull(host.channel?.label, host.latencyMs?.let { "($it ms)" }).joinToString(" ")
            Ink(listOf(host.name, channel).filter(String::isNotBlank).joinToString(" · "), 13, weight = FontWeight.SemiBold)
            val summary = listOfNotNull(
                if (authenticated) "Noise IKpsk2" else "已配对 · 离线",
                host.fingerprint?.let { "安全指纹 ${it.chunked(3).joinToString(" ")}" },
                host.managed?.let { "$it 受管进程" },
            )
            Ink(summary.joinToString(" · "), 11, frost.soft)
        }
    }
    if (host.cpu != null || host.rss != null) ValueRow("宿主机资源", listOfNotNull(host.cpu?.let { "CPU $it" }, host.rss?.let { "RSS $it" }).joinToString(" · "))
    if (!authenticated) host.syncedAt?.let { ValueRow("最后同步", DateFormat.getDateTimeInstance().format(Date(it))) }
}

@Composable
fun Ledger(label: String, lines: List<LedgerLine>) {
    val totals = remember(lines) { ledgerAmounts(lines) }
    if (totals.actual.isEmpty() && totals.subscription.isEmpty()) return
    Column {
        totals.actual.entries.sortedBy { it.key }.forEach { (currency, amount) ->
            ValueRow("$label · $currency", amount.toPlainString(), strong = true)
        }
        totals.subscription.entries.sortedBy { it.key }.forEach { (currency, amount) ->
            ValueRow("订阅折算参考 · $currency", "≈ ${amount.toPlainString()}")
        }
    }
}

@Composable
private fun ValueRow(label: String, value: String, strong: Boolean = false, available: Boolean? = null) {
    Row(
        Modifier.fillMaxWidth().padding(vertical = 5.dp),
        horizontalArrangement = Arrangement.spacedBy(6.dp), verticalAlignment = Alignment.CenterVertically,
    ) {
        Ink(label, 12, frost.soft, modifier = Modifier.weight(1f))
        if (available != null) Dot(if (available) frost.ok else frost.muted)
        Ink(value, 12, weight = if (strong) FontWeight.SemiBold else FontWeight.Normal)
    }
    Hair()
}

@Composable
fun FrostField(value: String, onChange: (String) -> Unit, hint: String, enabled: Boolean = true) {
    BasicTextField(
        value = value, onValueChange = onChange, enabled = enabled, singleLine = true,
        modifier = Modifier.fillMaxWidth().heightIn(min = 48.dp).background(frost.sunken, RoundedCornerShape(9.dp)),
        textStyle = TextStyle(color = frost.ink, fontSize = 13.sp), cursorBrush = SolidColor(frost.ink),
        decorationBox = { input ->
            Box(Modifier.padding(horizontal = 10.dp, vertical = 12.dp), contentAlignment = Alignment.CenterStart) {
                if (value.isEmpty()) Ink(hint, 13, frost.muted)
                input()
            }
        },
    )
}
