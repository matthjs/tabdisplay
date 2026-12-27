package io.github.matthjs.tabdisplay

import java.nio.ByteBuffer

/** The shared Rust core. See crates/android/src/lib.rs for what each call does. */
object Native {
    const val CONFIG = 5
    const val VIDEO = 6
    const val SETTINGS = 12
    const val STATS = 13
    const val POINTER = 15
    const val POINTER_IMAGE = 16

    init {
        System.loadLibrary("tabdisplay")
    }

    @JvmStatic external fun connect(host: String, port: Int, token: ByteArray, w: Int, h: Int, dpi: Int, hz: Int, drawsPointer: Boolean): Long
    @JvmStatic external fun next(handle: Long, meta: LongArray): Int
    @JvmStatic external fun takeBytes(handle: Long): ByteArray?
    @JvmStatic external fun readVideo(handle: Long, buffer: ByteBuffer, len: Int): Boolean
    @JvmStatic external fun skipVideo(handle: Long, len: Int): Boolean
    @JvmStatic external fun sendDisplay(handle: Long, w: Int, h: Int, dpi: Int, hz: Int)
    @JvmStatic external fun decoded(handle: Long, seq: Long, tookUs: Long)
    @JvmStatic external fun rendered(handle: Long, seq: Long, agoUs: Long)
    @JvmStatic external fun pointerShown(handle: Long, sent: Long, us: Long)
    @JvmStatic external fun input(handle: Long, samples: ByteBuffer, len: Int)
    @JvmStatic external fun requestKeyframe(handle: Long)
    @JvmStatic external fun close(handle: Long)
}
