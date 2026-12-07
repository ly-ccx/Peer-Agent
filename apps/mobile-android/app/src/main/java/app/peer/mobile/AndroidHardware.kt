package app.peer.mobile

import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyInfo
import android.security.keystore.KeyProperties
import androidx.biometric.BiometricManager
import androidx.biometric.BiometricPrompt
import androidx.core.content.ContextCompat
import androidx.fragment.app.FragmentActivity
import java.lang.ref.WeakReference
import java.security.KeyFactory
import java.security.KeyPairGenerator
import java.security.KeyStore
import java.security.Signature
import java.security.interfaces.ECPublicKey
import java.security.spec.ECGenParameterSpec
import kotlin.coroutines.resume
import kotlin.coroutines.resumeWithException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.suspendCancellableCoroutine
import uniffi.peer_mobile_ffi.RemoteOperationException
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import uniffi.peer_mobile_ffi.ForeignHardwareKeyStore
import uniffi.peer_mobile_ffi.HardwarePublicKey
import uniffi.peer_mobile_ffi.MobileException

internal class HardwareUnavailable : Exception()
internal class BiometricCancelled : Exception()

internal class AndroidHardware(private val context: Context) : ForeignHardwareKeyStore {
    private val biometricOperation = Mutex()
    @Volatile private var biometricCancelled = false
    @Volatile private var activity = WeakReference<FragmentActivity>(null)
    fun attach(next: FragmentActivity) { activity = WeakReference(next) }
    fun detach(previous: FragmentActivity) { if (activity.get() === previous) activity.clear() }

    fun canUseBiometrics(): Boolean =
        context.packageManager.hasSystemFeature(PackageManager.FEATURE_STRONGBOX_KEYSTORE) &&
            BiometricManager.from(context).canAuthenticate(BiometricManager.Authenticators.BIOMETRIC_STRONG) ==
            BiometricManager.BIOMETRIC_SUCCESS

    @Synchronized
    private fun provision(biometric: Boolean): KeyStore.PrivateKeyEntry {
        if (!context.packageManager.hasSystemFeature(PackageManager.FEATURE_STRONGBOX_KEYSTORE)) throw HardwareUnavailable()
        val alias = if (biometric) "peer.strongbox.biometric.p256.v1" else "peer.strongbox.identity.p256.v1"
        val store = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        if (!store.containsAlias(alias)) {
            val parameters = KeyGenParameterSpec.Builder(alias, KeyProperties.PURPOSE_SIGN or KeyProperties.PURPOSE_VERIFY)
                .setAlgorithmParameterSpec(ECGenParameterSpec("secp256r1"))
                .setDigests(KeyProperties.DIGEST_SHA256)
                .setIsStrongBoxBacked(true)
            if (biometric) {
                parameters.setUserAuthenticationRequired(true).setInvalidatedByBiometricEnrollment(true)
                if (Build.VERSION.SDK_INT >= 30) {
                    parameters.setUserAuthenticationParameters(0, KeyProperties.AUTH_BIOMETRIC_STRONG)
                } else {
                    @Suppress("DEPRECATION")
                    parameters.setUserAuthenticationValidityDurationSeconds(-1)
                }
            }
            KeyPairGenerator.getInstance(KeyProperties.KEY_ALGORITHM_EC, "AndroidKeyStore").apply {
                initialize(parameters.build())
            }.generateKeyPair()
        }
        val entry = store.getEntry(alias, null) as? KeyStore.PrivateKeyEntry ?: throw HardwareUnavailable()
        val keyInfo = KeyFactory.getInstance(entry.privateKey.algorithm, "AndroidKeyStore")
            .getKeySpec(entry.privateKey, KeyInfo::class.java)
        if (Build.VERSION.SDK_INT >= 31) {
            if (keyInfo.securityLevel != KeyProperties.SECURITY_LEVEL_STRONGBOX) throw HardwareUnavailable()
        } else {
            @Suppress("DEPRECATION")
            if (!keyInfo.isInsideSecureHardware) throw HardwareUnavailable()
        }
        return entry
    }

