package com.thuongtin.gemvoice.link

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/** The Mac this phone is paired with. */
data class Pairing(val id: String, val mac: String, val endpoints: List<Endpoint>, val fingerprint: String, val token: String)

/**
 * Keeps one pairing. The token is sealed with an AES-GCM key that never leaves the
 * Android Keystore; the rest (addresses, pin, names) is not secret.
 */
class PairingStore(context: Context) {
    private val prefs = context.getSharedPreferences("pairing", Context.MODE_PRIVATE)

    fun load(): Pairing? {
        val sealed = prefs.getString(TOKEN, null) ?: return null
        val token = runCatching { open(sealed) }.getOrNull() ?: return null
        val endpoints = prefs.getString(ENDPOINTS, null)?.split(',')?.mapNotNull(Endpoint::parse).orEmpty()
        val fingerprint = prefs.getString(FINGERPRINT, null) ?: return null
        if (endpoints.isEmpty()) return null
        return Pairing(prefs.getString(ID, "").orEmpty(), prefs.getString(MAC, "").orEmpty(), endpoints, fingerprint, token)
    }

    fun save(pairing: Pairing) {
        prefs.edit()
            .putString(ID, pairing.id)
            .putString(MAC, pairing.mac)
            .putString(ENDPOINTS, pairing.endpoints.joinToString(",") { it.authority() })
            .putString(FINGERPRINT, pairing.fingerprint)
            .putString(TOKEN, seal(pairing.token))
            .apply()
    }

    /** Puts the address that answered first, so the next connection tries it first. */
    fun prefer(endpoint: Endpoint) {
        val current = prefs.getString(ENDPOINTS, null)?.split(',')?.mapNotNull(Endpoint::parse) ?: return
        if (current.firstOrNull() == endpoint || endpoint !in current) return
        prefs.edit().putString(ENDPOINTS, (listOf(endpoint) + (current - endpoint)).joinToString(",") { it.authority() }).apply()
    }

    fun clear() {
        prefs.edit().clear().apply()
    }

    private fun key(): SecretKey {
        val store = KeyStore.getInstance(KEYSTORE).apply { load(null) }
        (store.getKey(ALIAS, null) as? SecretKey)?.let { return it }
        val spec = KeyGenParameterSpec.Builder(ALIAS, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
            .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
            .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
            .setKeySize(256)
            .build()
        return KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, KEYSTORE).apply { init(spec) }.generateKey()
    }

    private fun seal(text: String): String {
        val cipher = Cipher.getInstance(CIPHER).apply { init(Cipher.ENCRYPT_MODE, key()) }
        val sealed = cipher.iv + cipher.doFinal(text.toByteArray(Charsets.UTF_8))
        return Base64.encodeToString(sealed, Base64.NO_WRAP)
    }

    private fun open(sealed: String): String {
        val bytes = Base64.decode(sealed, Base64.NO_WRAP)
        val cipher = Cipher.getInstance(CIPHER)
        cipher.init(Cipher.DECRYPT_MODE, key(), GCMParameterSpec(128, bytes, 0, IV_BYTES))
        return String(cipher.doFinal(bytes, IV_BYTES, bytes.size - IV_BYTES), Charsets.UTF_8)
    }

    private companion object {
        const val KEYSTORE = "AndroidKeyStore"
        const val ALIAS = "gemvoice-pairing"
        const val CIPHER = "AES/GCM/NoPadding"
        const val IV_BYTES = 12
        const val ID = "id"
        const val MAC = "mac"
        const val ENDPOINTS = "endpoints"
        const val FINGERPRINT = "fingerprint"
        const val TOKEN = "token"
    }
}
