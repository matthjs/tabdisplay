package io.github.matthjs.tabdisplay

import android.app.Activity
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.ActivityInfo
import android.graphics.Color
import android.graphics.Typeface
import android.net.wifi.WifiManager
import android.os.Bundle
import android.os.Process
import android.util.Log
import android.view.Gravity
import android.view.InputDevice
import android.view.MotionEvent
import android.view.Surface
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.View
import android.view.ViewGroup.LayoutParams.MATCH_PARENT
import android.view.ViewGroup.LayoutParams.WRAP_CONTENT
import android.view.WindowInsets
import android.view.WindowInsetsController
import android.view.WindowManager
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.TextView
import kotlin.concurrent.thread
import kotlin.math.roundToInt

class MainActivity : Activity(), SurfaceHolder.Callback {
    private data class Size(val w: Int, val h: Int)

    private lateinit var root: FrameLayout
    private lateinit var video: SurfaceView
    private lateinit var veil: LinearLayout
    private lateinit var message: TextView
    private lateinit var statsView: TextView

    private lateinit var finder: Finder
    private lateinit var touch: Touch
    private lateinit var penPath: PenPath
    private lateinit var wifiLock: WifiManager.WifiLock
    private val lock = Any()

    /** Android notices an unplugged cable about two seconds before adb does. */
    private val unplugged = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            synchronized(lock) { worker }?.usbGone()
        }
    }
    private var worker: Worker? = null
    @Volatile private var token: ByteArray? = null
    @Volatile private var size = Size(0, 0)
    private var streamSize = Size(0, 0)

    override fun onCreate(state: Bundle?) {
        super.onCreate(state)
        buildViews()
        touch = Touch(video)
        penPath = PenPath(
            video,
            show = { x, y, time -> synchronized(lock) { worker }?.pointer?.pen(x, y, time) },
            pretend = { x, y ->
                synchronized(lock) { worker }?.takeIf { it.connection > 0 && it.wantsTouch }?.let { touch.hover(it.connection, x, y) }
            },
        )
        useFastestScreenMode()
        requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_FULL_SENSOR
        finder = Finder(this, getPreferences(MODE_PRIVATE))
        wifiLock = getSystemService(WifiManager::class.java)
            .createWifiLock(WifiManager.WIFI_MODE_FULL_LOW_LATENCY, "TabDisplay:stream")
            .apply { setReferenceCounted(false) }
        token = parseToken(getPreferences(MODE_PRIVATE).getString("token", null))
        readToken(intent)
        say(if (token == null) getString(R.string.first_run) else getString(R.string.waiting))
    }

    override fun onStart() {
        super.onStart()
        registerReceiver(unplugged, IntentFilter(Intent.ACTION_POWER_DISCONNECTED))
    }

    override fun onStop() {
        unregisterReceiver(unplugged)
        super.onStop()
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        if (readToken(intent)) synchronized(lock) { worker }?.usbReady()
    }

    /** The desktop passes a secret when it starts this app over USB. */
    private fun readToken(intent: Intent?): Boolean {
        val text = intent?.getStringExtra("token")
        val new = parseToken(text) ?: return false
        token = new
        getPreferences(MODE_PRIVATE).edit().putString("token", text).apply()
        return true
    }

    private fun parseToken(s: String?): ByteArray? {
        if (s == null || !s.matches(Regex("[0-9a-f]{64}"))) return null
        return s.chunked(2).map { it.toInt(16).toByte() }.toByteArray()
    }

    private fun buildViews() {
        video = SurfaceView(this).apply { holder.addCallback(this@MainActivity) }
        message = TextView(this).apply {
            setTextColor(0xFFB8BCC8.toInt())
            textSize = 18f
            gravity = Gravity.CENTER
            setLineSpacing(0f, 1.3f)
        }
        val title = TextView(this).apply {
            text = getString(R.string.title)
            setTextColor(Color.WHITE)
            textSize = 34f
            typeface = Typeface.create("sans-serif-medium", Typeface.NORMAL)
            gravity = Gravity.CENTER
            setPadding(0, 0, 0, dp(16))
        }
        veil = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER
            setBackgroundColor(Color.BLACK)
            setPadding(dp(32), dp(32), dp(32), dp(32))
            addView(title)
            addView(message)
        }
        statsView = TextView(this).apply {
            setTextColor(Color.WHITE)
            setBackgroundColor(0xB0000000.toInt())
            textSize = 12f
            typeface = Typeface.MONOSPACE
            setPadding(dp(10), dp(6), dp(10), dp(6))
            visibility = View.GONE
        }
        root = FrameLayout(this).apply {
            setBackgroundColor(Color.BLACK)
            addView(video, FrameLayout.LayoutParams(MATCH_PARENT, MATCH_PARENT, Gravity.CENTER))
            addView(veil, FrameLayout.LayoutParams(MATCH_PARENT, MATCH_PARENT))
            addView(statsView, FrameLayout.LayoutParams(WRAP_CONTENT, WRAP_CONTENT, Gravity.TOP or Gravity.START))
            addOnLayoutChangeListener { _, l, t, r, b, _, _, _, _ -> resized(Size(r - l, b - t)) }
        }
        setContentView(root)
        window.setDecorFitsSystemWindows(false)
    }

    private fun dp(v: Int) = (v * resources.displayMetrics.density).roundToInt()

    private fun useFastestScreenMode() {
        val d = display ?: return
        val now = d.mode
        val best = d.supportedModes
            .filter { it.physicalWidth == now.physicalWidth && it.physicalHeight == now.physicalHeight }
            .maxByOrNull { it.refreshRate } ?: return
        window.attributes = window.attributes.apply { preferredDisplayModeId = best.modeId }
    }

    private fun maxRefreshRate() =
        display?.supportedModes?.maxOf { it.refreshRate }?.roundToInt()?.coerceIn(30, 240) ?: 60

    override fun onWindowFocusChanged(focused: Boolean) {
        super.onWindowFocusChanged(focused)
        if (focused) window.insetsController?.apply {
            systemBarsBehavior = WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
            hide(WindowInsets.Type.systemBars())
        }
    }

    override fun dispatchTouchEvent(e: MotionEvent): Boolean {
        // Deliver readings as they happen instead of once per screen refresh.
        if (e.actionMasked == MotionEvent.ACTION_DOWN) root.requestUnbufferedDispatch(e)
        return forward(e) || super.dispatchTouchEvent(e)
    }

    override fun dispatchGenericMotionEvent(e: MotionEvent): Boolean {
        if (e.actionMasked == MotionEvent.ACTION_HOVER_ENTER) root.requestUnbufferedDispatch(InputDevice.SOURCE_STYLUS)
        return forward(e) || super.dispatchGenericMotionEvent(e)
    }

    private fun forward(e: MotionEvent): Boolean {
        val w = synchronized(lock) { worker } ?: return false
        val c = w.connection
        if (c <= 0 || !w.wantsTouch || veil.visibility == View.VISIBLE) return false
        w.awake?.used()
        // First, so a slow connection can't hold it up.
        val tool = e.getToolType(0)
        if (tool == MotionEvent.TOOL_TYPE_STYLUS || tool == MotionEvent.TOOL_TYPE_ERASER) penPath.event(e)
        touch.send(c, e)
        return true
    }

    private fun resized(new: Size) {
        if (new.w <= 0 || new.h <= 0 || new == size) return
        size = new
        // Cover the old picture, which has the wrong shape, until a new one is in.
        if (streamSize.w > 0) {
            say("")
            veil.visibility = View.VISIBLE
        }
        synchronized(lock) { worker }?.sizeChanged(new)
    }

    private fun say(text: String) {
        message.text = text
        veil.getChildAt(0).visibility = if (text.isEmpty()) View.INVISIBLE else View.VISIBLE
    }

    /** Shapes the video to the stream, leaving black bars when mirroring. */
    private fun fitVideo(stream: Size) {
        streamSize = stream
        val s = size
        if (s.w == 0 || stream.w == 0) return
        val scale = minOf(s.w / stream.w.toFloat(), s.h / stream.h.toFloat())
        val w = (stream.w * scale).roundToInt()
        val h = (stream.h * scale).roundToInt()
        val p = video.layoutParams
        // A pixel or two off is rounding: fill the screen instead.
        val full = s.w - w <= 2 && s.h - h <= 2
        val (nw, nh) = if (full) MATCH_PARENT to MATCH_PARENT else w to h
        if (p.width != nw || p.height != nh) {
            p.width = nw
            p.height = nh
            video.layoutParams = p
        }
    }

    override fun surfaceCreated(holder: SurfaceHolder) {
        synchronized(lock) {
            worker?.stop()
            worker = Worker(holder.surface).also { it.start() }
        }
    }

    override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) {}

    override fun surfaceDestroyed(holder: SurfaceHolder) {
        // The surface is unusable once this returns, so wait for the decoder.
        synchronized(lock) {
            worker?.stop()
            worker = null
        }
    }

    /** Connects, receives and reconnects for as long as the surface exists. */
    private inner class Worker(private val surface: Surface) {
        @Volatile private var running = true
        @Volatile var connection = 0L
            private set
        @Volatile var wantsTouch = false
            private set
        @Volatile private var onWifi = false
        private var decoder: Decoder? = null
        @Volatile var pointer: Pointer? = null
            private set
        @Volatile var awake: Awake? = null
            private set
        private lateinit var thread: Thread

        fun start() {
            thread = thread(name = "td-receive") {
                Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_DISPLAY)
                while (running) {
                    connectOnce()
                    try {
                        Thread.sleep(250)
                    } catch (_: InterruptedException) {
                    }
                }
            }
        }

        fun stop() {
            running = false
            connection.let { if (it > 0) Native.close(it) }
            thread.interrupt()
            thread.join(1500)
            finder.stop()
        }

        /** The cable was plugged in: move over from Wi-Fi, which is slower. */
        fun usbReady() = leave(wifi = true)

        /** The cable was unplugged: look for the computer again right away. */
        fun usbGone() = leave(wifi = false)

        private fun leave(wifi: Boolean) {
            val c = connection
            if (c > 0 && onWifi == wifi) thread(name = "td-switch") { Native.close(c) }
        }

        fun sizeChanged(s: Size) {
            val c = connection
            if (c > 0) thread(name = "td-resize") { Native.sendDisplay(c, s.w, s.h, dpi(), maxRefreshRate()) }
        }

        private fun dpi() = resources.configuration.densityDpi

        private fun ui(f: () -> Unit) = runOnUiThread { if (running) f() }

        private fun connectOnce() {
            val key = token ?: return
            val s = size
            if (s.w == 0) return
            finder.start(key)
            var c = Native.connect("127.0.0.1", USB_PORT, key, s.w, s.h, dpi(), maxRefreshRate(), Pointer.isSupported)
            onWifi = c == 0L
            if (onWifi) {
                val a = finder.address
                val ip = a?.address?.hostAddress
                if (ip != null) c = Native.connect(ip, a.port, key, s.w, s.h, dpi(), maxRefreshRate(), Pointer.isSupported)
            }
            if (c <= 0) {
                val text = when (c) {
                    0L -> R.string.waiting
                    -1L -> R.string.wrong_version
                    else -> R.string.wrong_token
                }
                ui { say(getString(text)) }
                return
            }
            connection = c
            // Searching uses the radio, which would interrupt the stream.
            finder.stop()
            if (onWifi) wifiLock.acquire()
            if (!running) Native.close(c)
            if (size != s) sizeChanged(size)
            ui {
                window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
                say(getString(R.string.connected))
            }
            try {
                receive(c)
            } catch (e: Exception) {
                Log.w("TabDisplay", "session ended", e)
            } finally {
                connection = 0
                if (wifiLock.isHeld) wifiLock.release()
                decoder?.release()
                decoder = null
                pointer?.release()
                pointer = null
                awake?.release()
                awake = null
                Native.close(c)
                ui {
                    window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
                    streamSize = Size(0, 0)
                    statsView.visibility = View.GONE
                    veil.visibility = View.VISIBLE
                    say(getString(R.string.waiting))
                }
            }
        }

        private fun receive(c: Long) {
            val meta = LongArray(4)
            if (Pointer.isSupported) {
                pointer = Pointer(c, video)
                awake = Awake(video)
            }
            while (running) {
                val kind = Native.next(c, meta)
                if (kind == Native.VIDEO) awake?.frame() else if (kind != Native.STATS) awake?.used()
                when (kind) {
                    Native.VIDEO -> {
                        val len = meta[1].toInt()
                        val ok = decoder?.receive(meta[0], len) ?: Native.skipVideo(c, len)
                        if (!ok) return
                    }
                    Native.POINTER -> pointer?.move(meta[0].toInt(), meta[1] / 1e6f, meta[2] / 1e6f, meta[3])
                    Native.POINTER_IMAGE -> pointer?.image(
                        meta[0].toInt(), meta[1].toInt(), meta[2].toInt(), meta[3].toInt(), Native.takeBytes(c) ?: return,
                    )
                    Native.CONFIG -> {
                        val stream = Size(meta[0].toInt(), meta[1].toInt())
                        val fps = meta[2].toInt()
                        decoder?.release()
                        decoder = null
                        surface.setFrameRate(fps.toFloat(), Surface.FRAME_RATE_COMPATIBILITY_FIXED_SOURCE)
                        ui { fitVideo(stream) }
                        decoder = Decoder(c, surface, stream.w, stream.h, fps, Native.takeBytes(c) ?: return) {
                            ui { veil.visibility = View.GONE }
                        }
                    }
                    Native.SETTINGS -> {
                        val show = meta[0] != 0L
                        wantsTouch = meta[2] != 0L
                        val turn = when (meta[1]) {
                            1L -> ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
                            2L -> ActivityInfo.SCREEN_ORIENTATION_SENSOR_PORTRAIT
                            else -> ActivityInfo.SCREEN_ORIENTATION_FULL_SENSOR
                        }
                        ui {
                            if (!show) statsView.visibility = View.GONE
                            requestedOrientation = turn
                        }
                    }
                    Native.STATS -> {
                        val text = String(Native.takeBytes(c) ?: return)
                        ui {
                            statsView.text = text
                            statsView.visibility = View.VISIBLE
                        }
                    }
                    else -> return
                }
            }
        }
    }

    private companion object {
        const val USB_PORT = 27270
    }
}
