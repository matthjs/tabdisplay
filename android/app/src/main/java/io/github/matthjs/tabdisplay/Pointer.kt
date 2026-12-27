package io.github.matthjs.tabdisplay

import android.annotation.TargetApi
import android.graphics.Bitmap
import android.os.Build
import android.os.SystemClock
import android.view.SurfaceControl
import android.view.SurfaceView
import java.nio.ByteBuffer
import java.time.Duration
import java.util.concurrent.Executor
import java.util.concurrent.Executors
import java.util.concurrent.RejectedExecutionException

/**
 * Draws the computer's mouse pointer in a layer of its own, above the video.
 * Moving it takes no encoding, decoding or drawing, only a new position.
 *
 * Called from the receiving thread and, for the pen, from the UI thread.
 */
@TargetApi(Build.VERSION_CODES.TIRAMISU)
class Pointer(private val connection: Long, private val video: SurfaceView) {
    private val layer = SurfaceControl.Builder().setName("TabDisplay pointer").setParent(video.surfaceControl).build()
    private val reports = Executors.newSingleThreadExecutor()
    /** The system may still report on a movement after `release`. */
    private val untilReleased = Executor {
        try {
            reports.execute(it)
        } catch (_: RejectedExecutionException) {
        }
    }
    private var state = ELSEWHERE
    private var hasImage = false
    private var hotX = 0
    private var hotY = 0
    private var x = 0f
    private var y = 0f
    private var penAt = 0L
    private var penTimed = 0L
    private var released = false

    init {
        SurfaceControl.Transaction().use { it.setLayer(layer, 10).setVisibility(layer, false).apply() }
    }

    /** The computer's pointer moved. `sent` is 0 unless it wants to know how long this took. */
    @Synchronized
    fun move(state: Int, x: Float, y: Float, sent: Long) {
        this.state = state
        // While the pen is near, these are echoes of where it was a moment ago.
        val pen = SystemClock.uptimeMillis() - penAt < PEN_HOLD_MS
        if (!pen) {
            this.x = x
            this.y = y
        }
        place(if (pen) null else sent.takeIf { it != 0L }, 0)
    }

    /** The pen is here now. The computer will agree, but only a round trip later. */
    @Synchronized
    fun pen(x: Float, y: Float, eventMs: Long) {
        penAt = SystemClock.uptimeMillis()
        this.x = x.coerceIn(0f, 1f)
        this.y = y.coerceIn(0f, 1f)
        if (state == ELSEWHERE) state = VISIBLE
        val time = penAt - penTimed >= TIMED_EVERY_MS
        if (time) penTimed = penAt
        place(if (time) 0L else null, eventMs)
    }

    @Synchronized
    fun image(w: Int, h: Int, hotX: Int, hotY: Int, rgba: ByteArray) {
        if (released || rgba.size < w * h * 4) return
        val soft = Bitmap.createBitmap(w, h, Bitmap.Config.ARGB_8888)
        soft.copyPixelsFromBuffer(ByteBuffer.wrap(rgba))
        val hard = soft.copy(Bitmap.Config.HARDWARE, false) ?: return
        val buffer = hard.hardwareBuffer
        this.hotX = hotX
        this.hotY = hotY
        hasImage = true
        // Shape and hot spot change together, so the tip never jumps.
        SurfaceControl.Transaction().use {
            it.setBuffer(layer, buffer)
            locate(it)
            it.apply()
        }
        buffer.close()
        hard.recycle()
        soft.recycle()
    }

    private fun locate(t: SurfaceControl.Transaction) {
        t.setPosition(layer, x * video.width - hotX, y * video.height - hotY)
            .setVisibility(layer, hasImage && state == VISIBLE)
    }

    /** `sent`: null if untimed, otherwise the computer's timestamp or 0 for the pen. */
    private fun place(sent: Long?, eventMs: Long) {
        if (released) return
        SurfaceControl.Transaction().use { t ->
            locate(t)
            if (sent != null && state == VISIBLE && Build.VERSION.SDK_INT >= Build.VERSION_CODES.VANILLA_ICE_CREAM) {
                t.addTransactionCompletedListener(untilReleased) { stats ->
                    val fence = stats.presentFence
                    fence.await(Duration.ofMillis(100))
                    val shown = fence.signalTime
                    fence.close()
                    val now = System.nanoTime()
                    if (shown in 1..now) {
                        val us = if (sent == 0L) shown / 1000 - eventMs * 1000 else (now - shown) / 1000
                        Native.pointerShown(connection, sent, us)
                    }
                }
            }
            t.apply()
        }
    }

    @Synchronized
    fun release() {
        if (released) return
        released = true
        SurfaceControl.Transaction().use { it.reparent(layer, null).apply() }
        layer.release()
        reports.shutdown()
    }

    companion object {
        val isSupported get() = Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU

        private const val ELSEWHERE = 0
        private const val VISIBLE = 1
        private const val PEN_HOLD_MS = 300L
        private const val TIMED_EVERY_MS = 50L
    }
}
