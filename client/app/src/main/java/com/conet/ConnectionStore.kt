package com.conet

import android.content.Context
import android.content.SharedPreferences
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import java.security.KeyStore
import java.security.SecureRandom
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/** A PC to connect to, over the cable or Wi-Fi. */
data class Target(val host: String, val port: Int, val name: String, val hostId: String?, val isCable: Boolean) {
    companion object {
        const val DEFAULT_PORT = 59200
    }
}

/** A PC currently announcing itself. */
data class FoundPc(val ip: String, val port: Int, val name: String, val hostId: String, val isCable: Boolean) {
    fun target() = Target(ip, port, name, hostId, isCable)

    companion object {
        /** Parses `NativeEngine.getDiscoveredHosts`: one `ip|port|name|hostId|usb` (or `wifi`) per line. */
        fun parse(snapshot: String): List<FoundPc> = snapshot.lineSequence().mapNotNull { line ->
            val p = line.split('|')
            val port = p.getOrNull(1)?.toIntOrNull()
            if (p.size < 5 || port == null) null else FoundPc(p[0], port, p[2], p[3], p[4] == "usb")
        }.toList()
    }
}

/** Encrypts with a key that lives in the Android Keystore and cannot leave this device. */
object Vault {
    private const val ALIAS = "conet-pairing"
    private const val STORE = "AndroidKeyStore"

    private fun key(): SecretKey {
        val ks = KeyStore.getInstance(STORE).apply { load(null) }
        (ks.getKey(ALIAS, null) as? SecretKey)?.let { return it }
        val spec = KeyGenParameterSpec.Builder(ALIAS, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
            .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
            .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
            .setKeySize(256)
            .build()
        return KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, STORE).apply { init(spec) }.generateKey()
    }

    fun seal(plain: String): String {
        val cipher = Cipher.getInstance("AES/GCM/NoPadding").apply { init(Cipher.ENCRYPT_MODE, key()) }
        val body = cipher.doFinal(plain.toByteArray())
        return Base64.encodeToString(cipher.iv + body, Base64.NO_WRAP)
    }

    /** Null when the text was not sealed here or was changed since. */
    fun open(sealed: String): String? = runCatching {
        val raw = Base64.decode(sealed, Base64.NO_WRAP)
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.DECRYPT_MODE, key(), GCMParameterSpec(128, raw, 0, 12))
        String(cipher.doFinal(raw, 12, raw.size - 12))
    }.getOrNull()
}

/** What this tablet remembers: its identity, the PCs it is paired with, and the user's choices. */
class ConnectionStore(context: Context) {
    private val prefs: SharedPreferences = context.applicationContext.getSharedPreferences("conet", Context.MODE_PRIVATE)

    /** Random per-install identity the PC pairs with (32 hex chars). */
    val clientId: String
        get() = prefs.getString("client_id", null) ?: run {
            val bytes = ByteArray(16).also { SecureRandom().nextBytes(it) }
            bytes.joinToString("") { "%02x".format(it) }.also { prefs.edit().putString("client_id", it).apply() }
        }

    /** `hostIdHex:secretHex` lines, ready for the native layer. */
    val credentials: String
        get() = prefs.getString("credentials", null)?.let(Vault::open) ?: ""

    private fun writeCredentials(lines: List<String>) {
        val e = prefs.edit()
        if (lines.isEmpty()) e.remove("credentials") else e.putString("credentials", Vault.seal(lines.joinToString("\n")))
        e.apply()
    }

    private fun lines() = credentials.lineSequence().filter { it.isNotBlank() }.toList()

    fun hasCredentialFor(hostId: String): Boolean = lines().any { it.startsWith("$hostId:") }

    fun saveCredential(entry: String, pcName: String) {
        val id = entry.substringBefore(':', "")
        if (id.isEmpty()) return
        writeCredentials(lines().filter { !it.startsWith("$id:") } + entry)
        prefs.edit().putString("name_$id", pcName).apply()
    }

    fun forget(hostId: String) {
        writeCredentials(lines().filter { !it.startsWith("$hostId:") })
        prefs.edit().remove("name_$hostId").apply()
    }

    /** Paired PCs as (hostId, name). */
    fun pairedPcs(): List<Pair<String, String>> = lines().map { it.substringBefore(':') }.map { it to (prefs.getString("name_$it", null) ?: "PC") }

    // Choices. Every one survives leaving the app.
    var touchMode: TouchMode
        get() = enum("touch", TouchMode.TOUCH)
        set(v) = put("touch", v)
    var curve: PressureCurve
        get() = enum("curve", PressureCurve.NORMAL)
        set(v) = put("curve", v)
    var barrel: BarrelButton
        get() = enum("barrel", BarrelButton.RIGHT_CLICK)
        set(v) = put("barrel", v)
    var ink: Boolean
        get() = prefs.getBoolean("ink", true)
        set(v) = prefs.edit().putBoolean("ink", v).apply()
    var pinchZoom: Boolean
        get() = prefs.getBoolean("pinch", true)
        set(v) = prefs.edit().putBoolean("pinch", v).apply()
    var keyBar: Boolean
        get() = prefs.getBoolean("keys", false)
        set(v) = prefs.edit().putBoolean("keys", v).apply()

    /** Watch for the PC in the background and open CoNET when it appears. */
    var openByItself: Boolean
        get() = prefs.getBoolean("open_by_itself", false)
        set(v) = prefs.edit().putBoolean("open_by_itself", v).apply()

    private inline fun <reified T : Enum<T>> enum(key: String, default: T): T =
        prefs.getString(key, null)?.let { name -> enumValues<T>().firstOrNull { it.name == name } } ?: default

    private fun put(key: String, value: Enum<*>) = prefs.edit().putString(key, value.name).apply()
}
