package com.conet

import android.animation.ValueAnimator
import android.annotation.SuppressLint
import android.content.Context
import android.content.res.ColorStateList
import android.content.res.Configuration
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.LinearGradient
import android.graphics.Paint
import android.graphics.RectF
import android.graphics.Shader
import android.graphics.Typeface
import android.graphics.drawable.ColorDrawable
import android.graphics.drawable.Drawable
import android.graphics.drawable.GradientDrawable
import android.graphics.drawable.RippleDrawable
import android.os.Build
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.view.animation.DecelerateInterpolator
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.TextView

/** One color theme; the same values as the Windows app. */
class Theme(
    val dark: Boolean,
    val canvas: Int,
    val panel: Int,
    val card: Int,
    val raised: Int,
    val line: Int,
    val lineStrong: Int,
    val text: Int,
    val dim: Int,
    val primary: Int,
    val onPrimary: Int,
    val brandSoft: Int,
    val brandText: Int,
    val good: Int,
    val goodSoft: Int,
    val bad: Int
) {
    companion object {
        private fun c(rgb: Int) = rgb or (0xFF shl 24)
        val LIGHT = Theme(
            false, c(0xF1F2F4), c(0xFCFCFD), c(0xFFFFFF), c(0xF6F7F9), c(0xE6E8EC), c(0xD3D7DE), c(0x111418), c(0x5A626D),
            c(0x15181C), c(0xFFFFFF), c(0xFFF5D1), c(0x8A5A00), c(0x0A7A41), c(0xE3F6EB), c(0xC4261D)
        )
        val DARK = Theme(
            true, c(0x0B0C0E), c(0x111316), c(0x171A1E), c(0x1E2126), c(0x262A30), c(0x3A404A), c(0xF3F4F6), c(0xA3ABB7),
            c(0xFFC400), c(0x16130A), c(0x2C2510), c(0xFFD65C), c(0x43CB83), c(0x12291D), c(0xFF7B72)
        )

        fun of(c: Context): Theme {
            val night = c.resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK
            return if (night == Configuration.UI_MODE_NIGHT_YES) DARK else LIGHT
        }
    }
}

/** CoNET's building blocks. */
object Ui {
    const val MATCH = ViewGroup.LayoutParams.MATCH_PARENT
    const val WRAP = ViewGroup.LayoutParams.WRAP_CONTENT

    val INK = Color.rgb(0x15, 0x18, 0x1C)
    val BRAND = Color.rgb(0xFF, 0xC4, 0x00)
    val ERASE = Color.rgb(0xE5, 0x48, 0x4D)

    private val medium: Typeface = Typeface.create("sans-serif-medium", Typeface.NORMAL)

    fun dp(c: Context, v: Number): Int = (v.toFloat() * c.resources.displayMetrics.density + 0.5f).toInt()

    fun text(c: Context, s: CharSequence, size: Float, color: Int = Theme.of(c).text, bold: Boolean = false): TextView = TextView(c).apply {
        text = s
        textSize = size
        setTextColor(color)
        typeface = if (bold) medium else Typeface.DEFAULT
        includeFontPadding = false
        setLineSpacing(0f, 1.18f)
    }

    fun round(c: Context, fill: Int, radius: Number, line: Int? = null): GradientDrawable = GradientDrawable().apply {
        setColor(fill)
        cornerRadius = dp(c, radius).toFloat()
        if (line != null) setStroke(dp(c, 1), line)
    }

    private fun ripple(c: Context, base: Drawable, radius: Number): Drawable {
        val t = Theme.of(c)
        val tint = if (t.dark) Color.argb(40, 255, 255, 255) else Color.argb(26, 10, 18, 32)
        return RippleDrawable(ColorStateList.valueOf(tint), base, round(c, Color.WHITE, radius))
    }

    enum class Look { PRIMARY, PLAIN, DANGER, QUIET }

    fun button(c: Context, label: String, look: Look = Look.PLAIN, onClick: () -> Unit): TextView {
        val t = Theme.of(c)
        val fill = when (look) {
            Look.PRIMARY -> t.primary
            Look.QUIET -> Color.TRANSPARENT
            else -> t.card
        }
        val ink = when (look) {
            Look.PRIMARY -> t.onPrimary
            Look.PLAIN -> t.text
            Look.DANGER -> t.bad
            Look.QUIET -> t.dim
        }
        val line = if (look == Look.PLAIN || look == Look.DANGER) t.lineStrong else null
        return text(c, label, 15.5f, ink, bold = true).apply {
            gravity = Gravity.CENTER
            minHeight = dp(c, 48)
            minWidth = dp(c, 88)
            setPadding(dp(c, 20), 0, dp(c, 20), 0)
            background = ripple(c, round(c, fill, 12, line), 12)
            isClickable = true
            isFocusable = true
            setOnClickListener { onClick() }
        }
    }

