package com.conet

import android.app.Activity
import android.content.Context
import android.content.Intent
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.view.MotionEvent
import android.view.Surface
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.View
import android.view.WindowManager
import android.widget.FrameLayout
import android.widget.Toast
import kotlin.math.abs
import kotlin.math.hypot
import kotlin.math.pow

/** The second screen: the PC's picture, with touch and pen going back to it. */
class MainActivity : Activity(), SurfaceHolder.Callback, View.OnTouchListener, View.OnGenericMotionListener, SessionControls {
    private lateinit var surfaceView: SurfaceView
    private lateinit var ink: InkView
    private lateinit var panel: SessionPanel
    private lateinit var cover: View
    private lateinit var store: ConnectionStore
    private val handler = Handler(Looper.getMainLooper())

    private var target: Target? = null
    private var pinUsed = ""
    private var wifiLock: WifiManager.WifiLock? = null
    private var lastBackPress = 0L
    private var leaving = false
    private var lostAt = 0L
    private var everConnected = false
    private var lookingForCable = false

    private var touchMode = TouchMode.TOUCH
    private val penOnly get() = touchMode == TouchMode.PEN_ONLY
    private var curve = PressureCurve.NORMAL
    private var barrel = BarrelButton.RIGHT_CLICK
    private var pinch = true

    /** The panel's fastest rate at its current size, which the PC's screen runs at too. */
    private val panelFps: Int by lazy {
        @Suppress("DEPRECATION") val display = windowManager.defaultDisplay
        val size = display.mode
        val best = display.supportedModes
            .filter { it.physicalWidth == size.physicalWidth && it.physicalHeight == size.physicalHeight }
            .maxOfOrNull { it.refreshRate } ?: display.refreshRate
        minOf(best + 0.5f, 144f).toInt().coerceAtLeast(60)
    }

    // Client-side viewport: the decoded video is scaled locally, so zoom costs no bandwidth.
    // Input is mapped back through it before it is sent.
    private var zoomScale = 1f
    private var panX = 0f
    private var panY = 0f
    private var scrollPrevY = 0f

    private var uiTouchConsumed = false
    private var twoFingerScrollActive = false
    private var gestureActive = false
    private var gestureNeedsAnchor = false
    private var anchorSpan = 1f
    private var anchorFocusX = 0f
    private var anchorFocusY = 0f
    private var anchorScale = 1f
    private var anchorPanX = 0f
    private var anchorPanY = 0f
    private var gestureStartTime = 0L
    private var gestureTravel = 0f
    private var lastTwoFingerTapTime = 0L

    // ---------------------------------------------------------------------------------------
    // Link
    // ---------------------------------------------------------------------------------------

    private val watch = object : Runnable {
        override fun run() {
            val status = NativeEngine.getConnectionStatus()
            keepNewCredential()
            when (status) {
                NativeEngine.STATUS_CONNECTED -> {
                    if (!everConnected) pinUsed = ""
                    everConnected = true
                    lostAt = 0L
                    cover.visibility = View.GONE
                    moveToCable()
                }
                NativeEngine.STATUS_NEEDS_PIN, NativeEngine.STATUS_AUTH_FAILED, NativeEngine.STATUS_TAKEN_OVER, NativeEngine.STATUS_PAUSED -> {
                    back(status)
                    return
                }
                else -> {
                    panel.releaseKeys(send = false)
                    val now = SystemClock.elapsedRealtime()
                    if (lostAt == 0L) lostAt = now
                    // A short drop heals by itself. After that the waiting screen takes over: it
                    // finds the PC again wherever it reappears, cable or Wi-Fi.
                    if (now - lostAt > if (everConnected) 3500 else 6000) {
                        back(null)
                        return
                    }
                }
            }
            if (panel.isOpen) panel.show(describe(), NativeEngine.getStreamFps())
            handler.postDelayed(this, 250)
        }
    }

    private fun describe(): String {
        val t = target ?: return ""
        val rtt = NativeEngine.getRoundTripLatencyUs()
        val delay = if (rtt > 0) "  ·  ${"%.1f".format(rtt / 1000f)} ms" else ""
        return "${NativeEngine.getHostName().ifEmpty { t.name }}  ·  ${if (t.isCable) "Cable" else "Wi-Fi"}$delay"
    }

