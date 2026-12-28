package io.github.xdsorite.pairova

import android.annotation.SuppressLint
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.net.wifi.WifiManager
import android.net.wifi.p2p.WifiP2pConfig
import android.net.wifi.p2p.WifiP2pManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.widget.Toast

/**
 * Wi-Fi Direct without typing anything. Network name and password come from the pairing secret,
 * so both devices already know them, even with no other network around.
 */
@SuppressLint("StaticFieldLeak", "MissingPermission") // only ever the application context; permission checked by the caller
object Direct {
    var on = false; private set
    /** Set before asking for credentials: join the other phone's group instead of hosting one. */
    var join = false
    private var channel: WifiP2pManager.Channel? = null
    private var lock: WifiManager.MulticastLock? = null
    private var receiver: BroadcastReceiver? = null
    private var peer = ""

    fun supported(c: Context) = Build.VERSION.SDK_INT >= 29 && c.packageManager.hasSystemFeature(PackageManager.FEATURE_WIFI_DIRECT)

    fun start(context: Context, id: String, ssid: String, pass: String) {
        if (!supported(context) || Build.VERSION.SDK_INT < 29) return
        val c = context.applicationContext
        val p2p = c.getSystemService(WifiP2pManager::class.java)
        val ch = channel ?: p2p.initialize(c, Looper.getMainLooper()) { channel = null; on = false } ?: return
        channel = ch
        peer = id
        val config = WifiP2pConfig.Builder().setNetworkName(ssid).setPassphrase(pass).build()
        val result = object : WifiP2pManager.ActionListener {
            override fun onSuccess() {
                on = true
                watch(c)
                if (!join) Core.feature(id, "k" to "direct", "op" to "up")
                say(c, if (join) "Joining the direct link" else "Direct link is on. Choose Join direct link on the other device.")
                settle()
            }
            override fun onFailure(why: Int) = say(c, if (why == WifiP2pManager.BUSY) "Wi-Fi Direct is busy. Try again in a moment." else "Couldn't start Wi-Fi Direct. Check that Wi-Fi is on.")
        }
        // An old group would make this fail, so clear it first.
        p2p.removeGroup(ch, object : WifiP2pManager.ActionListener {
            override fun onSuccess() { Handler(Looper.getMainLooper()).postDelayed({ go() }, 500) }
            override fun onFailure(why: Int) = go()
            fun go() = if (join) p2p.connect(ch, config, result) else p2p.createGroup(ch, config, result)
        })
    }

    fun stop(context: Context) {
        val c = context.applicationContext
        channel?.let { c.getSystemService(WifiP2pManager::class.java).removeGroup(it, null) }
        receiver?.let { c.unregisterReceiver(it) }
        receiver = null
        lock?.release()
        lock = null
        on = false
        Core.cmd("refresh")
    }

    private fun watch(c: Context) {
        if (receiver != null) return
        // Most phones drop broadcasts from other devices unless asked not to.
        lock = c.getSystemService(WifiManager::class.java).createMulticastLock("pairova:direct").apply { acquire() }
        receiver = object : BroadcastReceiver() { override fun onReceive(c: Context, i: Intent) = settle() }
        c.registerReceiver(receiver, IntentFilter(WifiP2pManager.WIFI_P2P_CONNECTION_CHANGED_ACTION))
    }

    /** Look for the other device once the new network has addresses. */
    private fun settle() { Handler(Looper.getMainLooper()).postDelayed({ Core.cmd("refresh") }, 2000) }

    private fun say(c: Context, s: String) = Toast.makeText(c, s, Toast.LENGTH_LONG).show()
}
