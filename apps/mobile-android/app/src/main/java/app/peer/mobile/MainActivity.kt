package app.peer.mobile

import android.Manifest
import android.app.Application
import android.os.Bundle
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.fragment.app.FragmentActivity
import com.journeyapps.barcodescanner.ScanContract
import com.journeyapps.barcodescanner.ScanOptions
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob

class PeerApplication : Application() {
    internal val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    internal val hardware by lazy { AndroidHardware(this) }
    internal val grants by lazy { AndroidGrantStore(this) }
    internal val push by lazy { AndroidPush(this, grants) }
    internal val bridge by lazy { UniFfiPeerCoreBridge(this, hardware, grants, scope).also { it.activate() } }
}

class MainActivity : FragmentActivity() {
    private var scanResult: ((String) -> Unit)? = null
    private val scanner = registerForActivityResult(ScanContract()) { result ->
        val callback = scanResult
        scanResult = null
        result.contents?.let { callback?.invoke(it) }
    }
    private val notifications = registerForActivityResult(ActivityResultContracts.RequestPermission()) { }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        val peer = application as PeerApplication
        setContent {
            FrostTheme {
                PeerApp(peer.bridge, scan = { result ->
                    scanResult = result
                    scanner.launch(
                        ScanOptions().setDesiredBarcodeFormats(ScanOptions.QR_CODE)
                            .setPrompt("扫描宿主机配对二维码").setBeepEnabled(false).setOrientationLocked(false),
                    )
                }, enablePush = { host ->
                    if (!notificationsAllowed()) {
                        notifications.launch(Manifest.permission.POST_NOTIFICATIONS)
                        Reply.Failed(Failure.NotificationPermission)
                    } else peer.push.subscribe(host, peer.bridge)
                })
            }
        }
    }

    override fun onStart() {
        super.onStart()
        (application as PeerApplication).hardware.attach(this)
    }

    override fun onStop() {
        (application as PeerApplication).hardware.detach(this)
        super.onStop()
    }
}