    fun icon(c: Context, id: Int, tint: Int, size: Number = 22): ImageView = ImageView(c).apply {
        setImageResource(id)
        imageTintList = ColorStateList.valueOf(tint)
        layoutParams = LinearLayout.LayoutParams(dp(c, size), dp(c, size))
        importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
    }

    /** An icon on a tinted tile. */
    fun tile(c: Context, id: Int, lit: Boolean): View {
        val t = Theme.of(c)
        return LinearLayout(c).apply {
            gravity = Gravity.CENTER
            background = round(c, if (lit) t.brandSoft else t.raised, 12)
            addView(icon(c, id, if (lit) t.brandText else t.dim))
            layoutParams = LinearLayout.LayoutParams(dp(c, 46), dp(c, 46))
        }
    }

    fun badge(c: Context, label: String, good: Boolean): TextView {
        val t = Theme.of(c)
        return text(c, label, 13f, if (good) t.good else t.dim, bold = true).apply {
            setPadding(dp(c, 12), dp(c, 5), dp(c, 12), dp(c, 5))
            background = round(c, if (good) t.goodSoft else t.raised, 14)
        }
    }

    fun card(c: Context): LinearLayout = column(c).apply {
        val t = Theme.of(c)
        background = round(c, t.card, 16, t.line)
        setPadding(dp(c, 22), dp(c, 20), dp(c, 22), dp(c, 20))
        if (!t.dark && Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            elevation = dp(c, 2).toFloat()
            outlineAmbientShadowColor = Color.argb(60, 11, 18, 32)
            outlineSpotShadowColor = Color.argb(60, 11, 18, 32)
        }
    }

    fun rule(c: Context): View = View(c).apply {
        setBackgroundColor(Theme.of(c).line)
        layoutParams = LinearLayout.LayoutParams(MATCH, dp(c, 1))
    }

    fun column(c: Context): LinearLayout = LinearLayout(c).apply { orientation = LinearLayout.VERTICAL }
    fun row(c: Context): LinearLayout = LinearLayout(c).apply {
        orientation = LinearLayout.HORIZONTAL
        gravity = Gravity.CENTER_VERTICAL
    }

    fun lp(w: Int = MATCH, h: Int = WRAP, weight: Float = 0f, top: Int = 0, start: Int = 0) =
        LinearLayout.LayoutParams(w, h, weight).apply {
            topMargin = top
            marginStart = start
        }

    /** A title over a dimmer line. */
    fun lines(c: Context, title: String, note: String): LinearLayout = column(c).apply {
        addView(text(c, title, 16f, bold = true))
        if (note.isNotEmpty()) addView(text(c, note, 14f, Theme.of(c).dim), lp(top = dp(c, 3)))
    }

    /** A navigation entry of the sidebar or the bottom bar. */
    fun nav(c: Context, id: Int, label: String, on: Boolean, upright: Boolean, onClick: () -> Unit): View {
        val t = Theme.of(c)
        val ink = if (on) t.text else t.dim
        return LinearLayout(c).apply {
            orientation = if (upright) LinearLayout.VERTICAL else LinearLayout.HORIZONTAL
            gravity = if (upright) Gravity.CENTER else Gravity.CENTER_VERTICAL
            val ground: Drawable = if (on) round(c, if (t.dark) t.raised else t.card, 12, t.line) else ColorDrawable(Color.TRANSPARENT)
            background = ripple(c, ground, 12)
            setPadding(dp(c, 14), dp(c, 6), dp(c, 14), dp(c, 6))
            minimumHeight = dp(c, if (upright) 60 else 50)
            addView(icon(c, id, ink))
            val gap = dp(c, if (upright) 4 else 14)
            addView(text(c, label, if (upright) 12.5f else 15.5f, ink, bold = on), LinearLayout.LayoutParams(WRAP, WRAP).apply {
                if (upright) topMargin = gap else marginStart = gap
            })
            isClickable = true
            isFocusable = true
            isSelected = on
            contentDescription = label + if (on) ", selected" else ""
            setOnClickListener { onClick() }
        }
    }
}

/** A labelled switch row. [onChange] returns whether the new state was accepted. */
@SuppressLint("ViewConstructor")
class SwitchRow(c: Context, private val title: String, note: String, initial: Boolean, private val onChange: (Boolean) -> Boolean) : LinearLayout(c) {
    private val t = Theme.of(c)
    private var at = if (initial) 1f else 0f
    private var on = initial
    private val knob = object : View(c) {
        val p = Paint(Paint.ANTI_ALIAS_FLAG)
        val r = RectF()
        override fun onDraw(canvas: Canvas) {
            val h = height.toFloat()
            r.set(0f, 0f, width.toFloat(), h)
            p.color = blend(if (t.dark) 0xFF434A55.toInt() else 0xFF8C95A1.toInt(), t.primary, at)
            canvas.drawRoundRect(r, h / 2, h / 2, p)
            p.color = blend(Color.WHITE, t.onPrimary, at)
            canvas.drawCircle(h / 2 + (width - h) * at, h / 2, h / 2 - Ui.dp(c, 3), p)
        }
    }

