package io.github.matthjs.tabdisplay

import android.content.Context
import android.content.SharedPreferences
import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo
import android.util.Log
import java.net.Inet4Address
import java.net.InetSocketAddress
import java.security.MessageDigest

/** Finds the paired computer on the local network and remembers where it was. */
class Finder(context: Context, private val prefs: SharedPreferences) {
    private val nsd = context.getSystemService(NsdManager::class.java)
    private var listener: NsdManager.DiscoveryListener? = null
    private var wanted = ""
    private val waiting = ArrayDeque<NsdServiceInfo>()
    private var resolving = false

    /** Last known address. Usually still right, which saves a search. */
    @Volatile
    var address: InetSocketAddress? = prefs.getString("host", null)?.let {
        InetSocketAddress(it, prefs.getInt("port", 0))
    }
        private set

    @Synchronized
    fun start(token: ByteArray) {
        val id = publicId(token)
        if (listener != null && id == wanted) return
        stop()
        wanted = id
        val l = object : NsdManager.DiscoveryListener {
            override fun onServiceFound(s: NsdServiceInfo) = enqueue(this, s)
            override fun onServiceLost(s: NsdServiceInfo) {}
            override fun onDiscoveryStarted(type: String) {}
            override fun onDiscoveryStopped(type: String) {}
            override fun onStopDiscoveryFailed(type: String, error: Int) {}
            override fun onStartDiscoveryFailed(type: String, error: Int) {
                Log.w(TAG, "search failed: $error")
                synchronized(this@Finder) { if (listener === this) listener = null }
            }
        }
        listener = l
        nsd.discoverServices(TYPE, NsdManager.PROTOCOL_DNS_SD, l)
    }

    @Synchronized
    fun stop() {
        listener?.let {
            try {
                nsd.stopServiceDiscovery(it)
            } catch (_: IllegalArgumentException) {
            }
        }
        listener = null
        waiting.clear()
    }

    @Synchronized
    private fun enqueue(from: NsdManager.DiscoveryListener, s: NsdServiceInfo) {
        if (from !== listener) return
        waiting += s
        resolveNext()
    }

    /** Android resolves one service at a time. */
    @Suppress("DEPRECATION")
    @Synchronized
    private fun resolveNext() {
        if (resolving) return
        val s = waiting.removeFirstOrNull() ?: return
        resolving = true
        nsd.resolveService(s, object : NsdManager.ResolveListener {
            override fun onResolveFailed(s: NsdServiceInfo, error: Int) = done(null)
            override fun onServiceResolved(s: NsdServiceInfo) = done(s)
        })
    }

    @Suppress("DEPRECATION")
    @Synchronized
    private fun done(s: NsdServiceInfo?) {
        resolving = false
        val host = s?.host
        if (host is Inet4Address && s.attributes["id"]?.let { String(it) } == wanted) {
            address = InetSocketAddress(host, s.port)
            prefs.edit().putString("host", host.hostAddress).putInt("port", s.port).apply()
        }
        resolveNext()
    }

    private fun publicId(token: ByteArray): String {
        val hash = MessageDigest.getInstance("SHA-256").digest("tabdisplay-id".toByteArray() + token)
        return hash.take(8).joinToString("") { "%02x".format(it) }
    }

    private companion object {
        const val TAG = "TabDisplay"
        const val TYPE = "_tabdisplay._tcp"
    }
}
