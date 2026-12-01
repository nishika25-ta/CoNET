package com.conet

import android.content.Context
import android.net.wifi.WifiManager

/**
 * Looks for PCs on the cable and Wi-Fi. The screen and the background service share one scanner;
 * it runs while at least one of them wants it.
 */
object Finder {
    private var users = 0
    private var lock: WifiManager.MulticastLock? = null
    private var spec: String? = null

    @Synchronized
    fun start(context: Context) {
        users++
        if (users > 1) return
        // Some devices drop broadcast datagrams unless this lock is held.
        val wifi = context.applicationContext.getSystemService(Context.WIFI_SERVICE) as? WifiManager
        lock = wifi?.createMulticastLock("conet-discovery")?.apply {
            setReferenceCounted(false)
            acquire()
        }
        spec = null
        refresh()
        NativeEngine.startDiscovery()
    }

    @Synchronized
    fun stop() {
        if (users == 0) return
        users--
        if (users > 0) return
        NativeEngine.stopDiscovery()
        lock?.takeIf { it.isHeld }?.release()
        lock = null
    }

    /** Tells the scanner about cable or Wi-Fi coming and going. Call it regularly while searching. */
    @Synchronized
    fun refresh() {
        val now = NetworkUtils.toNativeSpec(NetworkUtils.activeInterfaces())
        if (now != spec) {
            spec = now
            NativeEngine.setDiscoveryInterfaces(now)
        }
    }

    fun found(): List<FoundPc> = FoundPc.parse(NativeEngine.getDiscoveredHosts())

    /** The PC to connect to without asking: a paired one, the cable before Wi-Fi. */
    fun best(store: ConnectionStore, pcs: List<FoundPc> = found()): FoundPc? {
        val paired = pcs.filter { store.hasCredentialFor(it.hostId) }
        return paired.firstOrNull { it.isCable } ?: paired.firstOrNull()
    }
}
