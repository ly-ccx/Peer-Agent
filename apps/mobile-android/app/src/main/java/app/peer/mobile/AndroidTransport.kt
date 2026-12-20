package app.peer.mobile

import android.content.Context
import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo
import java.net.Inet4Address
import java.security.MessageDigest
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicLong
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.channels.Channel as Frames
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withTimeout
import okhttp3.ConnectionSpec
import okhttp3.HttpUrl
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Response
import okhttp3.TlsVersion
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import okhttp3.HttpUrl.Companion.toHttpUrlOrNull
import okio.ByteString
import okio.ByteString.Companion.toByteString
import uniffi.peer_mobile_ffi.Endpoint
import uniffi.peer_mobile_ffi.ForeignHostConnector
import uniffi.peer_mobile_ffi.MobileException
import uniffi.peer_mobile_ffi.RelayRoutingAccess

internal class AndroidTransport(context: Context) : ForeignHostConnector {
    private val nsd = context.getSystemService(NsdManager::class.java)
    private val resolution = Mutex()
    private val sequence = AtomicLong()
    private val sockets = ConcurrentHashMap<ULong, Wire>()
    private val client = OkHttpClient.Builder().followRedirects(false).followSslRedirects(false)
        .connectionSpecs(listOf(ConnectionSpec.CLEARTEXT, ConnectionSpec.Builder(ConnectionSpec.RESTRICTED_TLS)
            .tlsVersions(TlsVersion.TLS_1_3).build()))
        .pingInterval(25, TimeUnit.SECONDS).build()

    override suspend fun dial(hostId: String, endpoint: Endpoint, relay: RelayRoutingAccess?): ULong {
        val url = when (endpoint) {
            is Endpoint.LanMdns -> discover(hostId, endpoint.service)
            is Endpoint.DirectTls -> secureUrl(endpoint.uri)
            is Endpoint.Relay -> secureUrl(endpoint.uri).also { if (it.encodedPath != "/relay") throw MobileException.Authentication() }
        }
        val route = if (endpoint is Endpoint.Relay) {
            val access = relay ?: throw MobileException.Authentication()
            RelayWire(hostId, access.routeId(), access.exportToken())
        } else null
        val wire = Wire(route)
        try {
            wire.socket = client.newWebSocket(Request.Builder().url(url).build(), wire)
            withTimeout(3_000) {
                wire.open.await()
                if (route != null) {
                    if (!wire.socket.send(route.admission().toByteString())) throw MobileException.Offline()
                    if (!wire.frames.receive().contentEquals(byteArrayOf(1))) throw MobileException.Authentication()
                }
            }
            val id = sequence.incrementAndGet().toULong()
            sockets[id] = wire
            return id
        } catch (error: Throwable) {
            wire.dispose()
            throw error
        }
    }

    override suspend fun send(socketId: ULong, frame: ByteArray) {
        val wire = sockets[socketId] ?: throw MobileException.Offline()
        if (!wire.socket.send((wire.route?.wrap(frame) ?: frame).toByteString())) throw MobileException.Offline()
    }

    override suspend fun receive(socketId: ULong): ByteArray {
        val wire = sockets[socketId] ?: throw MobileException.Offline()
        val frame = wire.frames.receiveCatching().getOrNull() ?: throw MobileException.Offline()
        return wire.route?.unwrap(frame) ?: frame
    }

    override fun close(socketId: ULong) { sockets.remove(socketId)?.dispose() }

    private fun secureUrl(uri: String): HttpUrl {
        if (!uri.startsWith("wss://") && !uri.startsWith("https://")) throw MobileException.Authentication()
        val url = uri.replaceFirst("wss://", "https://").toHttpUrlOrNull() ?: throw MobileException.Authentication()
        if (url.username.isNotEmpty() || url.password.isNotEmpty() || url.fragment != null || url.query != null) throw MobileException.Authentication()
        return url
    }

