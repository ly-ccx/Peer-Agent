package app.peer.mobile

import java.math.BigDecimal
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.update

internal val mac = "mac-studio"
internal val cloud = "cloud-a2"
internal val bot = HostedId(mac, "peer-dev")
internal val codex = Engine(HostedId(mac, "codex"), "Codex CLI", "v0.174.0 · 1 空闲", listOf("gpt-6.2-sol", "gpt-6.2-astra"), available = true)
internal val peer = Engine(HostedId(mac, "peer"), "Peer 内置引擎", "v0.1.0-rc.54", listOf("Peer"), available = true)
internal val open = Engine(HostedId(mac, "opencode"), "OpenCode (ACP)", "v2.4.5", listOf("claude-sonnet"), available = true)
internal val examplePatch = """
    diff --git a/remote_access_rpc/relay.rs b/remote_access_rpc/relay.rs
    --- a/remote_access_rpc/relay.rs
    +++ b/remote_access_rpc/relay.rs
    @@ -10,2 +10,3 @@
    -self.routes.mark_stale(device_id);
    +self.routes.revoke_and_close_now(device_id).await;
    +audit::record_revocation(device_id, elapsed_ms);
     Ok(())
""".trimIndent()

internal class FixtureBridge : PeerCoreBridge {
    private val pearl = Cat(Coat.Pearl)
    private val ginger = Cat(Coat.Ginger, executor = Executor.Codex)
    private val mint = Cat(Coat.Mint, executor = Executor.OpenCode)
    private val base = Thread(
        bot, "peer-dev", "Mac Studio", codex, "gpt-6.2-sol",
        messages = listOf(
            Message("m1", "user", "把远程吊销断线时延压到 50 ms 以内并补回归。", true),
            Message("m2", "bot", "已完成中继路由即时吊销，实测断线 18.49 ms，旧令牌重连被拒。", false),
        ),
        work = listOf(WorkItem("matter", "ADR 155 · 配对回归", "核对中继断线与旧令牌重连")),
        diffs = listOf(DiffArtifact("diff", "remote_access_rpc/relay.rs", examplePatch)),
        run = ActiveRun("run", "attempt", "Codex 正在跑集成测试…"),
    )

    override val state = MutableStateFlow(
        PeerSnapshot(
            colleagues = listOf(
                Colleague(HostedId(mac, "peer"), "Peer", "", "Mac Studio", pinned = true, cats = listOf(pearl)),
                Colleague(bot, "peer-dev", "任务书 #14 待你拍板 · Codex CLI · 已锁定", "Mac Studio", "刚刚", true, true, listOf(ginger)),
                Colleague(HostedId(mac, "ios"), "ios-core", "正在运行 UniFFI 绑定检查 · OpenCode", "Mac Studio", "1m", true, cats = listOf(mint)),
                Colleague(HostedId(mac, "release"), "发版评审群（3）", "Peer：ADR 155 配对测试已通过", "跨宿主机", "4m", cats = listOf(pearl, ginger, mint)),
            ),
            hosts = listOf(
                Host(mac, "Mac Studio", Channel.Lan, 14, "482917", "device", "12%", "274 MB", 2),
                Host(cloud, "云端 A2", Channel.Relay, 64, "110975", "device", "4%", "128 MB", 1),
            ),
            engines = listOf(peer, codex, open, peer.copy(id = HostedId(cloud, "peer"))),
            threads = listOf(base),
            pending = listOf(
                Ticket(HostedId(mac, "mid"), Risk.Medium, "写入文件 remote_access_rpc.rs", "peer-dev · Mac Studio", "Codex CLI", "crates/peer-core-rpc/src/remote_access_rpc.rs", true, Long.MAX_VALUE),
                Ticket(HostedId(cloud, "high"), Risk.High, "删除远程分支并清理历史 Worktree", "发版评审 · 云端 A2", "Codex CLI", "secret command", false, Long.MAX_VALUE),
            ),
            completed = (1..9).map { ClosedTicket(HostedId(mac, "closed-$it"), "审批 $it", "Mac Studio") },
            ledgers = mapOf(mac to listOf(
                LedgerLine("USD", BigDecimal("2.13")), LedgerLine("CNY", BigDecimal("9.27")),
                LedgerLine("USD", BigDecimal("1.20"), true),
            )),
            authenticatedHosts = setOf(mac, cloud),
        ),
    )
    var requests = 0
    var failHandoff: Failure? = null
    var approvalFailure: Failure? = null
    var highApprovals = 0
    override suspend fun startPairing(uri: String) = Reply.Failed(Failure.Unavailable)
    override suspend fun confirmPairing(challenge: PairingChallenge) = Reply.Failed(Failure.Unavailable)
    override fun cancelPairing(id: String) = Unit
    override suspend fun reconnect(hostId: String) = Reply.Failed(Failure.Unavailable)
    override suspend fun enqueue(message: SendMessage) = Reply.Failed(Failure.Unavailable)
    override suspend fun withdraw(message: HostedId) = Reply.Failed(Failure.Unavailable)
    override suspend fun allow(ticket: Ticket, decision: Decision, gesture: ApprovalGesture?): Reply<ApprovalResult> {
        if (ticket.risk == Risk.High) {
            if (gesture?.consume(ticket.id) != true) return Reply.Failed(Failure.Denied)
            highApprovals++
        }
        approvalFailure?.let { return Reply.Failed(it) }
        state.update { snapshot ->
            snapshot.copy(
                pending = snapshot.pending - ticket,
                completed = snapshot.completed + ClosedTicket(ticket.id, ticket.title, "Mac Studio"),
            )
        }
        return Reply.Ok(ApprovalResult("Mac Studio", true))
    }
    override suspend fun stop(thread: HostedId, run: ActiveRun, requestId: String) = Reply.Ok(StopResult.Requested)
    override suspend fun chooseModel(thread: HostedId, engine: HostedId, model: String): Reply<Unit> {
        if (engine != codex.id) return Reply.Failed(Failure.Invalid)
        state.update { it.copy(threads = listOf(base.copy(model = model))) }
        return Reply.Ok(Unit)
    }
    override suspend fun previewHandoff(thread: HostedId, engine: Engine): Reply<HandoffPack> {
        failHandoff?.let { return Reply.Failed(it) }
        return Reply.Ok(HandoffPack("preview", thread, engine, "目标：核对中继吊销回归。保留原对话与产物。"))
    }
    override suspend fun commitHandoff(pack: HandoffPack): Reply<HostedId> {
        requests++
        val created = HostedId(mac, "new-conversation")
        state.update { it.copy(threads = it.threads + Thread(created, "交接后的新会话", "Mac Studio", pack.destination)) }
        return Reply.Ok(created)
    }
    override suspend fun releaseIdle(hostId: String) = Reply.Failed(Failure.Unavailable)
    override suspend fun revoke(hostId: String, deviceId: String) = Reply.Failed(Failure.Unavailable)
    override suspend fun answer(hostId: String, questionId: String, answer: String) = Reply.Failed(Failure.Unavailable)
    override suspend fun subscribePush(subscription: PushSubscription) = Reply.Failed(Failure.Unavailable)
}
