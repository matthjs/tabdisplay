package io.github.matthjs.tabdisplay

import android.annotation.TargetApi
import android.graphics.Bitmap
import android.graphics.Color
import android.os.Build
import android.os.SystemClock
import android.view.Surface
import android.view.SurfaceControl
import android.view.SurfaceView
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit

/**
 * Keeps the screen at its full refresh rate while it is in use.
 *
 * Android slows an unchanging screen down after as little as 250 ms, and takes
 * 40 to 80 ms to speed it up again, which shows as a stutter whenever something
 * starts to move. An invisible change now and then prevents that. After a while
 * without activity the screen may rest, to save power.
 */
@TargetApi(Build.VERSION_CODES.TIRAMISU)
class Awake(video: SurfaceView) {
    private val layer = SurfaceControl.Builder().setName("TabDisplay awake").setParent(video.surfaceControl).build()
    private val timer = Executors.newSingleThreadScheduledExecutor()
    @Volatile private var usedAt = SystemClock.uptimeMillis()
    private var frameAt = 0L
    private var odd = false

    init {
        val soft = Bitmap.createBitmap(2, 2, Bitmap.Config.ARGB_8888).apply { eraseColor(Color.BLACK) }
        val dot = soft.copy(Bitmap.Config.HARDWARE, false)
        SurfaceControl.Transaction().use { t ->
            if (dot != null) dot.hardwareBuffer.use { t.setBuffer(layer, it) }
            t.setLayer(layer, 5).setAlpha(layer, FAINT)
                .setFrameRate(layer, 120f, Surface.FRAME_RATE_COMPATIBILITY_FIXED_SOURCE)
                .setVisibility(layer, true).apply()
        }
        timer.scheduleWithFixedDelay(::nudge, EVERY_MS, EVERY_MS, TimeUnit.MILLISECONDS)
    }

    /**
     * A frame arrived. Only several in a row count as movement, or the clock in
     * the menu bar would never let the screen rest.
     */
    fun frame() {
        val now = SystemClock.uptimeMillis()
        if (now - frameAt < 50) usedAt = now
        frameAt = now
    }

    /** The pointer, the pen or a finger moved. */
    fun used() {
        usedAt = SystemClock.uptimeMillis()
    }

    private fun nudge() {
        // Movement keeps the screen awake by itself; extra changes would only
        // make it fall behind.
        if (SystemClock.uptimeMillis() - usedAt !in EVERY_MS..REST_AFTER_MS) return
        odd = !odd
        SurfaceControl.Transaction().use { it.setAlpha(layer, if (odd) FAINT * 2 else FAINT).apply() }
    }

    fun release() {
        timer.shutdown()
        timer.awaitTermination(200, TimeUnit.MILLISECONDS)
        SurfaceControl.Transaction().use { it.reparent(layer, null).apply() }
        layer.release()
    }

    private companion object {
        const val EVERY_MS = 100L
        const val REST_AFTER_MS = 30_000L
        /** Two black pixels this faint can't be seen. */
        const val FAINT = 0.004f
    }
}
