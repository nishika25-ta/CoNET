package com.conet

import android.Manifest
import android.annotation.SuppressLint
import android.app.Activity
import android.app.Dialog
import android.content.Intent
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.provider.Settings
import android.text.InputFilter
import android.text.InputType
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.view.Window
import android.view.WindowManager
import android.view.inputmethod.EditorInfo
import android.widget.EditText
import android.widget.FrameLayout
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import com.conet.Ui.Look
import com.conet.Ui.MATCH
import com.conet.Ui.WRAP

/**
 * The home screen. It looks for the PC on the cable and Wi-Fi and connects by itself; everything
 * else here is for the first time and for changing things.
 */
@SuppressLint("SetTextI18n")
class ConnectActivity : Activity() {
    private enum class Page(val label: String, val icon: Int) {
        CONNECT("Connect", R.drawable.ic_link),
        PCS("My PCs", R.drawable.ic_monitor),
        SETUP("Setup", R.drawable.ic_sliders)
    }

    private lateinit var store: ConnectionStore
    private lateinit var theme: Theme
    private val handler = Handler(Looper.getMainLooper())
    private var page = Page.CONNECT
    private var dialog: Dialog? = null
    private var afterShow: (() -> Unit)? = null

    // Pieces of the Connect page that change while searching.
    private var headline: TextView? = null
    private var detail: TextView? = null
    private var desk: DeskView? = null
    private var list: LinearLayout? = null
    private var listKey: String? = null
    private var sideStatus: TextView? = null

    /** The user chose to leave: do not pull them straight back in. */
    private var holdOff = false
    private var launching = false
    private var problem: String? = null
    private var searchingSince = 0L

    private val search = object : Runnable {
        override fun run() {
            Finder.refresh()
            render(Finder.found())
            handler.postDelayed(this, 300)
        }
    }

    override fun onCreate(state: Bundle?) {
        super.onCreate(state)
        store = ConnectionStore(this)
        theme = Theme.of(this)
        window.statusBarColor = theme.canvas
        window.navigationBarColor = theme.canvas
        @Suppress("DEPRECATION")
        window.decorView.systemUiVisibility = if (theme.dark) 0 else View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR or View.SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR
        NativeEngine.initNativeLogging()
        page = Page.entries.getOrElse(state?.getInt("page") ?: 0) { Page.CONNECT }
        build()
        take(intent)
        WatchService.apply(this)
    }

    override fun onSaveInstanceState(out: Bundle) {
        super.onSaveInstanceState(out)
        out.putInt("page", page.ordinal)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        take(intent)
    }

    override fun onResume() {
        super.onResume()
        launching = false
        WatchService.visible = true
        searchingSince = System.currentTimeMillis()
        Finder.start(this)
        // Coming back from Settings, the checklist shows what changed there.
        if (page == Page.SETUP) build()
        handler.post(search)
        afterShow?.let { it() }
        afterShow = null
    }

    override fun onPause() {
        super.onPause()
        WatchService.visible = false
        handler.removeCallbacksAndMessages(null)
        Finder.stop()
    }

    override fun onDestroy() {
        dialog?.dismiss()
        super.onDestroy()
    }

    override fun onConfigurationChanged(config: Configuration) {
        super.onConfigurationChanged(config)
        build()
    }

    override fun onRequestPermissionsResult(code: Int, permissions: Array<out String>, results: IntArray) {
        super.onRequestPermissionsResult(code, permissions, results)
        build()
    }

    /** Why the display screen sent us here. Only our own intents count: this activity is exported. */
    private fun take(intent: Intent) {
        if (!InternalIntents.isInternal(intent)) return
        problem = intent.getStringExtra(EXTRA_MESSAGE)?.takeIf { it.isNotEmpty() }
        holdOff = intent.getBooleanExtra(EXTRA_LEFT, false)
        if (page != Page.CONNECT) show(Page.CONNECT)
        val askFor = intent.getStringExtra(EXTRA_PIN_FOR)
        if (askFor != null) {
            val target = Target(
                intent.getStringExtra(EXTRA_HOST) ?: return,
                intent.getIntExtra(EXTRA_PORT, Target.DEFAULT_PORT),
                intent.getStringExtra(EXTRA_NAME) ?: "your PC",
                askFor.ifEmpty { null },
                intent.getBooleanExtra(EXTRA_CABLE, false)
            )
            afterShow = { askPin(target, problem) }
        }
        setIntent(Intent(this, ConnectActivity::class.java))
    }

