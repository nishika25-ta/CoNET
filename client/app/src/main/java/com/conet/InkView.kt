package com.conet

import android.content.Context
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.RectF
import android.os.SystemClock
import android.view.MotionEvent
import android.view.View

/**
 * Drawn over the video: a short trail under the pen, so strokes feel immediate, the pen's hover
 * mark, and a small map of the visible part while zoomed in. Draws nothing, and costs nothing,
 * while the pen is away.
 */
class InkView(context: Context) : View(context) {
    /** Draw the trail under the pen. */
    var ink = true
        set(value) {
            field = value
            clear()
        }
    var onResetZoom: (() -> Unit)? = null

    private val density = resources.displayMetrics.density

    private class Contact {
        var id = -1
        var x = 0f
        var y = 0f
        var pressure = 0f
    }

    private val contacts = Array(16) { Contact() }

    // A fixed ring of recent segments, so drawing never allocates.
    private val x1 = FloatArray(SEGMENTS)
    private val y1 = FloatArray(SEGMENTS)
    private val x2 = FloatArray(SEGMENTS)
    private val y2 = FloatArray(SEGMENTS)
    private val width = FloatArray(SEGMENTS)
    private val born = LongArray(SEGMENTS)
    private val eraser = BooleanArray(SEGMENTS)
    private var head = 0
    private var count = 0

    private var hovering = false
    private var hoverX = 0f
    private var hoverY = 0f

    private var zoom = 1f
    private var panX = 0f
    private var panY = 0f
    private val map = RectF()
    private val view = RectF()

    private val stroke = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.STROKE
        strokeCap = Paint.Cap.ROUND
        strokeJoin = Paint.Join.ROUND
    }
    private val fill = Paint(Paint.ANTI_ALIAS_FLAG)

    init {
        contentDescription = "Picture from the PC"
    }

    fun clear() {
        contacts.forEach { it.id = -1 }
        count = 0
        invalidate()
    }

    fun setViewport(scale: Float, x: Float, y: Float) {
        zoom = scale
        panX = x
        panY = y
        invalidate()
    }

    private fun contact(id: Int, add: Boolean): Contact? =
        contacts.firstOrNull { it.id == id } ?: if (add) contacts.firstOrNull { it.id == -1 }?.also { it.id = id } else null

    fun sample(id: Int, action: Int, tool: Int, x: Float, y: Float, pressure: Float) {
        val pen = tool == MotionEvent.TOOL_TYPE_STYLUS || tool == MotionEvent.TOOL_TYPE_ERASER
        when (action) {
            MotionEvent.ACTION_DOWN, MotionEvent.ACTION_POINTER_DOWN, MotionEvent.ACTION_MOVE -> {
                hovering = false
                val known = contact(id, false)
                val c = known ?: contact(id, true) ?: return
                if (known != null && pen && ink) add(c.x, c.y, x, y, (c.pressure + pressure) / 2, tool == MotionEvent.TOOL_TYPE_ERASER)
                c.x = x
                c.y = y
                c.pressure = pressure
            }
            MotionEvent.ACTION_UP, MotionEvent.ACTION_POINTER_UP, MotionEvent.ACTION_CANCEL -> contact(id, false)?.id = -1
            MotionEvent.ACTION_HOVER_ENTER, MotionEvent.ACTION_HOVER_MOVE -> {
                hovering = pen
                hoverX = x
                hoverY = y
            }
            MotionEvent.ACTION_HOVER_EXIT -> hovering = false
        }
        if (pen) postInvalidateOnAnimation()
    }

    private fun add(ax: Float, ay: Float, bx: Float, by: Float, pressure: Float, erasing: Boolean) {
        x1[head] = ax
        y1[head] = ay
        x2[head] = bx
        y2[head] = by
        width[head] = if (erasing) 28f * density else (1.5f + pressure.coerceIn(0f, 1f) * 7f) * density
        born[head] = SystemClock.uptimeMillis()
        eraser[head] = erasing
        head = (head + 1) % SEGMENTS
        if (count < SEGMENTS) count++
    }

    /** True when the tap was on the zoom map, which resets the zoom. */
    fun tap(x: Float, y: Float): Boolean {
        if (zoom <= 1.01f || !map.contains(x, y)) return false
        onResetZoom?.invoke()
        return true
    }

    override fun onDraw(canvas: Canvas) {
        val now = SystemClock.uptimeMillis()
        while (count > 0 && now - born[(head - count + SEGMENTS) % SEGMENTS] >= FADE_MS) count--
        for (i in 0 until count) {
            val k = (head - count + i + SEGMENTS) % SEGMENTS
            val left = 1f - (now - born[k]).toFloat() / FADE_MS
            stroke.color = if (eraser[k]) Ui.ERASE else Ui.BRAND
            stroke.alpha = (left * (if (eraser[k]) 70 else 200)).toInt().coerceIn(0, 255)
            stroke.strokeWidth = width[k]
            canvas.drawLine(x1[k], y1[k], x2[k], y2[k], stroke)
        }
        if (count > 0) postInvalidateOnAnimation()

        if (hovering) {
            stroke.strokeWidth = 3f * density
            stroke.color = Ui.INK
            canvas.drawCircle(hoverX, hoverY, 8f * density, stroke)
            stroke.strokeWidth = 1.5f * density
            stroke.color = Ui.BRAND
            canvas.drawCircle(hoverX, hoverY, 8f * density, stroke)
        }

        if (zoom > 1.01f) {
            val w = 150f * density
            val h = w * getHeight() / getWidth().coerceAtLeast(1)
            val m = 20f * density
            map.set(m, getHeight() - m - h, m + w, getHeight() - m)
            fill.color = Color.argb(200, 0x16, 0x18, 0x1A)
            canvas.drawRoundRect(map, 10f * density, 10f * density, fill)
            val vx = map.left + (-panX / zoom) / getWidth() * w
            val vy = map.top + (-panY / zoom) / getHeight() * h
            view.set(vx, vy, vx + w / zoom, vy + h / zoom)
            fill.color = Ui.BRAND
            canvas.drawRoundRect(view, 6f * density, 6f * density, fill)
        }
    }

    private companion object {
        const val SEGMENTS = 1024
        const val FADE_MS = 160L
    }
}