    @Suppress("DEPRECATION")
    private suspend fun discover(hostId: String, service: String): HttpUrl = withTimeout(2_000) {
        if (service.trimEnd('.') != "_peer-daemon._tcp.local") throw MobileException.Authentication()
        val seen = CompletableDeferred<NsdServiceInfo>()
        val listener = object : NsdManager.DiscoveryListener {
            override fun onDiscoveryStarted(serviceType: String) = Unit
            override fun onDiscoveryStopped(serviceType: String) = Unit
            override fun onStartDiscoveryFailed(serviceType: String, errorCode: Int) { seen.completeExceptionally(MobileException.Offline()) }
            override fun onStopDiscoveryFailed(serviceType: String, errorCode: Int) = Unit
            override fun onServiceFound(info: NsdServiceInfo) {
                if (info.serviceName == hostId.take(29)) seen.complete(info)
            }
            override fun onServiceLost(info: NsdServiceInfo) = Unit
        }
        nsd.discoverServices("_peer-daemon._tcp.", NsdManager.PROTOCOL_DNS_SD, listener)
        try {
            val serviceInfo = seen.await()
            val info = resolution.withLock {
                val result = CompletableDeferred<NsdServiceInfo>()
                nsd.resolveService(serviceInfo, object : NsdManager.ResolveListener {
                    override fun onResolveFailed(info: NsdServiceInfo, errorCode: Int) { result.completeExceptionally(MobileException.Offline()) }
                    override fun onServiceResolved(info: NsdServiceInfo) { result.complete(info) }
                })
                result.await()
            }
            val record = info.attributes.entries.associate { (key, value) -> key.lowercase(java.util.Locale.ROOT) to value }
            if (record["hostid"]?.toString(Charsets.UTF_8) != hostId ||
                record["path"]?.toString(Charsets.UTF_8) != "/peer") throw MobileException.Authentication()
            val address = (info.host as? Inet4Address)?.hostAddress ?: throw MobileException.Offline()
            HttpUrl.Builder().scheme("http").host(address).port(info.port).addPathSegment("peer").build()
        } finally {
            runCatching { nsd.stopServiceDiscovery(listener) }
        }
    }

    private class Wire(val route: RelayWire?) : WebSocketListener() {
        lateinit var socket: WebSocket
        val open = CompletableDeferred<Unit>()
        val frames = Frames<ByteArray>(capacity = 4)
        override fun onOpen(webSocket: WebSocket, response: Response) { open.complete(Unit) }
        override fun onMessage(webSocket: WebSocket, bytes: ByteString) {
            if (bytes.size > 4096 || !frames.trySend(bytes.toByteArray()).isSuccess) dispose(webSocket)
        }
        override fun onMessage(webSocket: WebSocket, text: String) { dispose(webSocket) }
        override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) { dispose(webSocket) }
        override fun onClosing(webSocket: WebSocket, code: Int, reason: String) { dispose(webSocket) }
        fun dispose(webSocket: WebSocket? = if (::socket.isInitialized) socket else null) {
            open.completeExceptionally(MobileException.Offline())
            frames.cancel()
            route?.clear()
            webSocket?.cancel()
        }
    }
}

/** The relay's outer routing frame. Noise keys and handshake bytes stay in Rust. */
internal class RelayWire(host: String, device: String, private val secret: ByteArray) {
    private val route = identifier(host) + identifier(device)
    init { require(secret.size == 32) }

    fun admission(): ByteArray = byteArrayOf(1, 4) + route + secret
    fun wrap(ciphertext: ByteArray): ByteArray {
        require(ciphertext.size in 16..3200)
        return byteArrayOf(1) + route + secret + ciphertext
    }
    fun unwrap(frame: ByteArray): ByteArray {
        val expected = byteArrayOf(1) + route + secret
        val bodySize = frame.size - expected.size
        val matched = bodySize in 16..3200 && MessageDigest.isEqual(expected, frame.copyOfRange(0, expected.size))
        expected.fill(0)
        if (!matched) throw MobileException.Authentication()
        return frame.copyOfRange(frame.size - bodySize, frame.size)
    }
    fun clear() { secret.fill(0) }

    private fun identifier(text: String): ByteArray {
        require(text.matches(Regex("[A-Za-z0-9._-]{1,128}")))
        return byteArrayOf(text.length.toByte()) + text.toByteArray(Charsets.US_ASCII)
    }
}
