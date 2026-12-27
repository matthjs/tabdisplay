package io.github.matthjs.tabdisplay

import android.media.MediaCodec
import android.media.MediaCodecInfo.CodecCapabilities
import android.media.MediaCodecList
import android.media.MediaFormat
import android.os.Handler
import android.os.HandlerThread
import android.os.Process
import android.util.Log
import android.view.Surface
import java.nio.ByteBuffer
import java.util.concurrent.atomic.AtomicLongArray
import kotlin.concurrent.thread

/**
 * Decodes one video stream straight to [surface]. Frames never pass through
 * app memory: the hardware decoder writes them and the display reads them.
 */
class Decoder(
    private val connection: Long,
    surface: Surface,
    width: Int,
    height: Int,
    fps: Int,
    parameterSets: ByteArray,
    onFirstFrame: () -> Unit,
) {
    private val codec: MediaCodec
    private val receivedAt = AtomicLongArray(256)
    private val renderThread = HandlerThread("td-rendered").apply { start() }
    private val outputThread: Thread
    @Volatile private var running = true
    @Volatile private var failed = false

    init {
        val name = pickDecoder()
        val format = MediaFormat.createVideoFormat(MIME, width, height).apply {
            setByteBuffer("csd-0", ByteBuffer.wrap(parameterSets))
            setInteger(MediaFormat.KEY_LOW_LATENCY, 1)
            setInteger(MediaFormat.KEY_PRIORITY, 0)
            // Asking for more than needed raises the decoder's clock, which takes
            // about 2 ms off every frame. At 60 Hz, saving power matters more.
            setInteger(MediaFormat.KEY_OPERATING_RATE, if (fps > 60) fps * 4 else fps)
            setInteger(MediaFormat.KEY_FRAME_RATE, fps)
            setInteger(MediaFormat.KEY_MAX_INPUT_SIZE, MAX_FRAME)
            // Qualcomm: output each frame at once instead of waiting to reorder.
            setInteger("vendor.qti-ext-dec-low-latency.enable", 1)
            setInteger("vendor.qti-ext-dec-picture-order.enable", 1)
        }
        codec = if (name != null) MediaCodec.createByCodecName(name) else MediaCodec.createDecoderByType(MIME)
        try {
            codec.configure(format, surface, null, 0)
            var first = true
            codec.setOnFrameRenderedListener({ _, seq, at ->
                if (first) {
                    first = false
                    onFirstFrame()
                }
                Native.rendered(connection, seq, (System.nanoTime() - at) / 1000)
            }, Handler(renderThread.looper))
            codec.start()
        } catch (e: Exception) {
            codec.release()
            renderThread.quit()
            throw e
        }
        Log.i(TAG, "decoder ${codec.name} ${width}x$height at $fps")
        outputThread = thread(name = "td-output") { drain() }
    }

    /** Receives one frame into the decoder. False means the connection broke. */
    fun receive(seq: Long, len: Int): Boolean {
        val started = System.nanoTime()
        var index = -1
        try {
            while (running && !failed && index < 0 && System.nanoTime() - started < INPUT_TIMEOUT_NS) {
                index = codec.dequeueInputBuffer(5_000)
            }
            val buffer = if (index >= 0) codec.getInputBuffer(index) else null
            if (buffer == null || len > buffer.capacity()) {
                if (index >= 0) codec.queueInputBuffer(index, 0, 0, 0, 0)
                // Later frames depend on this one, so start over from a keyframe.
                Native.requestKeyframe(connection)
                Native.decoded(connection, seq, 0)
                return Native.skipVideo(connection, len)
            }
            if (!Native.readVideo(connection, buffer, len)) return false
            receivedAt.set((seq and 255).toInt(), System.nanoTime())
            codec.queueInputBuffer(index, 0, len, seq, 0)
            return true
        } catch (e: IllegalStateException) {
            Log.w(TAG, "decoder input failed", e)
            return false
        }
    }

    private fun drain() {
        Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_DISPLAY)
        val info = MediaCodec.BufferInfo()
        try {
            while (running) {
                val i = codec.dequeueOutputBuffer(info, 50_000)
                if (i < 0) continue
                val seq = info.presentationTimeUs
                // Show it as soon as possible. The explicit time also makes the
                // rendered callback report a clock time instead of `seq`.
                codec.releaseOutputBuffer(i, System.nanoTime())
                val took = System.nanoTime() - receivedAt.get((seq and 255).toInt())
                Native.decoded(connection, seq, took / 1000)
            }
        } catch (e: IllegalStateException) {
            failed = true
            if (running) {
                Log.w(TAG, "decoder output failed", e)
                Native.close(connection) // Reconnecting starts a fresh stream.
            }
        }
    }

    fun release() {
        running = false
        outputThread.join(500)
        try {
            codec.stop()
        } catch (_: IllegalStateException) {
        }
        codec.release()
        renderThread.quit()
    }

    companion object {
        private const val TAG = "TabDisplay"
        private const val MIME = MediaFormat.MIMETYPE_VIDEO_HEVC
        private const val MAX_FRAME = 8 * 1024 * 1024
        private const val INPUT_TIMEOUT_NS = 250_000_000L

        /** Prefers a decoder made for low delay, then any that supports it. */
        private fun pickDecoder(): String? {
            val all = MediaCodecList(MediaCodecList.ALL_CODECS).codecInfos.filter { c ->
                !c.isEncoder && c.isHardwareAccelerated && !c.name.endsWith(".secure") &&
                    c.supportedTypes.any { it.equals(MIME, ignoreCase = true) }
            }
            val low = all.filter { it.getCapabilitiesForType(MIME).isFeatureSupported(CodecCapabilities.FEATURE_LowLatency) }
            return (all.firstOrNull { it.name.endsWith(".low_latency") } ?: low.firstOrNull())?.name
        }
    }
}