    // ---------------------------------------------------------------------------------------
    // Frame: sidebar on a wide screen, bar at the bottom on a narrow one
    // ---------------------------------------------------------------------------------------

    private fun dp(v: Number) = Ui.dp(this, v)

    private fun widthDp(): Float = resources.displayMetrics.let { it.widthPixels / it.density }

    private fun show(next: Page) {
        page = next
        build()
    }

    private fun build() {
        headline = null
        detail = null
        desk = null
        list = null
        listKey = null
        sideStatus = null
        val wide = widthDp() >= 720
        val edge = dp(if (wide) 36 else 20)
        val content = Ui.column(this).apply { setPadding(edge, dp(if (wide) 32 else 22), edge, dp(28)) }
        when (page) {
            Page.CONNECT -> connectPage(content)
            Page.PCS -> pcsPage(content)
            Page.SETUP -> setupPage(content)
        }
        val scroll = ScrollView(this).apply {
            isFillViewport = true
            isVerticalScrollBarEnabled = false
            addView(content, ViewGroup.LayoutParams(MATCH, WRAP))
        }
        val panel = FrameLayout(this).apply {
            background = Ui.round(context, theme.panel, 20, theme.line)
            clipToOutline = true
            addView(scroll, FrameLayout.LayoutParams(MATCH, MATCH))
        }
        val root = if (wide) Ui.row(this) else Ui.column(this)
        root.setBackgroundColor(theme.canvas)
        root.fitsSystemWindows = true
        if (wide) {
            val side = Ui.column(this).apply { setPadding(dp(16), dp(22), dp(16), dp(16)) }
            side.addView(brand(), Ui.lp())
            Page.entries.forEachIndexed { i, p ->
                side.addView(Ui.nav(this, p.icon, p.label, p == page, upright = false) { show(p) }, Ui.lp(top = dp(if (i == 0) 26 else 4)))
            }
            side.addView(View(this), Ui.lp(MATCH, 0, 1f))
            sideStatus = Ui.text(this, "Searching", 14f, theme.dim).apply {
                background = Ui.round(context, theme.raised, 14)
                setPadding(dp(16), dp(14), dp(16), dp(14))
            }
            side.addView(sideStatus, Ui.lp())
            root.addView(side, LinearLayout.LayoutParams(dp(230), MATCH))
            root.addView(panel, LinearLayout.LayoutParams(0, MATCH, 1f).apply { setMargins(0, dp(10), dp(12), dp(12)) })
        } else {
            root.addView(brand(), Ui.lp(top = dp(12)).apply { marginStart = dp(20) })
            root.addView(panel, LinearLayout.LayoutParams(MATCH, 0, 1f).apply { setMargins(dp(10), dp(12), dp(10), 0) })
            val bar = Ui.row(this).apply { setPadding(dp(10), dp(6), dp(10), dp(8)) }
            for (p in Page.entries) bar.addView(Ui.nav(this, p.icon, p.label, p == page, upright = true) { show(p) }, Ui.lp(0, WRAP, 1f))
            root.addView(bar)
        }
        setContentView(root)
        render(Finder.found())
    }

    private fun brand(): View = Ui.row(this).apply {
        addView(ImageView(context).apply { setImageResource(R.mipmap.ic_mark) }, LinearLayout.LayoutParams(dp(40), dp(40)))
        addView(Ui.text(context, "CoNET", 22f, bold = true), Ui.lp(WRAP, WRAP, start = dp(12)))
    }

    private fun heading(body: LinearLayout, title: String, note: String) {
        body.addView(Ui.text(this, title, 28f, bold = true))
        body.addView(Ui.text(this, note, 15.5f, theme.dim), Ui.lp(top = dp(4)))
    }

