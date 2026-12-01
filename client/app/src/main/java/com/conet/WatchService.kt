package com.conet

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.ServiceInfo
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.os.Build
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.SystemClock
import android.provider.Settings
import android.util.Log
import androidx.core.app.NotificationCompat
import androidx.core.content.ContextCompat

/**
 * Opens CoNET when a paired PC appears. It sleeps until the cable or Wi-Fi changes, then looks
 * around for a while, so it costs nearly nothing while nothing happens.
 */
class WatchService : Service() {
    private val handler = Handler(Looper.getMainLooper())
    private lateinit var store: ConnectionStore
    private var searching = false
    private var searchUntil = 0L
    private var cablePlugged = false
    private var networkCallback: ConnectivityManager.NetworkCallback? = null

    private val usb = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            val plugged = intent.getBooleanExtra("connected", false)
            // Fires several times while the cable settles; only a fresh plug counts as new.
            if (plugged && !cablePlugged) left = false
            cablePlugged = plugged
            if (plugged) search(CABLE_SEARCH_MS)
        }
    }

    private val tick = object : Runnable {
        override fun run() {
            if (!searching) return
            // Plugged in means there is power to keep looking; otherwise give up after a while.
            if (!cablePlugged && SystemClock.elapsedRealtime() > searchUntil) {
                endSearch()
                return
            }
            if (!left && !visible) {
                Finder.refresh()
                Finder.best(store)?.let { openFor(it) }
            }
            handler.postDelayed(this, if (SystemClock.elapsedRealtime() < searchUntil) 500 else 3000)
        }
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
        store = ConnectionStore(this)
        val manager = getSystemService(NotificationManager::class.java)
        manager.createNotificationChannel(NotificationChannel(QUIET, "Watching for your PC", NotificationManager.IMPORTANCE_MIN))
        manager.createNotificationChannel(NotificationChannel(FOUND, "Your PC is here", NotificationManager.IMPORTANCE_HIGH))
        val note = watchingNote()
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            startForeground(1, note, ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE)
        } else {
            startForeground(1, note)
        }
        // Sticky, so the current state arrives at once. Sent only by the system.
        ContextCompat.registerReceiver(this, usb, IntentFilter("android.hardware.usb.action.USB_STATE"), ContextCompat.RECEIVER_NOT_EXPORTED)
        val cm = getSystemService(ConnectivityManager::class.java)
        val wifi = NetworkRequest.Builder().addTransportType(NetworkCapabilities.TRANSPORT_WIFI).build()
        networkCallback = object : ConnectivityManager.NetworkCallback() {
            override fun onAvailable(network: Network) {
                handler.post {
                    left = false
                    search(WIFI_SEARCH_MS)
                }
            }
        }.also { cm.registerNetworkCallback(wifi, it) }
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == ACTION_OFF) {
            store.openByItself = false
            stopSelf()
            return START_NOT_STICKY
        }
        return START_STICKY
    }

    private fun search(ms: Long) {
        searchUntil = maxOf(searchUntil, SystemClock.elapsedRealtime() + ms)
        if (searching) return
        searching = true
        Finder.start(this)
        handler.post(tick)
    }

    private fun endSearch() {
        if (!searching) return
        searching = false
        handler.removeCallbacks(tick)
        Finder.stop()
    }

    private fun openFor(pc: FoundPc) {
        left = true // once per plug-in or Wi-Fi arrival
        val open = Intent(this, ConnectActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        // Android lets an app in the background open a screen only with this permission.
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q || Settings.canDrawOverlays(this)) {
            val opened = runCatching { startActivity(open) }
            if (opened.isSuccess) return
            Log.w("CoNET", "Could not open by itself")
        }
        val tap = PendingIntent.getActivity(this, 0, open, PendingIntent.FLAG_IMMUTABLE)
        val note = NotificationCompat.Builder(this, FOUND)
            .setSmallIcon(R.drawable.ic_status)
            .setColor(Ui.INK)
            .setContentTitle("${pc.name} is here")
            .setContentText("Open CoNET to use this tablet as its second screen.")
            .setContentIntent(tap)
            .setAutoCancel(true)
            // Nothing about the PC on a locked screen.
            .setVisibility(NotificationCompat.VISIBILITY_SECRET)
            .build()
        getSystemService(NotificationManager::class.java).notify(2, note)
    }

    private fun watchingNote(): Notification {
        val off = PendingIntent.getService(this, 1, Intent(this, WatchService::class.java).setAction(ACTION_OFF), PendingIntent.FLAG_IMMUTABLE)
        val open = PendingIntent.getActivity(this, 2, Intent(this, ConnectActivity::class.java), PendingIntent.FLAG_IMMUTABLE)
        return NotificationCompat.Builder(this, QUIET)
            .setSmallIcon(R.drawable.ic_status)
            .setColor(Ui.INK)
            .setContentTitle("Watching for your PC")
            .setContentIntent(open)
            .addAction(0, "Turn off", off)
            .setOngoing(true)
            .setVisibility(NotificationCompat.VISIBILITY_SECRET)
            .build()
    }

    override fun onDestroy() {
        endSearch()
        runCatching { unregisterReceiver(usb) }
        networkCallback?.let { cb -> runCatching { getSystemService(ConnectivityManager::class.java).unregisterNetworkCallback(cb) } }
        super.onDestroy()
    }

    companion object {
        private const val QUIET = "watching"
        private const val FOUND = "found"
        private const val ACTION_OFF = "com.conet.WATCH_OFF"
        private const val CABLE_SEARCH_MS = 60_000L
        private const val WIFI_SEARCH_MS = 40_000L

        /** A CoNET screen is in front; nothing to open. */
        @Volatile
        var visible = false

        /** The user left, or we already opened for this arrival: stay away until the next one. */
        @Volatile
        var left = false

        fun apply(context: Context) {
            val intent = Intent(context, WatchService::class.java)
            if (ConnectionStore(context).openByItself) {
                runCatching { ContextCompat.startForegroundService(context, intent) }
            } else {
                context.stopService(intent)
            }
        }
    }
}

/** Starts watching again after a restart or an update. */
class BootReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        if (intent.action == Intent.ACTION_BOOT_COMPLETED || intent.action == Intent.ACTION_MY_PACKAGE_REPLACED) {
            WatchService.apply(context)
        }
    }
}
