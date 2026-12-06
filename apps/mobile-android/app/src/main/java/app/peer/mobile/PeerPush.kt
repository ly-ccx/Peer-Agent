package app.peer.mobile

import android.Manifest
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder
import androidx.core.app.NotificationCompat
import androidx.core.app.ServiceCompat
import androidx.core.content.ContextCompat
import com.google.firebase.messaging.FirebaseMessaging
import com.google.firebase.messaging.FirebaseMessagingService
import com.google.firebase.messaging.RemoteMessage
import java.security.MessageDigest
import java.util.concurrent.ConcurrentHashMap
import kotlin.coroutines.resume
import kotlinx.coroutines.*
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import okhttp3.HttpUrl.Companion.toHttpUrlOrNull
import okio.ByteString
import uniffi.peer_mobile_ffi.PushSummary
import uniffi.peer_mobile_ffi.decryptPushEnvelopeFfi

internal data class PushNotice(val hostId: String, val title: String, val text: String?)

internal fun decodePush(key: ByteArray, bytes: ByteArray): PushNotice = when (val summary = decryptPushEnvelopeFfi(key, bytes)) {
    is PushSummary.HighRiskApproval -> PushNotice(summary.hostId, "高危审批", null)
    is PushSummary.Approval -> PushNotice(summary.hostId, "审批待处理", summary.summary)
    is PushSummary.Question -> PushNotice(summary.hostId, "有一项提问", summary.summary)
    is PushSummary.Matter -> PushNotice(summary.hostId, "事项更新", summary.summary)
    is PushSummary.Budget -> PushNotice(summary.hostId, "预算提醒", summary.summary)
    is PushSummary.HostFault -> PushNotice(summary.hostId, "宿主机状态", summary.summary)
}

internal class PushInbox(
    private val keyFor: (String) -> ByteArray?,
    private val claim: (String) -> Boolean,
    private val decode: (ByteArray, ByteArray) -> PushNotice = ::decodePush,
) {
    fun receive(host: String, bytes: ByteArray): PushNotice? {
        if (bytes.size !in 29..2047 || !host.matches(Regex("[A-Za-z0-9._-]{1,128}"))) return null
        val key = keyFor(host) ?: return null
        val notice = try { decode(key, bytes) } catch (_: Exception) { return null } finally { key.fill(0) }
        if (notice.hostId != host) return null
        val hash = MessageDigest.getInstance("SHA-256").digest(host.toByteArray(Charsets.US_ASCII) + bytes)
            .joinToString("") { "%02x".format(it) }
        return if (claim(hash)) notice else null
    }
}

internal class AndroidPush(private val context: Context, private val grants: AndroidGrantStore) {
    private val dedup = context.getSharedPreferences("peer.push-receipts.v1", Context.MODE_PRIVATE)
    private val enabled = context.getSharedPreferences("peer.push-opt-in.v1", Context.MODE_PRIVATE)
    private val notifications = context.getSystemService(NotificationManager::class.java)
    private val inbox = PushInbox(::keyFor, ::claim)
    private val routes = ConcurrentHashMap<String, DirectPushRoute>()

    private fun keyFor(host: String): ByteArray? {
        if (!enabled.getBoolean(host, false)) return null
        return try {
            val saved = grants.load()
            try { saved.firstOrNull { it.grant.hostId() == host }?.grant?.exportPushKey() }
            finally { saved.forEach { it.grant.close() } }
        } catch (_: Exception) { null }
    }

    @Synchronized private fun claim(receipt: String): Boolean {
        val now = System.currentTimeMillis()
        val recent = dedup.all.mapNotNull { (id, value) -> (value as? Long)?.let { id to it } }
            .filter { (_, time) -> now - time in 0..(7 * 24 * 60 * 60 * 1000L) }
            .sortedByDescending { it.second }.take(1023)
        if (recent.any { it.first == receipt }) return false
        val write = dedup.edit().clear().putLong(receipt, now)
        recent.forEach { (id, time) -> write.putLong(id, time) }
        return write.commit()
    }