    fun requireIdentity() {
        try { provision(false) } catch (_: Exception) { throw HardwareUnavailable() }
    }

    override fun publicKey(): HardwarePublicKey = ffi { publicKey(provision(false)) }

    override fun sign(challenge: ByteArray): ByteArray = ffi {
        signer(provision(false)).apply { update(challenge) }.sign()
    }

    override fun biometricPublicKey(): HardwarePublicKey? =
        if (!canUseBiometrics()) null else try { publicKey(provision(true)) } catch (_: Exception) { null }

    suspend fun <T> attest(block: suspend () -> T): T = biometricOperation.withLock {
        biometricCancelled = false
        try {
            block()
        } catch (error: RemoteOperationException.BiometricAttestationRequired) {
            if (biometricCancelled) throw BiometricCancelled()
            throw error
        }
    }

    override suspend fun signWithBiometrics(challenge: ByteArray): ByteArray {
        val signature = try {
            withContext(Dispatchers.IO) { signer(provision(true)) }
        } catch (cancelled: kotlinx.coroutines.CancellationException) {
            throw cancelled
        } catch (_: Exception) {
            throw MobileException.Authentication()
        }
        return withContext(Dispatchers.Main.immediate) {
            val owner = activity.get()?.takeUnless { it.isFinishing || it.isDestroyed }
                ?: throw MobileException.Authentication()
            if (!canUseBiometrics()) throw MobileException.Authentication()
            suspendCancellableCoroutine { continuation ->
                val executor = ContextCompat.getMainExecutor(owner)
                val prompt = BiometricPrompt(owner, executor, object : BiometricPrompt.AuthenticationCallback() {
                    override fun onAuthenticationError(errorCode: Int, errString: CharSequence) {
                        if (!continuation.isActive) return
                        biometricCancelled = errorCode == BiometricPrompt.ERROR_USER_CANCELED ||
                            errorCode == BiometricPrompt.ERROR_NEGATIVE_BUTTON || errorCode == BiometricPrompt.ERROR_CANCELED
                        continuation.resumeWithException(MobileException.Authentication())
                    }

                    override fun onAuthenticationSucceeded(result: BiometricPrompt.AuthenticationResult) {
                        if (!continuation.isActive) return
                        val proof = runCatching {
                            check(result.authenticationType == BiometricPrompt.AUTHENTICATION_RESULT_TYPE_BIOMETRIC)
                            val authenticated = checkNotNull(result.cryptoObject?.signature)
                            authenticated.update(challenge)
                            authenticated.sign()
                        }.getOrNull()
                        if (proof == null) continuation.resumeWithException(MobileException.Authentication())
                        else continuation.resume(proof)
                    }
                })
                continuation.invokeOnCancellation { executor.execute { prompt.cancelAuthentication() } }
                val info = BiometricPrompt.PromptInfo.Builder()
                    .setTitle("核对高危审批").setSubtitle("使用设备指纹签署本次决定")
                    .setAllowedAuthenticators(BiometricManager.Authenticators.BIOMETRIC_STRONG)
                    .setNegativeButtonText("取消").build()
                prompt.authenticate(info, BiometricPrompt.CryptoObject(signature))
            }
        }
    }

    private fun signer(entry: KeyStore.PrivateKeyEntry): Signature =
        Signature.getInstance("SHA256withECDSA").apply { initSign(entry.privateKey) }

    private fun publicKey(entry: KeyStore.PrivateKeyEntry): HardwarePublicKey {
        val point = (entry.certificate.publicKey as ECPublicKey).w
        fun pad(value: java.math.BigInteger): ByteArray {
            val magnitude = value.toByteArray()
            val length = minOf(magnitude.size, 32)
            return ByteArray(32).apply { magnitude.copyInto(this, 32 - length, magnitude.size - length) }
        }
        return HardwarePublicKey.P256(byteArrayOf(4) + pad(point.affineX) + pad(point.affineY))
    }

    private inline fun <T> ffi(action: () -> T): T =
        try { action() } catch (_: Exception) { throw MobileException.Authentication() }
}