    private fun inCard(body: LinearLayout, top: Int, fill: LinearLayout.() -> Unit) {
        body.addView(Ui.card(this).apply(fill), Ui.lp(top = dp(top)))
    }

    private fun gapRule() = Ui.rule(this) to LinearLayout.LayoutParams(MATCH, dp(1)).apply { setMargins(0, dp(14), 0, dp(14)) }

    // ---------------------------------------------------------------------------------------
    // Connect
    // ---------------------------------------------------------------------------------------

    private fun connectPage(body: LinearLayout) {
        headline = Ui.text(this, "Looking for your PC", 28f, bold = true)
        detail = Ui.text(this, "", 15.5f, theme.dim).apply { accessibilityLiveRegion = View.ACCESSIBILITY_LIVE_REGION_POLITE }
        body.addView(headline)
        body.addView(detail, Ui.lp(top = dp(4)))
        val view = DeskView(this).apply {
            background = Ui.round(context, theme.raised, 18, theme.line)
            minimumHeight = dp(240)
        }
        desk = view
        body.addView(view, LinearLayout.LayoutParams(MATCH, 0, 1f).apply { topMargin = dp(22) })
        val box = Ui.column(this)
        list = box
        body.addView(box, Ui.lp(top = dp(16)))
    }

    private fun render(pcs: List<FoundPc>) {
        val best = Finder.best(store, pcs)
        val cable = NetworkUtils.isUsbTetheringActive()
        // Give the cable a moment to answer before settling for Wi-Fi.
        val settled = best != null && (best.isCable || !cable || System.currentTimeMillis() - searchingSince > 1500)
        if (settled && !holdOff && !launching && WatchService.visible && dialog?.isShowing != true && page == Page.CONNECT) {
            launch(best!!.target(), "")
            return
        }
        val (title, text) = when {
            launching -> "Connecting" to ""
            best != null -> "${best.name} is ready" to "Press Connect to use this tablet as its second screen."
            pcs.isNotEmpty() -> "Found ${pcs.first().name}" to "Pair once, and it connects by itself from then on."
            store.pairedPcs().isEmpty() -> "Let's connect your PC" to "Run CoNET on your PC, then plug in the cable or join the same Wi-Fi."
            cable -> "Cable connected" to "Looking for your PC. Is CoNET running on it?"
            else -> "Looking for your PC" to "Plug in the cable, or join the same Wi-Fi."
        }
        headline?.let { if (it.text.toString() != title) it.text = title }
        detail?.let {
            val line = problem ?: text
            if (it.text.toString() != line) {
                it.text = line
                it.setTextColor(if (problem != null) theme.bad else theme.dim)
            }
        }
        desk?.found = launching || pcs.isNotEmpty()
        sideStatus?.let {
            val s = if (pcs.isEmpty()) "Searching on ${if (cable) "cable" else "Wi-Fi"}" else "${pcs.size} PC${if (pcs.size == 1) "" else "s"} found"
            if (it.text.toString() != s) it.text = s
        }
        fillList(pcs)
    }

    private fun fillList(pcs: List<FoundPc>) {
        val box = list ?: return
        val key = pcs.joinToString { "${it.hostId}${it.ip}${it.isCable}${store.hasCredentialFor(it.hostId)}" }
        if (key == listKey) return
        listKey = key
        box.removeAllViews()
        for (pc in pcs) {
            val paired = store.hasCredentialFor(pc.hostId)
            val icon = if (pc.isCable) R.drawable.ic_usb else R.drawable.ic_wifi
            val note = (if (pc.isCable) "Cable" else "Wi-Fi") + if (paired) ", paired" else ""
            box.addView(pcRow(icon, true, pc.name, note) {
                addView(Ui.button(context, if (paired) "Connect" else "Pair", Look.PRIMARY) {
                    problem = null
                    holdOff = false
                    if (paired) launch(pc.target(), "") else askPin(pc.target(), null)
                })
            }, Ui.lp(top = if (box.childCount == 0) 0 else dp(12)))
        }
        if (pcs.isEmpty()) {
            box.addView(pcRow(R.drawable.ic_wifi, false, "No PC is answering yet", "You can also type the address shown in CoNET on the PC.") {
                addView(Ui.button(context, "Type address") { typeAddress() })
            })
        }
    }

