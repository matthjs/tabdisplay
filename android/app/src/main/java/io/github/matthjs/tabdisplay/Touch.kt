package io.github.matthjs.tabdisplay

import android.os.SystemClock
import android.view.MotionEvent
import android.view.View
import java.nio.ByteBuffer
import java.nio.ByteOrder
import kotlin.math.PI
import kotlin.math.cos
import kotlin.math.sin

/**
 * Packs touches and pen readings for the desktop, which decides what they mean.
 * The layout matches `input::Sample` in crates/core.
 */
class Touch(private val video: View) {
    private val out: ByteBuffer = ByteBuffer.allocateDirect(SIZE * MAX).order(ByteOrder.LITTLE_ENDIAN)

    fun send(connection: Long, e: MotionEvent) {
        out.clear()
        val now = e.actionIndex
        when (e.actionMasked) {
            MotionEvent.ACTION_DOWN, MotionEvent.ACTION_POINTER_DOWN -> put(e, now, DOWN)
            MotionEvent.ACTION_MOVE -> {
                // Every reading since the last event, so pen strokes stay smooth.
                for (h in 0 until e.historySize) for (p in 0 until e.pointerCount) put(e, p, MOVE, h)
                for (p in 0 until e.pointerCount) put(e, p, MOVE)
            }
            MotionEvent.ACTION_UP, MotionEvent.ACTION_POINTER_UP -> {
                val palm = e.flags and MotionEvent.FLAG_CANCELED != 0
                put(e, now, if (palm) CANCEL else UP)
            }
            MotionEvent.ACTION_CANCEL -> for (p in 0 until e.pointerCount) put(e, p, CANCEL)
            MotionEvent.ACTION_HOVER_ENTER, MotionEvent.ACTION_HOVER_MOVE -> put(e, 0, HOVER)
            else -> return
        }
        if (out.position() > 0) Native.input(connection, out, out.position())
    }

    /** A hovering pen that the tablet can't sense for a moment. */
    fun hover(connection: Long, x: Float, y: Float) {
        out.clear()
        out.put(PEN.toByte()).put(HOVER.toByte()).put(0).put(0)
        out.putFloat(x).putFloat(y).putFloat(0f).putFloat(0f).putFloat(0f)
        out.putInt(SystemClock.uptimeMillis().toInt())
        Native.input(connection, out, out.position())
    }

    private fun put(e: MotionEvent, p: Int, phase: Int, h: Int = -1) {
        val tool = when (e.getToolType(p)) {
            MotionEvent.TOOL_TYPE_STYLUS -> PEN
            MotionEvent.TOOL_TYPE_ERASER -> ERASER
            else -> FINGER
        }
        if (out.remaining() < SIZE || (phase == HOVER && tool == FINGER)) return
        fun axis(a: Int) = if (h < 0) e.getAxisValue(a, p) else e.getHistoricalAxisValue(a, p, h)
        val tilt = axis(MotionEvent.AXIS_TILT) / (PI.toFloat() / 2)
        val turn = axis(MotionEvent.AXIS_ORIENTATION)
        val button = e.buttonState and (MotionEvent.BUTTON_STYLUS_PRIMARY or MotionEvent.BUTTON_SECONDARY) != 0
        out.put(tool.toByte()).put(phase.toByte()).put(e.getPointerId(p).toByte()).put(if (button) 1 else 0)
        out.putFloat((axis(MotionEvent.AXIS_X) - video.left) / video.width)
        out.putFloat((axis(MotionEvent.AXIS_Y) - video.top) / video.height)
        out.putFloat(axis(MotionEvent.AXIS_PRESSURE))
        // Android gives how far the pen leans and which way its tip points.
        out.putFloat(-sin(turn) * tilt)
        out.putFloat(cos(turn) * tilt)
        out.putInt((if (h < 0) e.eventTime else e.getHistoricalEventTime(h)).toInt())
    }

    private companion object {
        const val SIZE = 28
        const val MAX = 512
        const val FINGER = 0
        const val PEN = 1
        const val ERASER = 2
        const val DOWN = 0
        const val MOVE = 1
        const val UP = 2
        const val CANCEL = 3
        const val HOVER = 4
    }
}