    init {
        orientation = HORIZONTAL
        gravity = Gravity.CENTER_VERTICAL
        minimumHeight = Ui.dp(c, 60)
        isClickable = true
        isFocusable = true
        addView(Ui.lines(c, title, note), LayoutParams(0, Ui.WRAP, 1f))
        addView(knob, LayoutParams(Ui.dp(c, 48), Ui.dp(c, 28)).apply { marginStart = Ui.dp(c, 16) })
        setOnClickListener { if (onChange(!on)) set(!on) }
        describe()
    }

    private fun set(value: Boolean) {
        on = value
        describe()
        ValueAnimator.ofFloat(at, if (value) 1f else 0f).apply {
            duration = 160
            interpolator = DecelerateInterpolator()
            addUpdateListener {
                at = it.animatedValue as Float
                knob.invalidate()
            }
            start()
        }
    }

    private fun describe() {
        contentDescription = "$title, ${if (on) "on" else "off"}"
    }

    private fun blend(a: Int, b: Int, k: Float): Int = Color.rgb(
        (Color.red(a) + (Color.red(b) - Color.red(a)) * k).toInt(),
        (Color.green(a) + (Color.green(b) - Color.green(a)) * k).toInt(),
        (Color.blue(a) + (Color.blue(b) - Color.blue(a)) * k).toInt()
    )
}

/** Choices on one track, with a pill that slides to the one taken. */
@SuppressLint("ViewConstructor")
class Segments(c: Context, private val labels: List<String>, selected: Int, private val onPick: (Int) -> Unit) : LinearLayout(c) {
    private val t = Theme.of(c)
    private val pill = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = t.primary }
    private val rect = RectF()
    private var at = selected.toFloat()
    private var chosen = -2
    private val cells = labels.mapIndexed { i, label ->
        Ui.text(c, label, 15f).apply {
            gravity = Gravity.CENTER
            isClickable = true
            isFocusable = true
            setOnClickListener {
                select(i)
                onPick(i)
            }
        }
    }

    init {
        orientation = HORIZONTAL
        background = Ui.round(c, t.raised, 12, t.line)
        setWillNotDraw(false)
        val pad = Ui.dp(c, 3)
        setPadding(pad, pad, pad, pad)
        cells.forEach { addView(it, LayoutParams(0, Ui.dp(c, 42), 1f)) }
        select(selected, animate = false)
    }

    fun select(index: Int, animate: Boolean = true) {
        if (index == chosen) return
        val from = at
        chosen = index
        cells.forEachIndexed { i, cell ->
            val on = i == index
            cell.setTextColor(if (on) t.onPrimary else t.dim)
            cell.typeface = if (on) Typeface.create("sans-serif-medium", Typeface.NORMAL) else Typeface.DEFAULT
            cell.contentDescription = labels[i] + if (on) ", selected" else ""
        }
        if (!animate || from < 0 || index < 0) {
            at = index.toFloat()
            invalidate()
            return
        }
        ValueAnimator.ofFloat(from, index.toFloat()).apply {
            duration = 170
            interpolator = DecelerateInterpolator()
            addUpdateListener {
                at = it.animatedValue as Float
                invalidate()
            }
            start()
        }
    }

    override fun onDraw(canvas: Canvas) {
        if (at < 0 || cells.isEmpty()) return
        val w = (width - paddingLeft - paddingRight).toFloat() / cells.size
        rect.set(paddingLeft + w * at, paddingTop.toFloat(), paddingLeft + w * (at + 1), (height - paddingBottom).toFloat())
        val r = Ui.dp(context, 10).toFloat()
        canvas.drawRoundRect(rect, r, r, pill)
    }
}

/**
 * The PC and the tablet with a cable between them. Searching, a light travels along the cable;
 * once a PC answers, the tablet's screen comes on.
 */
class DeskView(c: Context) : View(c) {
    var found = false
        set(value) {
            if (field == value) return
            field = value
            ValueAnimator.ofFloat(lit, if (value) 1f else 0f).apply {
                duration = 320
                addUpdateListener {
                    lit = it.animatedValue as Float
                    invalidate()
                }
                start()
            }
        }
    private var lit = 0f
    private var travel = 0f
    private val t = Theme.of(c)
    private val p = Paint(Paint.ANTI_ALIAS_FLAG)
    private val r = RectF()
    private val run = ValueAnimator.ofFloat(0f, 1f).apply {
        duration = 1700
        repeatCount = ValueAnimator.INFINITE
        interpolator = null
        addUpdateListener {
            travel = it.animatedValue as Float
            invalidate()
        }
    }

