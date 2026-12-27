package io.github.matthjs.tabdisplay

import android.os.SystemClock
import android.view.Choreographer
import android.view.MotionEvent
import android.view.View
import kotlin.math.exp
import kotlin.math.hypot

/**
 * Bridges the moments when the tablet loses sight of a hovering pen.
 *
 * It only senses the pen about a centimeter away. Lift it slightly higher while
 * moving and the readings stop for a few tenths of a second, so the pointer
 * would freeze and then jump. Instead it glides on and slows down, and once the
 * pen is back it catches up over a few refreshes.
 *
 * Runs on the UI thread. Positions are in pixels of the event's view.
 */
class PenPath(
    private val video: View,
    /** Shows the pointer here: x and y from 0 to 1, and when the pen was there. */
    private val show: (Float, Float, Long) -> Unit,
    /** Tells the computer the pen hovers here, though no reading says so. */
    private val pretend: (Float, Float) -> Unit,
) : Choreographer.FrameCallback {
    private var x = 0f
    private var y = 0f
    private var at = 0L
    /** Pixels per millisecond. */
    private var vx = 0f
    private var vy = 0f
    private var shownX = 0f
    private var shownY = 0f
    private var gliding = false
    private var lostAt = 0L
    /** How far the shown pointer was from the pen when it came back. */
    private var offX = 0f
    private var offY = 0f
    private var backAt = 0L

    fun event(e: MotionEvent) {
        when (e.actionMasked) {
            MotionEvent.ACTION_HOVER_ENTER -> {
                val gap = e.eventTime - at
                val wasGliding = gliding
                stop()
                offX = if (wasGliding && gap < MAX_GAP_MS) shownX - e.x else 0f
                offY = if (wasGliding && gap < MAX_GAP_MS) shownY - e.y else 0f
                backAt = e.eventTime
                vx = 0f
                vy = 0f
                at = 0
                reading(e)
            }
            MotionEvent.ACTION_HOVER_MOVE -> reading(e)
            MotionEvent.ACTION_HOVER_EXIT -> {
                // Android also says this right before the pen touches. Then the
                // touch follows at once and ends the glide before it shows.
                if (hypot(vx, vy) * 1000 > video.width * MIN_SPEED && SystemClock.uptimeMillis() - at < 40) {
                    lostAt = at
                    gliding = true
                    Choreographer.getInstance().postFrameCallback(this)
                }
            }
            else -> {
                // Touching has to be exact.
                stop()
                offX = 0f
                offY = 0f
                reading(e)
            }
        }
    }

    fun stop() {
        gliding = false
        Choreographer.getInstance().removeFrameCallback(this)
    }

    private fun reading(e: MotionEvent) {
        val dt = (e.eventTime - at).toFloat()
        if (at != 0L && dt > 0 && dt < 100) {
            // Smoothed over about 20 ms, because single readings jitter.
            val k = 1 - exp(-dt / 20f)
            vx += ((e.x - x) / dt - vx) * k
            vy += ((e.y - y) / dt - vy) * k
        }
        if (dt > 0 || at == 0L) at = e.eventTime
        x = e.x
        y = e.y
        val left = exp(-(e.eventTime - backAt) / CATCH_UP_MS)
        place(x + offX * left, y + offY * left, e.eventTime)
    }

    override fun doFrame(nanos: Long) {
        if (!gliding) return
        val t = (SystemClock.uptimeMillis() - lostAt).toFloat()
        if (t > GLIDE_MS * 4) {
            // Stay "gliding", at rest, so the pen's return is still smooth.
            return
        }
        val far = GLIDE_MS * (1 - exp(-t / GLIDE_MS))
        place(x + vx * far, y + vy * far, SystemClock.uptimeMillis())
        pretend((shownX - video.left) / video.width, (shownY - video.top) / video.height)
        Choreographer.getInstance().postFrameCallback(this)
    }

    private fun place(px: Float, py: Float, time: Long) {
        shownX = px.coerceIn(video.left.toFloat(), video.right.toFloat())
        shownY = py.coerceIn(video.top.toFloat(), video.bottom.toFloat())
        show((shownX - video.left) / video.width, (shownY - video.top) / video.height, time)
    }

    private companion object {
        /** Slower than this share of the width per second, the pen is being lifted, not moved. */
        const val MIN_SPEED = 0.12f
        /** The glide covers this many milliseconds' worth of movement in all. */
        const val GLIDE_MS = 110f
        const val CATCH_UP_MS = 35f
        const val MAX_GAP_MS = 700L
    }
}