    /** On Wi-Fi with the cable plugged in: move over to it, if this PC answers there. */
    private fun moveToCable() {
        val t = target ?: return
        val id = t.hostId
        val wanted = !t.isCable && id != null && NetworkUtils.isUsbTetheringActive()
        if (wanted && !lookingForCable) {
            lookingForCable = true
            Finder.start(this)
        } else if (!wanted && lookingForCable) {
            lookingForCable = false
            Finder.stop()
        }
        if (!lookingForCable) return
        Finder.refresh()
        val pc = Finder.found().firstOrNull { it.isCable && it.hostId == id } ?: return
        lookingForCable = false
        Finder.stop()
        target = pc.target()
        holdWifi()
        start()
    }

    /** A completed pairing hands over the secret once; losing it would mean pairing again. */
    private fun keepNewCredential() {
        val credential = NativeEngine.takeNewCredential()
        if (credential.isEmpty()) return
        store.saveCredential(credential, NativeEngine.getHostName().ifEmpty { target?.name ?: "PC" })
        val id = credential.substringBefore(':')
        target = target?.copy(hostId = id)
        pinUsed = ""
    }

    /** Back to the waiting screen. [status] null means the link was lost or the user left. */
    private fun back(status: Int?, left: Boolean = false) {
        if (leaving) return
        leaving = true
        val t = target
        val message = if (status != null) NativeEngine.getLastError() else null
        val askPin = status == NativeEngine.STATUS_NEEDS_PIN || (status == NativeEngine.STATUS_AUTH_FAILED && pinUsed.isNotEmpty())
        NativeEngine.stopClient()
        WatchService.left = left
        startActivity(
            InternalIntents.mark(Intent(this, ConnectActivity::class.java))
                .addFlags(Intent.FLAG_ACTIVITY_CLEAR_TOP or Intent.FLAG_ACTIVITY_SINGLE_TOP)
                .putExtra(ConnectActivity.EXTRA_MESSAGE, if (status == NativeEngine.STATUS_NEEDS_PIN) null else message)
                // Refused or taken over: connecting again at once would only repeat it. Paused on
                // the PC is different, because the PC goes silent until Connect is pressed there.
                .putExtra(ConnectActivity.EXTRA_LEFT, left || status == NativeEngine.STATUS_AUTH_FAILED || status == NativeEngine.STATUS_TAKEN_OVER)
                .putExtra(ConnectActivity.EXTRA_PIN_FOR, if (askPin && t != null) t.hostId ?: "" else null)
                .putExtra(ConnectActivity.EXTRA_HOST, t?.host)
                .putExtra(ConnectActivity.EXTRA_PORT, t?.port ?: Target.DEFAULT_PORT)
                .putExtra(ConnectActivity.EXTRA_NAME, NativeEngine.getHostName().ifEmpty { t?.name ?: "your PC" })
                .putExtra(ConnectActivity.EXTRA_CABLE, t?.isCable ?: false)
        )
        finish()
    }

