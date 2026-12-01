package com.conet

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Color
import android.view.Gravity
import android.view.View
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import com.conet.Ui.Look
import com.conet.Ui.MATCH
import com.conet.Ui.WRAP

enum class PressureCurve(val label: String, val gamma: Float) {
    SOFT("Soft", 0.65f),
    NORMAL("Normal", 1.0f),
    FIRM("Firm", 1.35f),
    HARD("Hard", 1.8f)
}

enum class BarrelButton(val label: String) {
    RIGHT_CLICK("Right click"),
    ERASER("Eraser")
}

enum class TouchMode(val label: String) {
    TOUCH("Touch"),
    SCROLL("Scroll"),
    PEN_ONLY("Pen only")
}

/** What the panel changes. Implemented by the display screen. */
interface SessionControls {
    fun setRate(hz: Int)
    fun setTouch(mode: TouchMode)
    fun setCurve(curve: PressureCurve)
    fun setBarrel(button: BarrelButton)
    fun setInk(on: Boolean)
    fun setPinch(on: Boolean)
    fun setKeyBar(on: Boolean)
    fun redraw()
    fun leave()
    fun key(code: Int, action: Int, modifiers: Int)
}

/** The tab at the right edge, the panel it opens, and the key bar. */
@SuppressLint("ViewConstructor")
class SessionPanel(context: Context, private val store: ConnectionStore, private val on: SessionControls, rates: List<Int>) : FrameLayout(context) {
    private val t = Theme.of(context)
    private val shown = rates
    private val handle: View
    private val panel: View
    private val scrim: View
    private val status: TextView
    private val rate: Segments
    private val keys: View
    private val held = HashMap<Int, TextView>()

    val isOpen get() = panel.visibility == VISIBLE

    init {
        val d = { v: Number -> Ui.dp(context, v) }

        keys = buildKeys()
        addView(keys, LayoutParams(WRAP, WRAP, Gravity.START or Gravity.CENTER_VERTICAL).apply { marginStart = d(12) })

        // Small to look at, wide enough to hit.
        handle = FrameLayout(context).apply {
            contentDescription = "Open the CoNET panel"
            isClickable = true
            isFocusable = true
            setOnClickListener { open() }
            val pill = LinearLayout(context).apply {
                gravity = Gravity.CENTER
                background = Ui.round(context, Color.argb(170, 0x15, 0x18, 0x1C), 12)
                addView(Ui.icon(context, R.drawable.ic_chevron, Color.WHITE, 20))
            }
            addView(pill, LayoutParams(d(26), d(72), Gravity.END or Gravity.CENTER_VERTICAL).apply { marginEnd = d(6) })
        }
        addView(handle, LayoutParams(d(44), d(104), Gravity.END or Gravity.CENTER_VERTICAL))

        scrim = View(context).apply {
            setBackgroundColor(Color.argb(110, 0x0B, 0x0E, 0x14))
            visibility = GONE
            alpha = 0f
            contentDescription = "Close the panel"
            setOnClickListener { close() }
        }
        addView(scrim, LayoutParams(MATCH, MATCH))

        val body = Ui.column(context).apply { setPadding(d(26), d(24), d(26), d(24)) }
        val top = Ui.row(context)
        status = Ui.text(context, "", 14f, t.dim)
        top.addView(Ui.column(context).apply {
            addView(Ui.text(context, "This session", 21f, bold = true))
            addView(status, Ui.lp(top = d(3)))
        }, Ui.lp(0, WRAP, 1f))
        top.addView(Ui.button(context, "Close") { close() })
        body.addView(top)

        fun section(label: String) = body.addView(Ui.text(context, label, 14f, t.dim, bold = true), Ui.lp(top = d(20)))
        fun segments(labels: List<String>, selected: Int, pick: (Int) -> Unit) =
            Segments(context, labels, selected, pick).also { body.addView(it, Ui.lp(top = d(8))) }

        section("Refresh rate")
        rate = segments(shown.map { it.toString() }, -1) { on.setRate(shown[it]) }
        section("Fingers")
        segments(TouchMode.entries.map { it.label }, store.touchMode.ordinal) { on.setTouch(TouchMode.entries[it]) }
        section("Pen pressure")
        segments(PressureCurve.entries.map { it.label }, store.curve.ordinal) { on.setCurve(PressureCurve.entries[it]) }
        section("Pen button")
        segments(BarrelButton.entries.map { it.label }, store.barrel.ordinal) { on.setBarrel(BarrelButton.entries[it]) }

        fun switch(label: String, initial: Boolean, first: Boolean = false, change: (Boolean) -> Unit) {
            if (!first) body.addView(Ui.rule(context))
            body.addView(SwitchRow(context, label, "", initial) { change(it); true }, Ui.lp(top = if (first) d(14) else 0))
        }
        switch("Trail under the pen", store.ink, first = true) { on.setInk(it) }
        switch("Pinch to zoom", store.pinchZoom) { on.setPinch(it) }
        switch("Key bar", store.keyBar) {
            on.setKeyBar(it)
            showKeys(it)
        }
        val ends = Ui.row(context)
        ends.addView(Ui.button(context, "Redraw picture") {
            on.redraw()
            close()
        }, Ui.lp(0, d(50), 1f))
        ends.addView(Ui.button(context, "Leave", Look.DANGER) { on.leave() }, Ui.lp(0, d(50), 1f, start = d(12)))
        body.addView(ends, Ui.lp(top = d(16)))

        panel = FrameLayout(context).apply {
            background = Ui.round(context, t.card, 22, t.line)
            clipToOutline = true
            isClickable = true
            visibility = GONE
            elevation = d(16).toFloat()
            addView(ScrollView(context).apply {
                isVerticalScrollBarEnabled = false
                addView(body, LayoutParams(MATCH, WRAP))
            }, LayoutParams(MATCH, WRAP))
        }
        addView(panel, LayoutParams(d(410), WRAP, Gravity.END or Gravity.CENTER_VERTICAL).apply { setMargins(d(14), d(14), d(14), d(14)) })
        showKeys(store.keyBar)
    }