    init {
        contentDescription = "Your PC and this tablet"
    }

    override fun onAttachedToWindow() {
        super.onAttachedToWindow()
        run.start()
    }

    override fun onDetachedFromWindow() {
        super.onDetachedFromWindow()
        run.cancel()
    }

    override fun onWindowVisibilityChanged(visibility: Int) {
        super.onWindowVisibilityChanged(visibility)
        if (visibility == VISIBLE) run.resume() else run.pause()
    }

    override fun onDraw(canvas: Canvas) {
        val w = width.toFloat()
        val h = height.toFloat()
        val d = resources.displayMetrics.density
        val step = 18f * d
        p.shader = null
        p.color = t.lineStrong
        var y = step
        while (y < h - step / 2) {
            var x = step
            while (x < w - step / 2) {
                canvas.drawCircle(x, y, 1f * d, p)
                x += step
            }
            y += step
        }
        val u = minOf(h * 0.66f, w * 0.27f)
        val gap = u * 0.62f
        val total = u * 1.55f + gap + u * 1.2f
        val left = (w - total) / 2
        val mid = h / 2
        // PC, with a stand
        val pc = RectF(left, mid - u * 0.5f, left + u * 1.55f, mid + u * 0.42f)
        p.color = if (t.dark) 0xFF3A404A.toInt() else 0xFFC6CBD3.toInt()
        canvas.drawRect(pc.centerX() - u * 0.1f, pc.bottom, pc.centerX() + u * 0.1f, pc.bottom + u * 0.14f, p)
        canvas.drawRoundRect(pc.centerX() - u * 0.3f, pc.bottom + u * 0.11f, pc.centerX() + u * 0.3f, pc.bottom + u * 0.15f, 2 * d, 2 * d, p)
        screen(canvas, pc, 0xFF3E6BB5.toInt(), 0xFF1B2F57.toInt(), 1f, d)
        p.color = Color.argb(235, 255, 255, 255)
        r.set(pc.left + pc.width() * 0.42f, pc.top + pc.height() * 0.2f, pc.right - pc.width() * 0.1f, pc.top + pc.height() * 0.7f)
        canvas.drawRoundRect(r, 5 * d, 5 * d, p)
        p.color = Color.argb(140, 0x1B, 0x2F, 0x57)
        canvas.drawRoundRect(r.left + 10 * d, r.top + 12 * d, r.left + r.width() * 0.5f, r.top + 17 * d, 3 * d, 3 * d, p)
        p.color = Color.argb(60, 0x1B, 0x2F, 0x57)
        canvas.drawRoundRect(r.left + 10 * d, r.top + 25 * d, r.left + r.width() * 0.8f, r.top + 29 * d, 2 * d, 2 * d, p)
        // Tablet
        val tab = RectF(pc.right + gap, mid - u * 0.42f, pc.right + gap + u * 1.2f, mid + u * 0.38f)
        screen(canvas, tab, 0xFF3A4049.toInt(), 0xFF2A2F36.toInt(), 1f, d)
        if (lit > 0.01f) screen(canvas, tab, 0xFFFFDD66.toInt(), 0xFFFFB000.toInt(), lit, d)
        // Cable and the light on it
        p.color = if (lit > 0.5f) Ui.BRAND else t.lineStrong
        val from = pc.right + 10 * d
        val to = tab.left - 10 * d
        canvas.drawRoundRect(from, mid - 2 * d, to, mid + 2 * d, 2 * d, 2 * d, p)
        p.color = Ui.BRAND
        p.alpha = (255 * (1f - Math.abs(travel - 0.5f) * 1.6f).coerceIn(0f, 1f)).toInt()
        canvas.drawCircle(from + (to - from) * travel, mid, 6 * d, p)
        p.alpha = 255
    }

    private fun screen(canvas: Canvas, b: RectF, from: Int, to: Int, alpha: Float, d: Float) {
        p.shader = null
        p.color = Color.rgb(0x0D, 0x0F, 0x12)
        p.alpha = (255 * alpha).toInt()
        canvas.drawRoundRect(b, 11 * d, 11 * d, p)
        val inner = RectF(b.left + 5 * d, b.top + 5 * d, b.right - 5 * d, b.bottom - 5 * d)
        p.shader = LinearGradient(inner.left, inner.top, inner.left + inner.width() * 0.5f, inner.bottom, from, to, Shader.TileMode.CLAMP)
        p.alpha = (255 * alpha).toInt()
        canvas.drawRoundRect(inner, 7 * d, 7 * d, p)
        p.shader = null
        p.alpha = 255
    }
}