    /** Wi-Fi power saving adds tens of milliseconds of jitter, so the radio stays awake on Wi-Fi. */
    private fun holdWifi() {
        wifiLock?.takeIf { it.isHeld }?.release()
        wifiLock = null
        if (target?.isCable != false) return
        val wifi = applicationContext.getSystemService(Context.WIFI_SERVICE) as? WifiManager ?: return
        @Suppress("DEPRECATION")
        val mode = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) WifiManager.WIFI_MODE_FULL_LOW_LATENCY else WifiManager.WIFI_MODE_FULL_HIGH_PERF
        wifiLock = wifi.createWifiLock(mode, "conet-stream").apply {
            setReferenceCounted(false)
            acquire()
        }
    }

    private fun take(intent: Intent): Boolean {
        // Not exported, and checked all the same: no other app may point this screen at a PC.
        if (!InternalIntents.isInternal(intent)) return false
        val host = intent.getStringExtra(ConnectActivity.EXTRA_HOST) ?: return false
        target = Target(
            host,
            intent.getIntExtra(ConnectActivity.EXTRA_PORT, Target.DEFAULT_PORT),
            intent.getStringExtra(ConnectActivity.EXTRA_NAME) ?: host,
            intent.getStringExtra(ConnectActivity.EXTRA_HOST_ID),
            intent.getBooleanExtra(ConnectActivity.EXTRA_CABLE, false)
        )
        pinUsed = intent.getStringExtra(EXTRA_PIN) ?: ""
        intent.removeExtra(EXTRA_PIN)
        leaving = false
        lostAt = 0L
        everConnected = false
        holdWifi()
        start()
        return true
    }

    private fun start() {
        val t = target ?: return
        // The whole panel, cutout included, so the PC's screen has exactly this shape.
        val size = android.util.DisplayMetrics().also {
            @Suppress("DEPRECATION") windowManager.defaultDisplay.getRealMetrics(it)
        }
        NativeEngine.startClient(
            host = t.host,
            port = t.port,
            deviceName = "${Build.MANUFACTURER} ${Build.MODEL}",
            screenWidth = maxOf(size.widthPixels, size.heightPixels),
            screenHeight = minOf(size.widthPixels, size.heightPixels),
            maxRefreshRate = panelFps,
            dpi = resources.displayMetrics.densityDpi,
            supportsStylus = true,
            clientId = store.clientId,
            pin = pinUsed,
            credentials = store.credentials
        )
    }

    // ---------------------------------------------------------------------------------------
    // Screen
    // ---------------------------------------------------------------------------------------

    override fun onCreate(state: Bundle?) {
        super.onCreate(state)
        store = ConnectionStore(this)
        touchMode = store.touchMode
        curve = store.curve
        barrel = store.barrel
        pinch = store.pinchZoom

        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        // Never over the lock screen: whoever picks the tablet up must unlock it to reach the PC.
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            window.attributes = window.attributes.apply {
                layoutInDisplayCutoutMode = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                    WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_ALWAYS
                } else {
                    WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES
                }
                preferredRefreshRate = panelFps.toFloat()
            }
        }
        immersive()
        window.setBackgroundDrawable(android.graphics.drawable.ColorDrawable(Ui.INK))

        surfaceView = SurfaceView(this).apply {
            setZOrderMediaOverlay(true)
            holder.addCallback(this@MainActivity)
            pivotX = 0f
            pivotY = 0f
        }
        ink = InkView(this).apply {
            setOnTouchListener(this@MainActivity)
            setOnGenericMotionListener(this@MainActivity)
            onResetZoom = { resetZoom() }
        }
        ink.ink = store.ink
        cover = FrameLayout(this).apply {
            setBackgroundColor(Ui.INK)
            addView(
                Ui.text(context, "Connecting", 26f, android.graphics.Color.WHITE, bold = true),
                FrameLayout.LayoutParams(Ui.WRAP, Ui.WRAP, android.view.Gravity.CENTER)
            )
        }
        panel = SessionPanel(this, store, this, listOf(60, 90, 120, 144).filter { it <= panelFps })
        val full = { FrameLayout.LayoutParams(Ui.MATCH, Ui.MATCH) }
        setContentView(FrameLayout(this).apply {
            addView(surfaceView, full())
            addView(ink, full())
            addView(cover, full())
            addView(panel, full())
        })
        if (!take(intent)) {
            // Restored by the system without a target: the waiting screen knows what to do.
            startActivity(Intent(this, ConnectActivity::class.java))
            finish()
        }
    }

    private fun immersive() {
        @Suppress("DEPRECATION")
        window.decorView.systemUiVisibility = (View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY or View.SYSTEM_UI_FLAG_FULLSCREEN
            or View.SYSTEM_UI_FLAG_HIDE_NAVIGATION or View.SYSTEM_UI_FLAG_LAYOUT_STABLE
            or View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN or View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION)
    }

    override fun onWindowFocusChanged(focused: Boolean) {
        super.onWindowFocusChanged(focused)
        if (focused) immersive()
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        take(intent)
    }

    @Deprecated("Back is guarded: an edge swipe while drawing must not drop the connection")
    override fun onBackPressed() {
        val now = SystemClock.elapsedRealtime()
        when {
            panel.isOpen -> panel.close()
            now - lastBackPress < BACK_CONFIRM_MS -> back(null, left = true)
            else -> {
                lastBackPress = now
                Toast.makeText(this, "Swipe back again to leave this PC", Toast.LENGTH_SHORT).show()
            }
        }
    }

    override fun onResume() {
        super.onResume()
        WatchService.visible = true
        handler.post(watch)
    }

    override fun onPause() {
        super.onPause()
        WatchService.visible = false
        handler.removeCallbacks(watch)
        panel.releaseKeys()
        keepNewCredential()
    }

    override fun onDestroy() {
        super.onDestroy()
        keepNewCredential()
        if (lookingForCable) Finder.stop()
        wifiLock?.takeIf { it.isHeld }?.release()
        wifiLock = null
        // After `back` the link is already stopped and a new screen may own it.
        if (!leaving) NativeEngine.stopClient()
    }

    private fun askPanelFor(fps: Int) {
        val surface = surfaceView.holder.surface
        // Without this the panel idles at a low rate and the stream is presented unevenly.
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R && surface != null && surface.isValid) {
            runCatching { surface.setFrameRate(fps.toFloat(), Surface.FRAME_RATE_COMPATIBILITY_FIXED_SOURCE) }
        }
    }

    override fun surfaceCreated(holder: SurfaceHolder) {
        askPanelFor(panelFps)
        NativeEngine.setSurface(holder.surface)
    }

    override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) = applyViewport()

    override fun surfaceDestroyed(holder: SurfaceHolder) = NativeEngine.setSurface(null)

    // ---------------------------------------------------------------------------------------
    // Panel
    // ---------------------------------------------------------------------------------------

    override fun setRate(hz: Int) {
        askPanelFor(hz)
        NativeEngine.updateStreamSettings(hz, 0)
    }

    override fun setTouch(mode: TouchMode) {
        touchMode = mode
        store.touchMode = mode
    }

    override fun setCurve(curve: PressureCurve) {
        this.curve = curve
        store.curve = curve
    }

    override fun setBarrel(button: BarrelButton) {
        barrel = button
        store.barrel = button
    }

    override fun setInk(on: Boolean) {
        ink.ink = on
        store.ink = on
    }

    override fun setPinch(on: Boolean) {
        pinch = on
        store.pinchZoom = on
        if (!on) resetZoom()
    }

    override fun setKeyBar(on: Boolean) {
        store.keyBar = on
    }

    override fun redraw() = NativeEngine.requestKeyframe()

    override fun leave() = back(null, left = true)

    override fun key(code: Int, action: Int, modifiers: Int) = NativeEngine.sendKeyEvent(code, action, modifiers)

    private fun applyPressureCurve(raw: Float): Float =
        if (raw <= 0f) 0f else raw.coerceIn(0f, 1f).toDouble().pow(curve.gamma.toDouble()).toFloat()

    // ---------------------------------------------------------------------------------------
    // Viewport (pinch-zoom / pan)
    // ---------------------------------------------------------------------------------------

    /** Screen X on the tablet -> normalized X on the Windows display, through the zoom. */
    private fun toNormX(x: Float, width: Float): Float = (((x - panX) / zoomScale) / width).coerceIn(0f, 1f)

    private fun toNormY(y: Float, height: Float): Float = (((y - panY) / zoomScale) / height).coerceIn(0f, 1f)

    private fun applyViewport() {
        val w = surfaceView.width.toFloat()
        val h = surfaceView.height.toFloat()
        if (w <= 0f || h <= 0f) return

        zoomScale = zoomScale.coerceIn(1f, MAX_ZOOM)
        // Keep the picture covering the whole screen: no black gaps at the edges.
        panX = panX.coerceIn(w - w * zoomScale, 0f)
        panY = panY.coerceIn(h - h * zoomScale, 0f)

        surfaceView.scaleX = zoomScale
        surfaceView.scaleY = zoomScale
        surfaceView.translationX = panX
        surfaceView.translationY = panY

        ink.setViewport(zoomScale, panX, panY)
    }

    private fun resetZoom() {
        zoomScale = 1f
        panX = 0f
        panY = 0f
        ink.clear()
        applyViewport()
    }

    private fun anchorGesture(event: MotionEvent, skipIndex: Int = -1) {
        val idx = twoPointerIndices(event, skipIndex) ?: return
        val (a, b) = idx
        anchorSpan = hypot(event.getX(a) - event.getX(b), event.getY(a) - event.getY(b)).coerceAtLeast(1f)
        anchorFocusX = (event.getX(a) + event.getX(b)) / 2f
        anchorFocusY = (event.getY(a) + event.getY(b)) / 2f
        anchorScale = zoomScale
        anchorPanX = panX
        anchorPanY = panY
        gestureNeedsAnchor = false
    }

    private fun twoPointerIndices(event: MotionEvent, skipIndex: Int): Pair<Int, Int>? {
        var first = -1
        for (i in 0 until event.pointerCount) {
            if (i == skipIndex) continue
            if (first < 0) first = i else return Pair(first, i)
        }
        return null
    }

    private fun updateGesture(event: MotionEvent) {
        if (gestureNeedsAnchor) {
            anchorGesture(event)
            return
        }
        val (a, b) = twoPointerIndices(event, -1) ?: return
        val span = hypot(event.getX(a) - event.getX(b), event.getY(a) - event.getY(b))
        val focusX = (event.getX(a) + event.getX(b)) / 2f
        val focusY = (event.getY(a) + event.getY(b)) / 2f

        gestureTravel = maxOf(
            gestureTravel,
            hypot(focusX - anchorFocusX, focusY - anchorFocusY),
            abs(span - anchorSpan)
        )

        // Keep the content point that was under the fingers' midpoint under it while
        // scaling, and let the midpoint's movement pan the view.
        val newScale = (anchorScale * span / anchorSpan).coerceIn(1f, MAX_ZOOM)
        val contentX = (anchorFocusX - anchorPanX) / anchorScale
        val contentY = (anchorFocusY - anchorPanY) / anchorScale
        zoomScale = newScale
        panX = focusX - contentX * newScale
        panY = focusY - contentY * newScale
        applyViewport()
    }

    private fun endGesture(eventTime: Long) {
        gestureActive = false
        if (zoomScale < 1.05f) resetZoom()

        // Two-finger double-tap resets zoom.
        val density = resources.displayMetrics.density
        val wasTap = eventTime - gestureStartTime < TAP_MAX_MS && gestureTravel < TAP_SLOP_DP * density
        if (wasTap) {
            if (eventTime - lastTwoFingerTapTime < DOUBLE_TAP_MS) {
                resetZoom()
                lastTwoFingerTapTime = 0L
            } else {
                lastTwoFingerTapTime = eventTime
            }
        }
    }

    private fun cancelActiveFinger(event: MotionEvent, index: Int, width: Float, height: Float) {
        val id = event.getPointerId(index)
        val x = event.getX(index)
        val y = event.getY(index)
        ink.sample(id, MotionEvent.ACTION_CANCEL, MotionEvent.TOOL_TYPE_FINGER, x, y, 0f)
        NativeEngine.sendPointerEvent(
            pointerId = id,
            action = 6, // actions::CANCEL
            toolType = MotionEvent.TOOL_TYPE_FINGER,
            normX = toNormX(x, width),
            normY = toNormY(y, height),
            pressure = 0f,
            tiltX = 0f,
            tiltY = 0f,
            buttons = 0,
            timestampUs = event.eventTime * 1000L
        )
    }

    /**
     * Consumes two-finger gestures for local zoom. Returns true when the event must not be
     * forwarded to Windows.
     */
    private fun handleZoomGesture(event: MotionEvent, width: Float, height: Float): Boolean {
        val masked = event.actionMasked

        if (!gestureActive) {
            if (!pinch || masked != MotionEvent.ACTION_POINTER_DOWN || event.pointerCount != 2) {
                return false
            }
            if (event.getToolType(0) != MotionEvent.TOOL_TYPE_FINGER ||
                event.getToolType(1) != MotionEvent.TOOL_TYPE_FINGER) {
                return false
            }

            // The first finger's DOWN already reached Windows: cancel it so the gesture
            // does not turn into a click or drag on the desktop.
            if (!penOnly) {
                val first = if (event.actionIndex == 0) 1 else 0
                cancelActiveFinger(event, first, width, height)
            }

            // Local ink is drawn in screen space; once the picture moves it no longer lines up.
            ink.clear()

            gestureActive = true
            gestureStartTime = event.eventTime
            gestureTravel = 0f
            anchorGesture(event)
            return true
        }

        when (masked) {
            MotionEvent.ACTION_POINTER_DOWN -> anchorGesture(event)
            MotionEvent.ACTION_MOVE -> if (event.pointerCount >= 2) updateGesture(event)
            MotionEvent.ACTION_POINTER_UP -> {
                // Re-anchor on the remaining pair so the view does not jump.
                if (event.pointerCount > 2) anchorGesture(event, event.actionIndex) else gestureNeedsAnchor = true
            }
            MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> endGesture(event.eventTime)
        }
        return true
    }

    // ---------------------------------------------------------------------------------------
    // Input forwarding
    // ---------------------------------------------------------------------------------------

    override fun onTouch(v: View, event: MotionEvent): Boolean {
        v.requestUnbufferedDispatch(event)
        val width = v.width.toFloat()
        val height = v.height.toFloat()
        if (width <= 0f || height <= 0f) return false

        val actionMasked = event.actionMasked

        // Swallow the entire gesture once the overlay UI consumes ACTION_DOWN so trailing
        // MOVE/UP events never leak through to Windows as phantom taps behind the panel.
        if (uiTouchConsumed) {
            if (actionMasked == MotionEvent.ACTION_UP || actionMasked == MotionEvent.ACTION_CANCEL) {
                uiTouchConsumed = false
            }
            return true
        }

        if (actionMasked == MotionEvent.ACTION_DOWN && !gestureActive && !twoFingerScrollActive) {
            if (ink.tap(event.x, event.y)) {
                uiTouchConsumed = true
                return true
            }
        }

        if (touchMode == TouchMode.SCROLL) {
            if (!twoFingerScrollActive && actionMasked == MotionEvent.ACTION_POINTER_DOWN && event.pointerCount >= 2) {
                val isTwoFingers = event.getToolType(0) == MotionEvent.TOOL_TYPE_FINGER &&
                    event.getToolType(1) == MotionEvent.TOOL_TYPE_FINGER
                if (isTwoFingers) {
                    val first = if (event.actionIndex == 0) 1 else 0
                    cancelActiveFinger(event, first, width, height)
                    twoFingerScrollActive = true
                    scrollPrevY = (event.getY(0) + event.getY(1)) / 2f
                    ink.clear()
                    return true
                }
            }
            if (twoFingerScrollActive) {
                when (actionMasked) {
                    MotionEvent.ACTION_POINTER_DOWN -> if (event.pointerCount >= 2) {
                        scrollPrevY = (event.getY(0) + event.getY(1)) / 2f
                    }
                    MotionEvent.ACTION_POINTER_UP -> {
                        // Re-anchor on the remaining pair so lifting one of 3 fingers never jumps.
                        val pair = twoPointerIndices(event, event.actionIndex)
                        if (pair != null) {
                            scrollPrevY = (event.getY(pair.first) + event.getY(pair.second)) / 2f
                        }
                    }
                    MotionEvent.ACTION_MOVE -> if (event.pointerCount >= 2) {
                        val xMid = (event.getX(0) + event.getX(1)) / 2f
                        val yMid = (event.getY(0) + event.getY(1)) / 2f
                        val deltaY = yMid - scrollPrevY
                        if (abs(deltaY) >= 2f) {
                            NativeEngine.sendScrollEventAt(toNormX(xMid, width), toNormY(yMid, height), deltaY / 12f)
                            scrollPrevY = yMid
                        }
                    }
                    MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> twoFingerScrollActive = false
                }
                return true
            }
        }

        if (handleZoomGesture(event, width, height)) {
            return true
        }

        val historySize = event.historySize
        val pointerCount = event.pointerCount

        // 1. Process historical high-rate stylus / touch samples (120Hz - 240Hz digitizer pacing)
        for (h in 0 until historySize) {
            val histTimeUs = event.getHistoricalEventTime(h) * 1000L
            for (p in 0 until pointerCount) {
                val toolType = event.getToolType(p)
                if (penOnly && toolType == MotionEvent.TOOL_TYPE_FINGER) {
                    continue
                }
                val tiltRad = event.getHistoricalAxisValue(MotionEvent.AXIS_TILT, p, h)
                val orientRad = event.getHistoricalAxisValue(MotionEvent.AXIS_ORIENTATION, p, h)
                forwardPointerSample(
                    pointerId = event.getPointerId(p),
                    overlayAction = MotionEvent.ACTION_MOVE,
                    nativeAction = 1, // actions::MOVE
                    toolType = toolType,
                    buttonState = event.buttonState,
                    x = event.getHistoricalX(p, h),
                    y = event.getHistoricalY(p, h),
                    rawPressure = event.getHistoricalPressure(p, h),
                    tiltRad = tiltRad,
                    orientRad = orientRad,
                    width = width,
                    height = height,
                    timestampUs = histTimeUs
                )
            }
        }

        // 2. Process current sample
        val actionIndex = event.actionIndex
        val action = when (actionMasked) {
            MotionEvent.ACTION_DOWN, MotionEvent.ACTION_POINTER_DOWN -> 0 // DOWN
            MotionEvent.ACTION_MOVE -> 1 // MOVE
            MotionEvent.ACTION_UP, MotionEvent.ACTION_POINTER_UP -> 2 // UP
            MotionEvent.ACTION_HOVER_ENTER -> 3 // HOVER_ENTER
            MotionEvent.ACTION_HOVER_MOVE -> 4 // HOVER_MOVE
            MotionEvent.ACTION_HOVER_EXIT -> 5 // HOVER_EXIT
            MotionEvent.ACTION_CANCEL -> 6 // CANCEL (Palm rejection)
            else -> 1 // Default to MOVE
        }

        val eventTimeUs = event.eventTime * 1000L

        for (p in 0 until pointerCount) {
            if ((actionMasked == MotionEvent.ACTION_POINTER_DOWN || actionMasked == MotionEvent.ACTION_POINTER_UP)
                && p != actionIndex) {
                continue
            }

            val toolType = event.getToolType(p)
            if (penOnly && toolType == MotionEvent.TOOL_TYPE_FINGER) {
                continue
            }

            forwardPointerSample(
                pointerId = event.getPointerId(p),
                overlayAction = actionMasked,
                nativeAction = action,
                toolType = toolType,
                buttonState = event.buttonState,
                x = event.getX(p),
                y = event.getY(p),
                rawPressure = event.getPressure(p),
                tiltRad = event.getAxisValue(MotionEvent.AXIS_TILT, p),
                orientRad = event.getAxisValue(MotionEvent.AXIS_ORIENTATION, p),
                width = width,
                height = height,
                timestampUs = eventTimeUs
            )
        }

        if (event.actionMasked == MotionEvent.ACTION_UP) v.performClick()
        return true
    }

    private fun forwardPointerSample(
        pointerId: Int,
        overlayAction: Int,
        nativeAction: Int,
        toolType: Int,
        buttonState: Int,
        x: Float,
        y: Float,
        rawPressure: Float,
        tiltRad: Float,
        orientRad: Float,
        width: Float,
        height: Float,
        timestampUs: Long
    ) {
        val tiltDeg = Math.toDegrees(tiltRad.toDouble()).toFloat()
        val tiltX = (-Math.sin(orientRad.toDouble()) * tiltDeg).toFloat()
        val tiltY = (Math.cos(orientRad.toDouble()) * tiltDeg).toFloat()

        var effectiveToolType = toolType
        var effectiveButtons = buttonState
        val isStylus = toolType == MotionEvent.TOOL_TYPE_STYLUS || toolType == MotionEvent.TOOL_TYPE_ERASER
        val hasBarrel = isStylus && (buttonState and (MotionEvent.BUTTON_STYLUS_PRIMARY or MotionEvent.BUTTON_SECONDARY)) != 0
        if (hasBarrel) {
            when (barrel) {
                BarrelButton.RIGHT_CLICK -> effectiveButtons = 0x02
                BarrelButton.ERASER -> effectiveToolType = MotionEvent.TOOL_TYPE_ERASER
            }
        }

        val pressure = when (effectiveToolType) {
            MotionEvent.TOOL_TYPE_STYLUS -> applyPressureCurve(rawPressure)
            MotionEvent.TOOL_TYPE_FINGER -> {
                if (rawPressure > 0f) rawPressure
                else if (nativeAction == 0 || nativeAction == 1) 1f
                else 0f
            }
            else -> rawPressure
        }

        ink.sample(pointerId, overlayAction, effectiveToolType, x, y, pressure)

        NativeEngine.sendPointerEvent(
            pointerId = pointerId,
            action = nativeAction,
            toolType = effectiveToolType,
            normX = toNormX(x, width),
            normY = toNormY(y, height),
            pressure = pressure,
            tiltX = tiltX,
            tiltY = tiltY,
            buttons = effectiveButtons,
            timestampUs = timestampUs
        )
    }

    override fun onGenericMotion(v: View, event: MotionEvent): Boolean {
        v.requestUnbufferedDispatch(event)
        // Handles stylus hover movement (in-air stylus tracking)
        val actionMasked = event.actionMasked
        if (actionMasked == MotionEvent.ACTION_HOVER_MOVE
            || actionMasked == MotionEvent.ACTION_HOVER_ENTER
            || actionMasked == MotionEvent.ACTION_HOVER_EXIT) {
            val width = v.width.toFloat()
            val height = v.height.toFloat()
            if (width <= 0f || height <= 0f || event.pointerCount == 0) return false

            val toolType = event.getToolType(0)
            if (penOnly && toolType == MotionEvent.TOOL_TYPE_FINGER) {
                return false
            }

            val pointerId = event.getPointerId(0)
            val buttonState = event.buttonState

            if (actionMasked == MotionEvent.ACTION_HOVER_MOVE) {
                for (h in 0 until event.historySize) {
                    forwardPointerSample(
                        pointerId = pointerId,
                        overlayAction = MotionEvent.ACTION_HOVER_MOVE,
                        nativeAction = 4, // actions::HOVER_MOVE
                        toolType = toolType,
                        buttonState = buttonState,
                        x = event.getHistoricalX(0, h),
                        y = event.getHistoricalY(0, h),
                        rawPressure = 0f,
                        tiltRad = event.getHistoricalAxisValue(MotionEvent.AXIS_TILT, 0, h),
                        orientRad = event.getHistoricalAxisValue(MotionEvent.AXIS_ORIENTATION, 0, h),
                        width = width,
                        height = height,
                        timestampUs = event.getHistoricalEventTime(h) * 1000L
                    )
                }
            }

            val action = when (actionMasked) {
                MotionEvent.ACTION_HOVER_ENTER -> 3
                MotionEvent.ACTION_HOVER_MOVE -> 4
                MotionEvent.ACTION_HOVER_EXIT -> 5
                else -> 4
            }

            forwardPointerSample(
                pointerId = pointerId,
                overlayAction = actionMasked,
                nativeAction = action,
                toolType = toolType,
                buttonState = buttonState,
                x = event.x,
                y = event.y,
                rawPressure = 0f,
                tiltRad = event.getAxisValue(MotionEvent.AXIS_TILT, 0),
                orientRad = event.getAxisValue(MotionEvent.AXIS_ORIENTATION, 0),
                width = width,
                height = height,
                timestampUs = event.eventTime * 1000L
            )
            return true
        }
        return false
    }

    companion object {
        const val EXTRA_PIN = "pin"
        private const val BACK_CONFIRM_MS = 2000L
        private const val MAX_ZOOM = 5f
        private const val TAP_MAX_MS = 250L
        private const val DOUBLE_TAP_MS = 400L
        private const val TAP_SLOP_DP = 24f
    }
}