    fun receive(host: String, bytes: ByteArray) {
        if (!notifications.areNotificationsEnabled()) return
        val notice = inbox.receive(host, bytes) ?: return
        notifications.createNotificationChannel(NotificationChannel("peer-updates", "Peer 工作更新", NotificationManager.IMPORTANCE_DEFAULT))
        val open = PendingIntent.getActivity(
            context, 0, Intent(context, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        val notification = NotificationCompat.Builder(context, "peer-updates")
            .setSmallIcon(android.R.drawable.ic_dialog_info).setContentTitle(notice.title)
            .setContentText(notice.text ?: "打开 Peer，在设备上核对并处理")
            .setContentIntent(open).setAutoCancel(true)
            .setVisibility(NotificationCompat.VISIBILITY_PRIVATE).build()
        notifications.notify(UUIDHash.next(), notification)
    }

    suspend fun subscribe(host: String, bridge: PeerCoreBridge): Reply<Unit> {
        val token = firebaseToken()
        return when (val result = bridge.subscribePush(PushSubscription(host, token))) {
            is Reply.Failed -> result
            is Reply.Ok -> {
                if (!enabled.edit().putBoolean(host, true).commit()) return Reply.Failed(Failure.Storage)
                result.value.direct?.let {
                    routes[host] = it
                    try {
                        ContextCompat.startForegroundService(context, Intent(context, DirectKeepAliveService::class.java).putExtra("host", host))
                    } catch (_: IllegalStateException) {
                        routes.remove(host)
                        return Reply.Failed(Failure.Unavailable)
                    }
                }
                Reply.Ok(Unit)
            }
        }
    }

    suspend fun rotate(token: String, bridge: PeerCoreBridge) {
        enabled.all.filterValues { it == true }.keys.forEach { host ->
            bridge.subscribePush(PushSubscription(host, token))
        }
    }

    fun directRoute(host: String): DirectPushRoute? = routes[host]

    private suspend fun firebaseToken(): String? = withTimeoutOrNull(2_000) {
        suspendCancellableCoroutine { continuation ->
            val messaging = runCatching { FirebaseMessaging.getInstance() }.getOrNull()
            if (messaging == null) continuation.resume(null)
            else messaging.token.addOnCompleteListener { task ->
                if (continuation.isActive) continuation.resume(if (task.isSuccessful) task.result else null)
            }
        }
    }

    private object UUIDHash {
        fun next() = java.util.UUID.randomUUID().hashCode()
    }
}

class PeerPushMessagingService : FirebaseMessagingService() {
    override fun onMessageReceived(message: RemoteMessage) {
        val host = message.data["hostId"] ?: return
        val ciphertext = message.data["encryptedEnvelope"]?.takeIf { it.length <= 2732 } ?: return
        val bytes = runCatching { android.util.Base64.decode(ciphertext, android.util.Base64.DEFAULT) }.getOrNull() ?: return
        val peer = application as PeerApplication
        peer.scope.launch { peer.push.receive(host, bytes) }
    }

    override fun onNewToken(token: String) {
        val peer = application as PeerApplication
        peer.scope.launch { peer.push.rotate(token, peer.bridge) }
    }
}

class DirectKeepAliveService : Service() {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val hosts = ConcurrentHashMap<String, Job>()
    private val client = OkHttpClient.Builder().followRedirects(false).followSslRedirects(false)
        .pingInterval(25, java.util.concurrent.TimeUnit.SECONDS).build()

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        val peer = application as PeerApplication
        val host = intent?.getStringExtra("host") ?: run { stopSelf(startId); return START_NOT_STICKY }
        val route = peer.push.directRoute(host) ?: run { stopSelf(startId); return START_NOT_STICKY }
        val endpoint = route.endpoint.takeIf { it.startsWith("wss://") }
            ?.replaceFirst("wss://", "https://")?.toHttpUrlOrNull()
        if (endpoint == null || endpoint.username.isNotEmpty() || endpoint.password.isNotEmpty() || endpoint.fragment != null ||
            route.credential.isBlank() || route.credential.any { it !in '!'..'~' }) {
            stopSelf(startId)
            return START_NOT_STICKY
        }
        val manager = getSystemService(NotificationManager::class.java)
        manager.createNotificationChannel(NotificationChannel("peer-direct", "Peer 直连通知", NotificationManager.IMPORTANCE_LOW))
        val notification: Notification = NotificationCompat.Builder(this, "peer-direct")
            .setSmallIcon(android.R.drawable.ic_dialog_info).setContentTitle("Peer 直连通知已开启")
            .setOngoing(true).setVisibility(NotificationCompat.VISIBILITY_PRIVATE).build()
        ServiceCompat.startForeground(
            this, 410, notification,
            if (Build.VERSION.SDK_INT >= 34) ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE else 0,
        )
        hosts.remove(host)?.cancel()
        hosts[host] = scope.launch {
            val request = Request.Builder().url(endpoint).header("Authorization", "Bearer ${route.credential}").build()
            var backoff = 1_000L
            while (isActive && peer.push.directRoute(host) == route) {
                val closed = CompletableDeferred<Unit>()
                val socket = client.newWebSocket(request, object : WebSocketListener() {
                    override fun onMessage(webSocket: WebSocket, bytes: ByteString) {
                        if (bytes.size in 29..2047) scope.launch { peer.push.receive(host, bytes.toByteArray()) }
                    }
                    override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) { closed.complete(Unit) }
                    override fun onClosed(webSocket: WebSocket, code: Int, reason: String) { closed.complete(Unit) }
                    override fun onClosing(webSocket: WebSocket, code: Int, reason: String) { closed.complete(Unit) }
                })
                try { closed.await() } finally { socket.cancel() }
                delay(backoff)
                backoff = (backoff * 2).coerceAtMost(60_000)
            }
        }
        return START_NOT_STICKY
    }

    override fun onDestroy() {
        scope.cancel()
        client.dispatcher.executorService.shutdown()
        super.onDestroy()
    }
}

internal fun Context.notificationsAllowed(): Boolean = Build.VERSION.SDK_INT < 33 ||
    ContextCompat.checkSelfPermission(this, Manifest.permission.POST_NOTIFICATIONS) == PackageManager.PERMISSION_GRANTED