    fun open() {
        scrim.visibility = VISIBLE
        scrim.animate().alpha(1f).setDuration(160).start()
        panel.visibility = VISIBLE
        panel.translationX = Ui.dp(context, 430).toFloat()
        panel.animate().translationX(0f).setDuration(200).setInterpolator(android.view.animation.DecelerateInterpolator(1.6f)).start()
        handle.visibility = GONE
    }

    fun close() {
        scrim.animate().alpha(0f).setDuration(140).withEndAction { scrim.visibility = GONE }.start()
        handle.visibility = VISIBLE
        panel.animate().translationX(Ui.dp(context, 430).toFloat()).setDuration(150).withEndAction { panel.visibility = GONE }.start()
    }

    /** Called while open: the live line, and the rate the PC really uses. */
    fun show(line: String, fps: Int) {
        if (status.text.toString() != line) status.text = line
        rate.select(shown.indexOf(fps))
    }

    fun showKeys(visible: Boolean) {
        keys.visibility = if (visible) VISIBLE else GONE
        if (!visible) releaseKeys()
    }

    /** The PC lets go of held keys when the link drops; the bar must not claim otherwise. */
    fun releaseKeys(send: Boolean = true) {
        for ((code, cell) in held) {
            if (send) on.key(code, NativeEngine.KEY_ACTION_UP, 0)
            paintKey(cell, false)
        }
        held.clear()
    }

    private fun paintKey(cell: TextView, down: Boolean) {
        cell.background = Ui.round(context, if (down) Ui.BRAND else Color.argb(26, 255, 255, 255), 10)
        cell.setTextColor(if (down) Ui.INK else Color.WHITE)
    }

    private fun buildKeys(): View {
        val box = Ui.column(context).apply { setPadding(Ui.dp(context, 6), Ui.dp(context, 4), Ui.dp(context, 6), Ui.dp(context, 8)) }
        fun cell(label: String, press: (TextView) -> Unit) {
            lateinit var view: TextView
            view = Ui.text(context, label, 14.5f, Color.WHITE, bold = true).apply {
                gravity = Gravity.CENTER
                isClickable = true
                isFocusable = true
                setOnClickListener { press(view) }
            }
            paintKey(view, false)
            box.addView(view, LinearLayout.LayoutParams(Ui.dp(context, 76), Ui.dp(context, 48)).apply { topMargin = Ui.dp(context, 4) })
        }
        fun tap(label: String, code: Int, mods: Int = 0) = cell(label) { on.key(code, NativeEngine.KEY_ACTION_TAP, mods) }
        fun hold(label: String, code: Int) = cell(label) { view ->
            val down = held.remove(code) == null
            if (down) held[code] = view
            on.key(code, if (down) NativeEngine.KEY_ACTION_DOWN else NativeEngine.KEY_ACTION_UP, 0)
            paintKey(view, down)
        }
        tap("Undo", NativeEngine.VK_Z, NativeEngine.MOD_CTRL)
        tap("Redo", NativeEngine.VK_Y, NativeEngine.MOD_CTRL)
        hold("Ctrl", NativeEngine.VK_CONTROL)
        hold("Shift", NativeEngine.VK_SHIFT)
        hold("Alt", NativeEngine.VK_MENU)
        hold("Space", NativeEngine.VK_SPACE)
        tap("Brush −", NativeEngine.VK_OEM_4)
        tap("Brush +", NativeEngine.VK_OEM_6)
        tap("Fit", NativeEngine.VK_0, NativeEngine.MOD_CTRL)
        tap("Tab", NativeEngine.VK_TAB)
        return ScrollView(context).apply {
            background = Ui.round(context, Color.argb(225, 0x15, 0x18, 0x1C), 16)
            clipToOutline = true
            isVerticalScrollBarEnabled = false
            addView(box)
        }
    }
}