    private fun pcRow(icon: Int, lit: Boolean, title: String, note: String, end: LinearLayout.() -> Unit): View =
        Ui.card(this).apply {
            setPadding(dp(18), dp(14), dp(18), dp(14))
            addView(Ui.row(context).apply {
                addView(Ui.tile(context, icon, lit))
                addView(Ui.lines(context, title, note), Ui.lp(0, WRAP, 1f, start = dp(16)).apply { marginEnd = dp(12) })
                end()
            })
        }

    private fun launch(target: Target, pin: String) {
        launching = true
        startActivity(
            InternalIntents.mark(Intent(this, MainActivity::class.java))
                .putExtra(EXTRA_HOST, target.host)
                .putExtra(EXTRA_PORT, target.port)
                .putExtra(EXTRA_NAME, target.name)
                .putExtra(EXTRA_HOST_ID, target.hostId)
                .putExtra(EXTRA_CABLE, target.isCable)
                .putExtra(MainActivity.EXTRA_PIN, pin)
        )
    }

    private fun typeAddress() = sheet("Type the address", "It is on the Overview page of CoNET on your PC.") { body, close ->
        val address = field("192.168.1.20", InputType.TYPE_CLASS_PHONE)
        val error = Ui.text(this, "", 14f, theme.bad)
        fun go() {
            val ip = address.text.toString().trim()
            val parts = ip.split('.')
            if (parts.size == 4 && parts.all { p -> p.toIntOrNull()?.let { it in 0..255 } == true }) {
                close()
                problem = null
                // Already paired with it? Then it needs no PIN; if not, it asks for one.
                launch(Target(ip, Target.DEFAULT_PORT, ip, null, false), "")
            } else {
                error.text = "That is not an address. It looks like 192.168.1.20."
            }
        }
        address.setOnEditorActionListener { _, _, _ -> go(); true }
        body.addView(address)
        body.addView(error, Ui.lp(top = dp(8)))
        body.addView(Ui.button(this, "Connect to it", Look.PRIMARY) { go() }, Ui.lp(top = dp(10)))
    }

