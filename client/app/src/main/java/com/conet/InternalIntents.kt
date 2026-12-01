package com.conet

import android.content.Intent
import java.security.MessageDigest
import java.security.SecureRandom

/**
 * Marks intents this app sends to its own activities.
 *
 * ConnectActivity must stay exported for the launcher, so any installed app can start it. Without
 * a check, another app could open the PIN dialog for a fake PC, or have CoNET send pen, touch and
 * keys to a PC of its choosing. Extras are honoured only with this per-process random token.
 */
internal object InternalIntents {
    private const val EXTRA_TOKEN = "com.conet.internal_token"

    private val token: String = ByteArray(16).also { SecureRandom().nextBytes(it) }
        .joinToString("") { "%02x".format(it) }

    fun mark(intent: Intent): Intent = intent.putExtra(EXTRA_TOKEN, token)

    /** True only for intents built by [mark] in this process. */
    fun isInternal(intent: Intent?): Boolean {
        val presented = intent?.getStringExtra(EXTRA_TOKEN) ?: return false
        return MessageDigest.isEqual(presented.toByteArray(), token.toByteArray())
    }
}
