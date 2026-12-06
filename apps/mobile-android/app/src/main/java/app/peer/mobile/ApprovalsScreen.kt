package app.peer.mobile

import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.detectHorizontalDragGestures
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.disabled
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.launch

private enum class Inbox(val label: String) { Pending("待处理"), Questions("提问"), Completed("已完成") }

@Composable
fun ApprovalsScreen(snapshot: PeerSnapshot, bridge: PeerCoreBridge) {
    var inbox by rememberSaveable { mutableStateOf(Inbox.Pending) }
    var choosing by remember { mutableStateOf(false) }
    var receipt by remember { mutableStateOf<String?>(null) }
    val scope = rememberCoroutineScope()
    Column(Modifier.fillMaxSize()) {
        Header("审批") {
            Box {
                val summary = if (inbox == Inbox.Pending) "待处理 ${snapshot.pending.size} · 已完成 ${snapshot.completed.size}" else inbox.label
                Chip(summary, icon = Glyph.Down) { choosing = true }
                DropdownMenu(choosing, { choosing = false }, containerColor = frost.paper) {
                    Inbox.entries.forEach { item ->
                        DropdownMenuItem(text = { Ink(item.label) }, onClick = { choosing = false; inbox = item })
                    }
                }
            }
        }
        receipt?.let { Ink(it, 12, frost.soft, modifier = Modifier.padding(horizontal = 16.dp, vertical = 6.dp)) }
        LazyColumn(
            Modifier.fillMaxSize(), contentPadding = PaddingValues(horizontal = 16.dp, vertical = 12.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            when (inbox) {
                Inbox.Pending -> {
                    if (snapshot.pending.isEmpty()) item { EmptyBody("暂无待处理审批") }
                    items(snapshot.pending, key = { "${it.id.hostId}:${it.id.id}" }) { ticket ->
                        ApprovalCard(ticket, ticket.id.hostId in snapshot.authenticatedHosts, bridge) { receipt = it }
                    }
                }
                Inbox.Questions -> {
                    if (snapshot.questions.isEmpty()) item { EmptyBody("暂无待回答的提问") }
                    items(snapshot.questions, key = { "${it.id.hostId}:${it.id.id}" }) { question ->
                        var answer by rememberSaveable { mutableStateOf("") }
                        var submitting by remember { mutableStateOf(false) }
                        Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                            Ink(question.title, weight = FontWeight.SemiBold)
                            Ink(question.detail, 12, frost.soft)
                            FrostField(answer, { answer = it }, "输入答复")
                            Keycap("提交答复", primary = true, enabled = answer.isNotBlank() && !submitting && question.id.hostId in snapshot.authenticatedHosts) {
                                submitting = true
                                scope.launch {
                                    val sent = answer
                                    try {
                                        when (val result = bridge.answer(question.id.hostId, question.id.id, sent)) {
                                            is Reply.Ok -> if (answer == sent) answer = ""
                                            is Reply.Failed -> receipt = result.reason.text
                                        }
                                    } finally { submitting = false }
                                }
                            }
                            Hair()
                        }
                    }
                }
                Inbox.Completed -> {
                    if (snapshot.completed.isEmpty()) item { EmptyBody("暂无已完成审批") }
                    items(snapshot.completed, key = { "${it.id.hostId}:${it.id.id}" }) { ticket ->
                        Column(Modifier.padding(vertical = 6.dp)) {
                            Ink(ticket.title, weight = FontWeight.SemiBold)
                            Ink("处理端 · ${ticket.actor}", 12, frost.soft)
                        }
                        Hair()
                    }
                }
            }
        }
    }
}