    private fun askPin(target: Target, why: String?) =
        sheet("Pair with ${target.name}", "Press Pair tablet in CoNET on the PC, then type the PIN it shows.", secret = true) { body, close ->
            if (why != null) {
                body.addView(Ui.text(this, why, 14.5f, theme.bad).apply {
                    background = Ui.round(context, theme.raised, 12)
                    setPadding(dp(14), dp(12), dp(14), dp(12))
                }, Ui.lp().apply { bottomMargin = dp(12) })
            }
            val pin = field("000000", InputType.TYPE_CLASS_NUMBER).apply {
                filters = arrayOf(InputFilter.LengthFilter(6))
                textSize = 36f
                gravity = Gravity.CENTER
                letterSpacing = 0.22f
            }
            val error = Ui.text(this, "", 14f, theme.bad)
            fun go() {
                if (pin.text.length == 6) {
                    close()
                    problem = null
                    launch(target, pin.text.toString())
                } else {
                    error.text = "The PIN has six digits."
                }
            }
            pin.setOnEditorActionListener { _, _, _ -> go(); true }
            body.addView(pin)
            body.addView(error, Ui.lp(top = dp(8)))
            body.addView(Ui.button(this, "Pair", Look.PRIMARY) { go() }, Ui.lp(top = dp(10)))
            pin.requestFocus()
            dialog?.window?.setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_STATE_VISIBLE or WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE)
        }

    // ---------------------------------------------------------------------------------------
    // My PCs
    // ---------------------------------------------------------------------------------------

    private fun pcsPage(body: LinearLayout) {
        val pcs = store.pairedPcs()
        heading(body, "My PCs", if (pcs.isEmpty()) "None yet. A PC appears here after you pair with it." else "This tablet connects to these by itself.")
        for ((i, pc) in pcs.withIndex()) {
            body.addView(pcRow(R.drawable.ic_monitor, false, pc.second, "Paired") {
                var sure = false
                lateinit var forget: TextView
                forget = Ui.button(context, "Forget", Look.DANGER) {
                    if (sure) {
                        store.forget(pc.first)
                        build()
                    } else {
                        sure = true
                        forget.text = "Forget it?"
                    }
                }
                addView(forget)
            }, Ui.lp(top = dp(if (i == 0) 22 else 12)))
        }
        body.addView(Ui.button(this, "Pair another PC", if (pcs.isEmpty()) Look.PRIMARY else Look.PLAIN) {
            holdOff = true
            show(Page.CONNECT)
        }, LinearLayout.LayoutParams(WRAP, WRAP).apply { topMargin = dp(20) })
    }

    // ---------------------------------------------------------------------------------------
    // Setup
    // ---------------------------------------------------------------------------------------

    private fun setupPage(body: LinearLayout) {
        heading(body, "Setup", "Do these once, and the second screen comes on when you plug in.")
        val cable = NetworkUtils.isUsbTetheringActive()
        // Android's developer options screen closes itself while they are off, so step 1 comes first.
        val unlocked = Settings.Global.getInt(contentResolver, Settings.Global.DEVELOPMENT_SETTINGS_ENABLED, 0) != 0
        inCard(body, 22) {
            addView(Ui.row(context).apply {
                addView(Ui.tile(context, R.drawable.ic_usb, cable))
                addView(Ui.lines(context, "Cable", "Let USB tethering turn on by itself"), Ui.lp(0, WRAP, 1f, start = dp(16)))
                addView(Ui.badge(context, if (cable) "On now" else "Off now", cable))
            })
            listOf(
                "In Settings, About tablet, tap the version seven times.",
                "In Additional settings, open Developer options.",
                "Set Default USB configuration to USB tethering."
            ).forEachIndexed { i, step ->
                addView(Ui.row(context).apply {
                    val done = i == 0 && unlocked
                    addView(Ui.text(context, if (done) "✓" else "${i + 1}", 13f, if (done) theme.good else theme.brandText, bold = true).apply {
                        gravity = Gravity.CENTER
                        background = Ui.round(context, if (done) theme.goodSoft else theme.brandSoft, 14)
                    }, LinearLayout.LayoutParams(dp(28), dp(28)))
                    addView(Ui.text(context, step, 15f), Ui.lp(0, WRAP, 1f, start = dp(14)))
                }, Ui.lp(top = dp(if (i == 0) 18 else 10)))
            }
            addView(buttons(
                Ui.button(context, if (unlocked) "Open Developer options" else "Open About tablet", Look.PRIMARY) {
                    val about = Intent(Settings.ACTION_DEVICE_INFO_SETTINGS)
                    val settings = Intent(Settings.ACTION_SETTINGS)
                    if (unlocked) openFirst(Intent(Settings.ACTION_APPLICATION_DEVELOPMENT_SETTINGS), about, settings) else openFirst(about, settings)
                },
                Ui.button(context, "Tethering, just now") { NetworkUtils.openUsbTetheringSettings(this@ConnectActivity) }
            ), Ui.lp(top = dp(18)))
        }
        val overlay = Settings.canDrawOverlays(this)
        inCard(body, 16) {
            addView(SwitchRow(context, "Open by itself", "CoNET comes to the front when your PC appears", store.openByItself) { on ->
                store.openByItself = on
                if (on && Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
                    checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
                ) {
                    requestPermissions(arrayOf(Manifest.permission.POST_NOTIFICATIONS), 1)
                }
                WatchService.apply(context)
                true
            })
            gapRule().let { addView(it.first, it.second) }
            addView(Ui.row(context).apply {
                addView(Ui.lines(context, "Display over other apps", "Without it you get a notification to tap instead"), Ui.lp(0, WRAP, 1f).apply { marginEnd = dp(12) })
                if (overlay) {
                    addView(Ui.badge(context, "Allowed", true))
                } else {
                    addView(Ui.button(context, "Allow") {
                        openFirst(Intent(Settings.ACTION_MANAGE_OVERLAY_PERMISSION, Uri.parse("package:$packageName")), appInfo())
                    })
                }
            })
            gapRule().let { addView(it.first, it.second) }
            addView(Ui.row(context).apply {
                addView(Ui.lines(context, "On Xiaomi", "Also allow Autostart, and opening new windows in the background"), Ui.lp(0, WRAP, 1f).apply { marginEnd = dp(12) })
                addView(Ui.button(context, "App settings") { openFirst(appInfo()) })
            })
        }
    }

    private fun appInfo() = Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.parse("package:$packageName"))

    private fun openFirst(vararg intents: Intent) {
        for (i in intents) if (runCatching { startActivity(i) }.isSuccess) return
        sheet("Could not open Settings", "Open the tablet's Settings app yourself.") { _, _ -> }
    }

    // ---------------------------------------------------------------------------------------
    // Pieces
    // ---------------------------------------------------------------------------------------

    private fun buttons(vararg views: View): View {
        val narrow = widthDp() < 520
        val box = if (narrow) Ui.column(this) else Ui.row(this)
        views.forEachIndexed { i, v ->
            box.addView(v, if (narrow) Ui.lp(top = dp(if (i == 0) 0 else 10)) else Ui.lp(WRAP, WRAP, start = dp(if (i == 0) 0 else 12)))
        }
        return box
    }

    private fun field(hint: String, type: Int) = EditText(this).apply {
        this.hint = hint
        inputType = type
        textSize = 19f
        setTextColor(theme.text)
        setHintTextColor(if (theme.dark) 0xFF59616D.toInt() else 0xFFB3BAC4.toInt())
        background = Ui.round(context, theme.raised, 12, theme.lineStrong)
        setPadding(dp(16), dp(14), dp(16), dp(14))
        imeOptions = EditorInfo.IME_ACTION_DONE or EditorInfo.IME_FLAG_NO_EXTRACT_UI
        setSingleLine()
    }

    private fun sheet(title: String, note: String, secret: Boolean = false, fill: (LinearLayout, () -> Unit) -> Unit) {
        if (isFinishing || isDestroyed) return
        dialog?.dismiss()
        val d = Dialog(this)
        dialog = d
        d.requestWindowFeature(Window.FEATURE_NO_TITLE)
        val body = Ui.column(this)
        val box = Ui.column(this).apply {
            setPadding(dp(28), dp(26), dp(28), dp(18))
            background = Ui.round(context, theme.card, 22, theme.line)
        }
        box.addView(Ui.text(this, title, 22f, bold = true))
        box.addView(Ui.text(this, note, 15f, theme.dim), Ui.lp(top = dp(6)))
        box.addView(body, Ui.lp(top = dp(18)))
        box.addView(Ui.button(this, "Close", Look.QUIET) { d.dismiss() }, Ui.lp(top = dp(8)))
        d.setContentView(ScrollView(this).apply { addView(box, FrameLayout.LayoutParams(MATCH, WRAP)) })
        d.window?.apply {
            setBackgroundDrawable(null)
            setGravity(Gravity.CENTER)
            setLayout(minOf(dp(460), resources.displayMetrics.widthPixels - dp(32)), WRAP)
            // The PIN must not end up in a screenshot, a recording or the recents list.
            if (secret) addFlags(WindowManager.LayoutParams.FLAG_SECURE)
        }
        fill(body) { d.dismiss() }
        d.show()
    }

    companion object {
        const val EXTRA_MESSAGE = "message"
        const val EXTRA_LEFT = "left"
        const val EXTRA_PIN_FOR = "pin_for"
        const val EXTRA_HOST = "host"
        const val EXTRA_PORT = "port"
        const val EXTRA_NAME = "name"
        const val EXTRA_HOST_ID = "host_id"
        const val EXTRA_CABLE = "cable"
    }
}
