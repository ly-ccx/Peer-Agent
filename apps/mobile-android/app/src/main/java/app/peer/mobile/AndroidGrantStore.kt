package app.peer.mobile

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec
import org.json.JSONObject
import uniffi.peer_mobile_ffi.MobileGrant
import uniffi.peer_mobile_ffi.importDeviceGrant

internal data class StoredGrant(val grant: MobileGrant, val name: String, val fingerprint: String, val revoked: Boolean)
internal data class StoredGrants(val available: List<StoredGrant>, val unreadable: Boolean)

internal class AndroidGrantStore(context: Context) {
    private val application = context.applicationContext
    private val prefs = application.getSharedPreferences("peer.protected-grants.v1", Context.MODE_PRIVATE)

    @Synchronized fun save(hostId: String, name: String, fingerprint: String, bytes: ByteArray, revoked: Boolean = false) {
        check(hostId.matches(Regex("[A-Za-z0-9._-]{1,128}")))
        val secret = JSONObject().put("name", name).put("fingerprint", fingerprint)
            .put("revoked", revoked).put("grant", Base64.encodeToString(bytes, Base64.NO_WRAP)).toString().toByteArray(Charsets.UTF_8)
        try {
            val cipher = Cipher.getInstance("AES/GCM/NoPadding")
            cipher.init(Cipher.ENCRYPT_MODE, key())
            cipher.updateAAD(hostId.toByteArray(Charsets.UTF_8))
            check(prefs.edit().putString(hostId, Base64.encodeToString(cipher.iv + cipher.doFinal(secret), Base64.NO_WRAP)).commit())
        } finally {
            secret.fill(0)
            bytes.fill(0)
        }
    }

    @Synchronized fun markRevoked(host: String) {
        val entry = load(host) ?: return
        entry.grant.use {
            if (!entry.revoked) save(host, entry.name, entry.fingerprint, it.exportCredential(), revoked = true)
        }
    }

    @Synchronized fun loadAll(): StoredGrants {
        val results = prefs.all.keys.map { host -> runCatching { load(host) } }
        return StoredGrants(results.mapNotNull { it.getOrNull() }, results.any { it.isFailure })
    }

    @Synchronized fun load(host: String): StoredGrant? {
        val value = prefs.getString(host, null) ?: return null
        val data = Base64.decode(value, Base64.NO_WRAP)
        require(data.size > 28)
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.DECRYPT_MODE, key(), GCMParameterSpec(128, data.copyOfRange(0, 12)))
        cipher.updateAAD(host.toByteArray(Charsets.UTF_8))
        val plain = cipher.doFinal(data, 12, data.size - 12)
        return try {
            val entry = JSONObject(plain.toString(Charsets.UTF_8))
            val raw = Base64.decode(entry.getString("grant"), Base64.NO_WRAP)
            try {
                val grant = importDeviceGrant(raw)
                if (grant.hostId() != host) {
                    grant.close()
                    error("Stored grant host mismatch")
                }
                StoredGrant(grant, entry.getString("name"), entry.getString("fingerprint"), entry.optBoolean("revoked"))
            } finally { raw.fill(0) }
        } finally { plain.fill(0) }
    }

    @Synchronized fun deviceId(): String {
        val meta = application.getSharedPreferences("peer.device.v1", Context.MODE_PRIVATE)
        meta.getString("id", null)?.let { return it }
        val id = java.util.UUID.randomUUID().toString()
        check(meta.edit().putString("id", id).commit())
        return id
    }

    private fun key(): SecretKey {
        val store = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        val alias = "peer.grant-wrap.aes.v1"
        (store.getKey(alias, null) as? SecretKey)?.let { return it }
        return KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore").apply {
            init(
                KeyGenParameterSpec.Builder(alias, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
                    .setBlockModes(KeyProperties.BLOCK_MODE_GCM).setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                    .setKeySize(256).build(),
            )
        }.generateKey()
    }
}