@Composable
private fun ApprovalCard(ticket: Ticket, reachable: Boolean, bridge: PeerCoreBridge, announce: (String) -> Unit) {
    val high = ticket.risk == Risk.High
    val scope = rememberCoroutineScope()
    var expanded by rememberSaveable { mutableStateOf(false) }
    var busy by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    val enabled = reachable && !busy
    fun submit(decision: Decision, gesture: ApprovalGesture? = null) {
        if (busy) return
        busy = true
        error = null
        scope.launch {
            try {
                when (val result = bridge.allow(ticket, decision, gesture)) {
                    is Reply.Ok -> announce(
                        if (result.value.alreadyResolved) "${result.value.actor} 已处理，审批已归档" else "宿主机已确认处理",
                    )
                    is Reply.Failed -> error = result.reason.text
                }
            } finally { busy = false }
        }
    }

    Column(
        Modifier.fillMaxWidth().background(if (high) frost.dangerWash else frost.sunken, RoundedCornerShape(11.dp))
            .padding(horizontal = 12.dp, vertical = 11.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
            Ink(
                if (high) "高危审批 · 不可设长期允许" else "${ticket.risk.label} · ${ticket.source}",
                11, if (high) frost.danger else frost.soft, FontWeight.Medium, Modifier.weight(1f),
            )
            Ink(if (high) "须指纹验签" else ticket.engine, 11, if (high) frost.danger else frost.soft)
        }
        Ink(if (high) "高危操作待设备验签" else ticket.title, 13, weight = FontWeight.SemiBold)
        if (high) {
            Chip(if (expanded) "收起风险详情" else "展开风险详情", icon = Glyph.Down) { expanded = !expanded }
            if (expanded) {
                Ink("本次决定只适用于此请求。正文需通过设备验证后查看。来源 · ${ticket.source}", 11, frost.danger)
                Keycap("拒绝", enabled = enabled, background = frost.paper) { submit(Decision.Deny) }
            }
            BiometricSlider(ticket.id, enabled) { submit(Decision.Once, it) }
        } else {
            ticket.detail?.let { detail ->
                Ink(detail, 11, modifier = Modifier.fillMaxWidth().background(frost.paper, RoundedCornerShape(8.dp)).padding(8.dp), mono = true)
            }
            Keycap("允许一次", Modifier.fillMaxWidth(), primary = true, enabled = enabled) { submit(Decision.Once) }
            Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                Keycap("本工作区长期允许", Modifier.weight(1f), enabled = enabled && ticket.allowWorkspace, background = frost.paper) { submit(Decision.Workspace) }
                Keycap("拒绝", Modifier.weight(1f), enabled = enabled, background = frost.paper) { submit(Decision.Deny) }
            }
        }
        if (!reachable) Ink("宿主机离线", 11, frost.soft)
        if (busy) Ink("等待设备验证或宿主机回执…", 11, frost.soft)
        error?.let { Ink(it, 11, frost.danger) }
    }
}

@Composable
internal fun BiometricSlider(ticket: HostedId, enabled: Boolean, onComplete: (ApprovalGesture) -> Unit) {
    var offset by remember(ticket, enabled) { mutableFloatStateOf(0f) }
    val complete by rememberUpdatedState(onComplete)
    val density = LocalDensity.current
    BoxWithConstraints(
        Modifier.fillMaxWidth().heightIn(min = 52.dp).background(frost.paper, RoundedCornerShape(28.dp))
            .testTag("biometric-track"),
    ) {
        val end = with(density) { (maxWidth - 52.dp).toPx().coerceAtLeast(0f) }
        Ink(
            "向右滑动到底并通过指纹确认", 12, if (enabled) frost.ink else frost.muted, FontWeight.Medium,
            Modifier.align(Alignment.Center).padding(start = 54.dp, end = 7.dp, top = 5.dp, bottom = 5.dp),
        )
        val position = with(density) { offset.toDp() }
        Box(
            Modifier.align(Alignment.CenterStart).offset(x = 2.dp + position).size(48.dp)
                .testTag("biometric-thumb").semantics {
                    contentDescription = "向右滑动到底并通过指纹确认"
                    if (!enabled) disabled()
                }
                .pointerInput(ticket, enabled, end) {
                    if (enabled && end > 0f) {
                        detectHorizontalDragGestures(
                            onDragStart = { offset = 0f },
                            onDragEnd = {
                                val intent = ApprovalGesture.released(ticket, offset, end)
                                offset = 0f
                                intent?.let(complete)
                            },
                            onDragCancel = { offset = 0f },
                        ) { change, delta ->
                            change.consume()
                            offset = (offset + delta).coerceIn(0f, end)
                        }
                    }
                },
            contentAlignment = Alignment.Center,
        ) {
            Box(
                Modifier.size(40.dp).background(if (enabled) frost.stop else frost.hover, RoundedCornerShape(50)),
                contentAlignment = Alignment.Center,
            ) { FrostIcon(Glyph.Forward, Modifier.size(18.dp), if (enabled) Color.White else frost.muted) }
        }
    }
}
