package app.nainote.data.account

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import java.io.IOException
import java.security.GeneralSecurityException
import java.security.KeyStore
import java.security.MessageDigest
import java.security.ProviderException
import java.util.UUID
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

internal data class Profile(val id: UUID, val email: String)

// The selected id and labels are available without unlocking a key or contacting the server.
internal class AccountStore(context: Context, origin: String) {
    private val namespace = "nainote-" + MessageDigest.getInstance("SHA-256").digest(origin.toByteArray()).toHexString()
    private val prefs = context.getSharedPreferences(namespace, Context.MODE_PRIVATE)
    private val keys by lazy { KeyStore.getInstance("AndroidKeyStore").apply { load(null) } }
    val profiles get() = prefs.all.mapNotNull { (key, value) ->
        if (key.startsWith("email/")) Profile(UUID.fromString(key.substringAfter('/')), value as String) else null
    }
    val selected get() = prefs.getString("active", null)?.let { id -> profiles.find { it.id.toString() == id } }

    suspend fun <T> onDisk(block: AccountStore.() -> T): T = withContext(Dispatchers.IO) {
        try {
            block(this@AccountStore)
        } catch (e: Exception) {
            if (e !is GeneralSecurityException && e !is ProviderException && e !is SecurityException &&
                e !is IOException && e !is IllegalArgumentException) throw e
            throw AccountError("无法访问系统凭据存储")
        }
    }

    private fun key(id: UUID): SecretKey {
        val alias = "$namespace/$id"
        (keys.getKey(alias, null) as SecretKey?)?.let { return it }
        val generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore")
        generator.init(KeyGenParameterSpec.Builder(alias, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
            .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
            .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE).build())
        return generator.generateKey()
    }

    fun select(profile: Profile?, refresh: String? = null) {
        val edit = prefs.edit().putString("active", profile?.id?.toString())
        if (refresh != null) {
            val id = requireNotNull(profile).id
            val cipher = Cipher.getInstance("AES/GCM/NoPadding")
            cipher.init(Cipher.ENCRYPT_MODE, key(id))
            val blob = cipher.iv + cipher.doFinal(refresh.toByteArray())
            edit.putString("secret/$id", Base64.encodeToString(blob, Base64.NO_WRAP))
                .putString("email/$id", profile.email)
        }
        if (!edit.commit()) throw AccountError("无法保存账号")
    }

    fun secret(id: UUID): String? {
        val saved = prefs.getString("secret/$id", null) ?: return null
        val key = keys.getKey("$namespace/$id", null) ?: return null
        val bytes = Base64.decode(saved, Base64.NO_WRAP)
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.DECRYPT_MODE, key, GCMParameterSpec(128, bytes, 0, 12))
        return cipher.doFinal(bytes, 12, bytes.size - 12).decodeToString()
    }

    fun logout(id: UUID) {
        if (!prefs.edit().remove("active").remove("email/$id").remove("secret/$id").commit()) throw AccountError("无法清除账号")
        keys.deleteEntry("$namespace/$id")
    }
}
