package app.peer.mobile

import java.util.UUID
import androidx.activity.compose.PredictiveBackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch

private enum class ConversationSheet { Work, Engines, Models, Handoff, Threads }

@Composable
fun ConversationScreen(
    snapshot: PeerSnapshot, thread: Thread?, bridge: PeerCoreBridge, openThread: (HostedId) -> Unit,
) {
    val threadStates = rememberSaveableStateHolder()
    threadStates.SaveableStateProvider(listOf(thread?.id?.hostId, thread?.id?.id).joinToString("|")) {
        ThreadContent(snapshot, thread, bridge, openThread)
    }
}

@Composable
private fun ThreadContent(
    snapshot: PeerSnapshot, thread: Thread?, bridge: PeerCoreBridge, openThread: (HostedId) -> Unit,
) {
    val scope = rememberCoroutineScope()
    var sheet by remember { mutableStateOf<ConversationSheet?>(null) }
    var draft by rememberSaveable(stateSaver = TextFieldValue.Saver) { mutableStateOf(TextFieldValue()) }
    var chosenEngine by rememberSaveable { mutableStateOf<String?>(null) }
    var chosenModel by rememberSaveable { mutableStateOf<String?>(null) }
    var draftMutationId by rememberSaveable { mutableStateOf<String?>(null) }
    var draftEngineId by rememberSaveable { mutableStateOf<String?>(null) }
    var draftModel by rememberSaveable { mutableStateOf<String?>(null) }
    fun updateDraft(next: TextFieldValue) {
        if (next.text != draft.text) {
            draftMutationId = null
            draftEngineId = null
            draftModel = null
        }
        draft = next
    }
    var destination by remember { mutableStateOf<Engine?>(null) }
    var preview by remember { mutableStateOf<HandoffPack?>(null) }
    var previewJob by remember { mutableStateOf<Job?>(null) }
    var loadingPreview by remember { mutableStateOf(false) }
    var handoffBusy by remember { mutableStateOf(false) }
    var artifactId by rememberSaveable { mutableStateOf<String?>(null) }
    var toolsExpanded by rememberSaveable { mutableStateOf(false) }
    var feedback by remember { mutableStateOf<String?>(null) }
    var sheetFeedback by remember { mutableStateOf<String?>(null) }
    var sending by remember { mutableStateOf(false) }
    var stopBusy by remember { mutableStateOf(false) }
    val stopRequestId = rememberSaveable(thread?.run?.runId, thread?.run?.attemptId) { UUID.randomUUID().toString() }
    var stopReceipt by remember(thread?.run) { mutableStateOf<StopResult?>(null) }
    val engines = engineChoices(thread, snapshot.engines)
    val engine = thread?.lock ?: engines.firstOrNull { it.id.id == chosenEngine }
    val model = if (thread?.lock != null) thread.model else chosenModel
    fun dismissSheet() {
        previewJob?.cancel()
        sheet = null
        sheetFeedback = null
        preview = null
        destination = null
        loadingPreview = false
    }
    fun chooseDestination(next: Engine) {
        val source = thread ?: return
        if (selectEngine(source, next) !is EngineSelection.Handoff) return
        destination = next
        previewJob?.cancel()
        preview = null
        loadingPreview = true
        sheetFeedback = null
        previewJob = scope.launch {
            when (val result = bridge.previewHandoff(source.id, next)) {
                is Reply.Ok -> if (result.value.source == source.id && result.value.destination.id == next.id) {
                    preview = result.value
                } else {
                    sheetFeedback = Failure.Invalid.text
                }
                is Reply.Failed -> sheetFeedback = result.reason.text
            }
            loadingPreview = false
        }
    }

    val hostDiffs = thread?.id?.hostId?.let { snapshot.hostDiffs[it] }.orEmpty()
    val hostWork = thread?.id?.hostId?.let { snapshot.hostWork[it] }.orEmpty()
    val initialBotThread = thread?.let { open ->
        snapshot.colleagues.firstOrNull { it.conversation == open.id }?.id
    }
    val artifact = (thread?.diffs.orEmpty() + hostDiffs).firstOrNull { it.id == artifactId }
    if (artifact != null) {
        NativeDiffScreen(artifact, { artifactId = null }) { file ->
            val text = (draft.text.takeIf(String::isNotBlank)?.plus("\n") ?: "") + "关于 `$file`："
            updateDraft(TextFieldValue(text, androidx.compose.ui.text.TextRange(text.length)))
            artifactId = null
        }
        return
    }

    Column(Modifier.fillMaxSize()) {
        val subtitle = thread?.let { listOfNotNull(it.host, it.lock?.let { lock -> "已锁定 ${lock.label}" }).joinToString(" · ") }
        Header(thread?.title ?: "对话", subtitle) {
            if (snapshot.threads.size > 1 || thread == null && snapshot.threads.isNotEmpty()) {
                Chip("会话", icon = Glyph.Down) { sheet = ConversationSheet.Threads }
                Spacer(Modifier.width(4.dp))
            }
            if (thread != null) Chip("工作现场", icon = Glyph.Work) { sheet = ConversationSheet.Work }
        }
        LazyColumn(
            Modifier.weight(1f).fillMaxWidth(), contentPadding = PaddingValues(horizontal = 16.dp, vertical = 12.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            if (thread == null) item { EmptyBody("配对宿主机后，从同事列表打开对话") }
            thread?.handoffOrigin?.let { origin ->
                if (snapshot.threads.any { it.id == origin }) item("handoff-origin") {
                    Chip("查看交接来源", icon = Glyph.Forward) { openThread(origin) }
                }
            }
            thread?.handoffDestination?.let { destination ->
                if (snapshot.threads.any { it.id == destination }) item("handoff-destination") {
                    Chip("打开交接后的对话", icon = Glyph.Forward) { openThread(destination) }
                }
            }
            items(thread?.messages.orEmpty(), key = { it.id }) { message ->
                Box(Modifier.fillMaxWidth(), contentAlignment = if (message.fromUser) Alignment.CenterEnd else Alignment.CenterStart) {
                    Ink(
                        message.body + if (message.streaming) "\n正在回复…" else "", 13,
                        modifier = Modifier.fillMaxWidth(.88f).background(if (message.fromUser) frost.sunken else frost.hover, RoundedCornerShape(12.dp))
                            .padding(horizontal = 12.dp, vertical = 9.dp),
                    )
                }
            }
            if (thread != null && thread.tools.isNotEmpty()) {
                item("tools") {
                    Column {
                        Chip("工具轨迹（${thread.tools.size}）", icon = Glyph.Down) { toolsExpanded = !toolsExpanded }
                        if (toolsExpanded) thread.tools.forEach { stage -> WorkRow(stage) }
                    }
                }
            }
            items(thread?.diffs.orEmpty(), key = { "diff-${it.id}" }) { diff ->
                DiffPreview(diff) { artifactId = diff.id }
            }
            items(
                snapshot.outbox.filter { entry ->
                    val target = HostedId(entry.id.hostId, entry.targetId)
                    target == thread?.id || target == initialBotThread
                },
                key = { "outbox-${it.id.id}" },
            ) { entry ->
                Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                    Ink("${if (entry.withdrawable) "待发送" else "等待宿主机回执"} · ${entry.text}", modifier = Modifier.weight(1f))
                    if (entry.withdrawable) Chip("撤回") {
                        scope.launch {
                            val result = bridge.withdraw(entry.id)
                            if (result is Reply.Failed) feedback = result.reason.text
                        }
                    }
                }
            }
        }
        thread?.run?.let { run ->
            Row(
                Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 4.dp)
                    .background(frost.dangerWash, RoundedCornerShape(10.dp)).padding(horizontal = 12.dp, vertical = 4.dp),
                verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                Dot(frost.ok)
                Ink(
                    when (stopReceipt) {
                        StopResult.Requested -> "已请求停止，等待宿主机确认"
                        StopResult.Stopped -> "宿主机已确认停止"
                        StopResult.Unknown -> "停止结果未知，请核对工作现场"
                        null -> run.label
                    }, 12, modifier = Modifier.weight(1f),
                )
                Keycap("停止", enabled = !stopBusy && (stopReceipt == null || stopReceipt == StopResult.Unknown), background = frost.stop, ink = androidx.compose.ui.graphics.Color.White) {
                    stopBusy = true
                    scope.launch {
                        try {
                            when (val result = bridge.stop(thread.id, run, stopRequestId)) {
                                is Reply.Ok -> stopReceipt = result.value
                                is Reply.Failed -> feedback = result.reason.text
                            }
                        } finally { stopBusy = false }
                    }
                }
            }
        }
        feedback?.let { Ink(it, 12, frost.soft, modifier = Modifier.padding(horizontal = 16.dp, vertical = 5.dp)) }
        Hair()
        Column(Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 5.dp)) {
            if (thread != null) {
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.SpaceBetween, modifier = Modifier.fillMaxWidth()) {
                    Box(Modifier.weight(1f)) {
                        val label = when {
                            !thread.engineStateKnown -> "等待宿主机提供引擎状态"
                            thread.readOnly -> "只读 · 交接上下文…"
                            thread.lock != null -> "${thread.lock.label} · 已锁定 · 交接上下文…"
                            else -> engine?.label ?: "选择引擎"
                        }
                        ComposerControl(label, enabled = thread.engineStateKnown) {
                            sheetFeedback = null
                            sheet = if (thread.lock != null || thread.readOnly) ConversationSheet.Handoff else ConversationSheet.Engines
                        }
                    }
                    if (thread.engineStateKnown) {
                        ComposerControl(model ?: "选择模型", Glyph.Down, enabled = engine != null) { sheet = ConversationSheet.Models }
                    }
                }
            }
            Row(
                Modifier.fillMaxWidth().background(frost.sunken, RoundedCornerShape(12.dp)).padding(start = 11.dp, end = 3.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                BasicTextField(
                    value = draft, onValueChange = ::updateDraft, modifier = Modifier.weight(1f),
                    enabled = thread != null,
                    textStyle = TextStyle(color = frost.ink, fontSize = 13.sp, lineHeight = 18.sp),
                    cursorBrush = SolidColor(frost.ink), maxLines = 5,
                    decorationBox = { input ->
                        Box(Modifier.padding(vertical = 9.dp)) {
                            if (draft.text.isEmpty()) Ink(thread?.let { "给 ${it.title} 发消息…" } ?: "输入消息", 13, frost.muted)
                            input()
                        }
                    },
                )
                Box(
                    Modifier.size(48.dp).semantics { contentDescription = "发送" }.clickable(
                        enabled = thread != null && !thread.readOnly && draft.text.isNotBlank() && draft.composition == null && !sending,
                        role = Role.Button,
                    ) click@{
                        val source = thread ?: return@click
                        val sent = draft
                        val mutationId = draftMutationId ?: UUID.randomUUID().toString().also {
                            draftMutationId = it
                            draftEngineId = engine?.takeIf { source.lock == null || model != null }?.id?.id
                            draftModel = model
                        }
                        val request = SendMessage(source.id, sent.text, draftEngineId?.let { HostedId(source.id.hostId, it) },
                            draftModel, mutationId)
                        sending = true
                        scope.launch {
                            try {
                                when (val result = bridge.enqueue(request)) {
                                    is Reply.Ok -> {
                                        if (draftMutationId == mutationId) updateDraft(TextFieldValue())
                                        feedback = null
                                    }
                                    is Reply.Failed -> feedback = result.reason.text
                                }
                            } finally { sending = false }
                        }
                    }, contentAlignment = Alignment.Center,
                ) { FrostIcon(Glyph.Send, Modifier.size(17.dp), if (draft.text.isBlank()) frost.muted else frost.ink) }
            }
        }
    }
    when (sheet) {
        null -> Unit
        ConversationSheet.Threads -> FrostSheet("会话", ::dismissSheet) {
            Column(Modifier.heightIn(max = 340.dp).verticalScroll(rememberScrollState())) {
                snapshot.threads.forEach { option ->
                    Keycap(option.title, Modifier.fillMaxWidth()) { dismissSheet(); openThread(option.id) }
                }
            }
        }
        ConversationSheet.Work -> FrostSheet("工作现场", ::dismissSheet) {
            Column(Modifier.heightIn(max = 400.dp).verticalScroll(rememberScrollState())) {
                thread?.work.orEmpty().forEach { WorkRow(it) }
                thread?.diffs.orEmpty().forEach { item ->
                    Keycap(item.title, Modifier.fillMaxWidth()) { artifactId = item.id; dismissSheet() }
                }
                if (hostWork.isNotEmpty() || hostDiffs.isNotEmpty()) {
                    Ink("${thread?.host} · 宿主机产物", 12, frost.soft)
                    hostWork.forEach { WorkRow(it) }
                    hostDiffs.forEach { item ->
                        Keycap(item.title, Modifier.fillMaxWidth()) { artifactId = item.id; dismissSheet() }
                    }
                } else if (thread?.work.isNullOrEmpty() && thread?.diffs.isNullOrEmpty()) {
                    EmptyBody("暂无已同步的事项或产物")
                }
            }
        }
        ConversationSheet.Engines -> FrostSheet("选择引擎", ::dismissSheet) {
            Column(Modifier.heightIn(max = 320.dp).verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                if (engines.isEmpty()) EmptyBody("暂无宿主机已准入的引擎")
                engines.forEach { option ->
                    Keycap(option.label, Modifier.fillMaxWidth()) {
                        if (thread != null && selectEngine(thread, option) is EngineSelection.Choose) {
                            chosenEngine = option.id.id
                            chosenModel = null
                            sheet = ConversationSheet.Models
                        }
                    }
                }
            }
        }
        ConversationSheet.Models -> FrostSheet("选择模型", ::dismissSheet) {
            Column(Modifier.heightIn(max = 320.dp).verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                if (engine?.models.isNullOrEmpty()) EmptyBody("此引擎暂无可选模型")
                engine?.models?.forEach { option ->
                    Keycap(option, Modifier.fillMaxWidth(), primary = option == model) {
                        if (thread?.lock == null) {
                            chosenModel = option
                            dismissSheet()
                        } else scope.launch {
                            when (val result = bridge.chooseModel(thread.id, engine.id, option)) {
                                is Reply.Ok -> dismissSheet()
                                is Reply.Failed -> sheetFeedback = result.reason.text
                            }
                        }
                    }
                }
                sheetFeedback?.let { EmptyBody(it) }
            }
        }
        ConversationSheet.Handoff -> FrostSheet("交接上下文", { if (!handoffBusy) dismissSheet() }) {
            Column(Modifier.heightIn(max = 400.dp).verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                Ink("当前会话锁定 ${thread?.lock?.label.orEmpty()}。请选目标引擎并核对宿主机预览。", 13, frost.soft)
                engines.filter { it.id != thread?.lock?.id }.forEach { option ->
                    Keycap(option.label, Modifier.fillMaxWidth(), primary = option.id == destination?.id, enabled = !handoffBusy) { chooseDestination(option) }
                }
                if (loadingPreview) EmptyBody("正在读取交接预览…")
                sheetFeedback?.let { EmptyBody(it) }
                preview?.let { pack ->
                    Ink("${pack.utf8.toByteArray(Charsets.UTF_8).size} / ${HandoffPack.MAX_BYTES} B", 11, frost.soft)
                    Ink(pack.utf8, mono = true)
                    Keycap("确认交接并开始新对话", Modifier.fillMaxWidth(), primary = true, enabled = !handoffBusy) {
                        handoffBusy = true
                        scope.launch {
                            try {
                                when (val result = bridge.commitHandoff(pack)) {
                                    is Reply.Ok -> {
                                        val created = result.value
                                        if (created.hostId == pack.source.hostId && created != pack.source) {
                                            dismissSheet()
                                            openThread(created)
                                        } else sheetFeedback = Failure.Invalid.text
                                    }
                                    is Reply.Failed -> sheetFeedback = result.reason.text
                                }
                            } finally { handoffBusy = false }
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun ComposerControl(label: String, icon: Glyph? = null, enabled: Boolean = true, onClick: () -> Unit) {
    Row(
        Modifier.heightIn(min = 48.dp).clickable(enabled = enabled, role = Role.Button, onClick = onClick)
            .padding(horizontal = 4.dp), verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(3.dp),
    ) {
        Ink(label, 11, frost.soft, modifier = Modifier.weight(1f, fill = false))
        icon?.let { FrostIcon(it, Modifier.size(12.dp), frost.soft) }
    }
}

@Composable
private fun WorkRow(item: WorkItem) {
    Column(Modifier.padding(vertical = 8.dp)) {
        Ink(item.title, weight = FontWeight.SemiBold)
        Ink(item.detail, 12, frost.soft)
    }
    Hair()
}

@Composable
private fun DiffPreview(artifact: DiffArtifact, open: () -> Unit) {
    val parsed = remember(artifact) { parseDiff(artifact.patch, artifact.title).flatMap { it.lines } }
    val add = parsed.count { it.kind == DiffKind.Added }
    val remove = parsed.count { it.kind == DiffKind.Removed }
    Column(
        Modifier.fillMaxWidth().heightIn(min = 48.dp).clip(RoundedCornerShape(10.dp)).background(frost.sunken).clickable(role = Role.Button, onClick = open),
    ) {
        Row(
            Modifier.fillMaxWidth().heightIn(min = 34.dp).padding(horizontal = 10.dp, vertical = 6.dp),
            horizontalArrangement = Arrangement.spacedBy(6.dp), verticalAlignment = Alignment.CenterVertically,
        ) {
            Ink(artifact.title, 11, frost.soft, modifier = Modifier.weight(1f), mono = true, lines = 1)
            Ink("+$add / -$remove", 11, frost.soft, mono = true)
        }
        Hair()
        parsed.filter { it.kind == DiffKind.Added || it.kind == DiffKind.Removed }.take(3).forEach { line ->
            val added = line.kind == DiffKind.Added
            Ink(
                (if (added) "+ " else "- ") + line.text, 11,
                modifier = Modifier.fillMaxWidth().background(if (added) frost.diffAdd else frost.diffDel).padding(horizontal = 10.dp, vertical = 2.dp),
                mono = true, lines = 1,
            )
        }
    }
}

@Composable
fun NativeDiffScreen(artifact: DiffArtifact, back: () -> Unit, comment: (String) -> Unit) {
    val files = remember(artifact) { parseDiff(artifact.patch, artifact.title) }
    var index by rememberSaveable(artifact.id) { mutableIntStateOf(0) }
    var showFiles by remember { mutableStateOf(false) }
    val file = files.getOrNull(index)
    val wide = androidx.compose.ui.platform.LocalConfiguration.current.orientation == android.content.res.Configuration.ORIENTATION_LANDSCAPE
    PredictiveBackHandler { progress -> progress.collect {}; back() }
    Column(Modifier.fillMaxSize()) {
        Header("Diff 审查", file?.path ?: artifact.title) {
            Chip("返回", icon = Glyph.Back, onClick = back)
            if (files.size > 1) {
                Spacer(Modifier.width(4.dp))
                Chip("文件", icon = Glyph.Down) { showFiles = true }
            }
        }
        key(file?.path) {
            LazyColumn(Modifier.weight(1f).fillMaxWidth(), contentPadding = PaddingValues(horizontal = 16.dp, vertical = 12.dp)) {
                if (file == null) item { EmptyBody("暂无可审查的差异") }
                else if (wide) {
                    items(pairedLines(file.lines)) { (old, new) ->
                        Row {
                            DiffCell(old, Modifier.weight(1f), false)
                            Box(Modifier.width(.5.dp).height(24.dp).background(frost.hair))
                            DiffCell(new, Modifier.weight(1f), true)
                        }
                    }
                } else items(file.lines) { line -> DiffCell(line, Modifier.fillMaxWidth(), null) }
            }
        }
        if (file != null) Keycap("回到对话并评论此文件", Modifier.fillMaxWidth().padding(16.dp), primary = true) { comment(file.path) }
    }
    if (showFiles) FrostSheet("跳转文件", { showFiles = false }) {
        Column(Modifier.heightIn(max = 330.dp).verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(6.dp)) {
            files.forEachIndexed { position, item ->
                Keycap(item.path, Modifier.fillMaxWidth(), primary = position == index) {
                    index = position
                    showFiles = false
                }
            }
        }
    }
}

@Composable
private fun DiffCell(line: DiffLine?, modifier: Modifier, right: Boolean?) {
    val color = when (line?.kind) {
        DiffKind.Added -> frost.diffAdd
        DiffKind.Removed -> frost.diffDel
        DiffKind.Hunk -> frost.sunken
        else -> frost.paper
    }
    Row(modifier.background(color).heightIn(min = 24.dp).padding(4.dp), horizontalArrangement = Arrangement.spacedBy(5.dp)) {
        when (right) {
            null -> {
                Ink(line?.old?.toString().orEmpty(), 11, frost.soft, modifier = Modifier.widthIn(min = 26.dp), mono = true)
                Ink(line?.new?.toString().orEmpty(), 11, frost.soft, modifier = Modifier.widthIn(min = 26.dp), mono = true)
            }
            else -> Ink((if (right) line?.new else line?.old)?.toString().orEmpty(), 11, frost.soft, modifier = Modifier.widthIn(min = 26.dp), mono = true)
        }
        val prefix = when (line?.kind) { DiffKind.Added -> "+ "; DiffKind.Removed -> "- "; else -> "  " }
        Ink(line?.let { prefix + it.text }.orEmpty(), 11, modifier = Modifier.weight(1f), mono = true)
    }
}
