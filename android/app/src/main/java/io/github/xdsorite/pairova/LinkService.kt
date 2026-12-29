package io.github.xdsorite.pairova

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.BroadcastReceiver
import android.content.ClipData
import android.content.ClipDescription
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.ServiceInfo
import android.media.AudioAttributes
import android.media.AudioManager
import android.media.MediaScannerConnection
import android.media.Ringtone
import android.media.RingtoneManager
import android.net.ConnectivityManager
import android.net.LinkProperties
import android.net.Network
import android.net.Uri
import android.net.wifi.WifiManager
import android.os.BatteryManager
import android.os.Build
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.PersistableBundle
import android.os.PowerManager
import org.json.JSONObject

/**
 * Keeps the link alive in the background. It sleeps until the network, the battery or another
 * device has something to say: no polling and no wake lock outside of a transfer.
 */
class LinkService : Service() {
    private val main = Handler(Looper.getMainLooper())
    private val notes by lazy { getSystemService(NotificationManager::class.java) }
    private var wake: PowerManager.WakeLock? = null
    private var wifi: WifiManager.WifiLock? = null
    private var battery = -1 to false
    private var shown = ""
    private var tone: Ringtone? = null
    private var phoneMedia: PhoneMedia? = null
    private val refresh = Runnable { Core.cmd("refresh") }

    override fun onBind(i: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
        channels(this)
        val n = status()
        if (Build.VERSION.SDK_INT >= 34) startForeground(1, n, ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE) else startForeground(1, n)
        if (!Core.start()) {
            stopSelf()
            return
        }
        Core.listen(events)
        getSystemService(ConnectivityManager::class.java).registerDefaultNetworkCallback(network)
        registerReceiver(power, IntentFilter(Intent.ACTION_BATTERY_CHANGED).apply { addAction(Intent.ACTION_SCREEN_ON) })
        phoneMedia = PhoneMedia(this)
    }

    override fun onStartCommand(i: Intent?, flags: Int, id: Int): Int {
        when (i?.action) {
            "answer" -> Core.cmd("answer", "xfer" to i.getStringExtra("xfer"), "accept" to i.getBooleanExtra("yes", false))
            "quiet" -> ring(false)
            "screen_no" -> Screen.current(i.getIntExtra("number", 0))?.let { Screen.refuse(it) }
            // Android 14 lets people swipe this away while the service keeps running.
            "again" -> notes.notify(1, status())
            "quit" -> {
                stopSelf()
                return START_NOT_STICKY
            }
        }
        return START_STICKY
    }

    override fun onDestroy() {
        Core.unlisten(events)
        runCatching { getSystemService(ConnectivityManager::class.java).unregisterNetworkCallback(network) }
        runCatching { unregisterReceiver(power) }
        phoneMedia?.close()
        Screen.stop()
        ring(false)
        busy(false)
        Core.stop()
        super.onDestroy()
    }

    private val network = object : ConnectivityManager.NetworkCallback() {
        // Several of these arrive together when switching networks. Wait for them to settle.
        private fun soon() { main.removeCallbacks(refresh); main.postDelayed(refresh, 700) }
        override fun onLinkPropertiesChanged(n: Network, p: LinkProperties) = soon()
        override fun onLost(n: Network) = soon()
    }

    private val power = object : BroadcastReceiver() {
        override fun onReceive(c: Context, i: Intent) {
            if (i.action == Intent.ACTION_SCREEN_ON) {
                val paired = Core.devices.count { it.optBoolean("paired") }
                if (Core.online.size < paired) Core.cmd("refresh")
                return
            }
            val level = i.getIntExtra(BatteryManager.EXTRA_LEVEL, 0) * 100 / i.getIntExtra(BatteryManager.EXTRA_SCALE, 100).coerceAtLeast(1)
            val now = level to (i.getIntExtra(BatteryManager.EXTRA_PLUGGED, 0) != 0)
            if (now != battery) {
                battery = now
                if (Core.online.isNotEmpty()) shareBattery(null)
            }
        }
    }

    private fun shareBattery(id: String?) {
        if (battery.first >= 0) Core.feature(id, "k" to "battery", "level" to battery.first, "charging" to battery.second)
    }

    private val events: (JSONObject) -> Unit = { e ->
        val id = e.optString("id")
        val name = e.optString("name")
        Screen.watch(e)
        when (e.optString("ev")) {
            "state" -> updateStatus()
            "connected" -> {
                shareBattery(id)
                NotesService.shareAll(id)
                phoneMedia?.share(id)
            }
            "clip" -> setClip(e.optString("text"))
            "pair_code" -> if (!MainActivity.visible) {
                post("pair", 2, "alerts") {
                    setContentTitle("$name wants to pair").setContentText("Code ${e.optString("code")}. Tap to compare it.").setContentIntent(open())
                }
            }
            "pair_done" -> notes.cancel("pair", 2)
            "offer" -> {
                val x = e.optString("xfer")
                post(x, 3, "alerts") {
                    setContentTitle("$name wants to send you files").setContentText("${e.optString("label")} (${size(e.optLong("bytes"))})").setContentIntent(open())
                    addAction(action("Accept", act("answer", "xfer" to x, "yes" to true)))
                    addAction(action("Decline", act("answer", "xfer" to x, "yes" to false)))
                }
            }
            "transfer" -> transfer(e)
            "direct" -> Direct.start(this, id, e.optString("ssid"), e.optString("pass"))
            "app" -> feature(id, name, e.getJSONObject("body"))
        }
    }

    private fun feature(id: String, name: String, b: JSONObject) {
        when (b.optString("k")) {
            "ring" -> ring(b.optBoolean("on"), name)
            "notify" -> if (b.optString("op") == "dismiss") NotesService.dismiss(b.optString("key"))
            "media" -> if (Core.settings.optBoolean("media")) phoneMedia?.handle(b)
            "screen" -> Screen.handle(this, id, name, b)
            "url" -> {
                val u = Uri.parse(b.optString("url"))
                if (u.scheme == "https" || u.scheme == "http") {
                    // Android does not let background apps open pages, so offer it instead.
                    val view = PendingIntent.getActivity(this, u.hashCode(), Intent(Intent.ACTION_VIEW, u).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK), PendingIntent.FLAG_IMMUTABLE)
                    post("url", u.hashCode(), "alerts") { setContentTitle("Link from $name").setContentText(u.toString()).setContentIntent(view).setAutoCancel(true) }
                }
            }
        }
    }

    private fun setClip(text: String) {
        val clip = ClipData.newPlainText("Pairova", text)
        if (Build.VERSION.SDK_INT >= 33) clip.description.extras = PersistableBundle().apply { putBoolean(ClipDescription.EXTRA_IS_SENSITIVE, true) }
        runCatching { getSystemService(ClipboardManager::class.java).setPrimaryClip(clip) }
    }

    private fun transfer(t: JSONObject) {
        val x = t.optString("xfer")
        val active = Core.transfers.values.any { it.optString("status") == "active" }
        busy(active)
        if (t.optString("status") != "waiting") notes.cancel(x, 3)
        val out = t.optBoolean("outgoing")
        val name = t.optString("name")
        when (t.optString("status")) {
            "active" -> post(x, 4, "progress") {
                val total = t.optLong("total")
                val pct = if (total > 0) (t.optLong("done") * 100 / total).toInt() else 0
                setContentTitle(if (out) "Sending to $name" else "Receiving from $name").setContentText(t.optString("label"))
                setSubText("${size(t.optLong("rate"))}/s").setProgress(100, pct, false).setOngoing(true).setContentIntent(open())
            }
            "done" -> {
                notes.cancel(x, 4)
                if (!out) {
                    val path = t.optString("path")
                    MediaScannerConnection.scanFile(this, arrayOf(path), null) { _, uri ->
                        main.post { received(x, name, t.optString("label"), uri) }
                    }
                }
            }
            "failed" -> {
                notes.cancel(x, 4)
                post(x, 5, "alerts") { setContentTitle("Couldn't transfer ${t.optString("label")}").setContentText(t.optString("error")).setContentIntent(open()).setAutoCancel(true) }
            }
            "cancelled" -> notes.cancel(x, 4)
        }
    }

    private fun received(x: String, name: String, label: String, uri: Uri?) = post(x, 5, "alerts") {
        val type = uri?.let { contentResolver.getType(it) }
        val intent = if (uri != null && type != null) {
            Intent(Intent.ACTION_VIEW).setDataAndType(uri, type).addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK)
        } else {
            Intent(android.app.DownloadManager.ACTION_VIEW_DOWNLOADS).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        }
        val pi = PendingIntent.getActivity(this@LinkService, x.hashCode(), intent, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
        setContentTitle("Received from $name").setContentText(label).setContentIntent(pi).setAutoCancel(true)
    }

    /** Stay awake and keep Wi-Fi at full speed, but only while bytes are moving. */
    private fun busy(on: Boolean) {
        if (on == (wake != null)) return
        if (on) {
            wake = getSystemService(PowerManager::class.java).newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "pairova:transfer").apply { acquire(6 * 60 * 60 * 1000L) }
            @Suppress("DEPRECATION")
            val mode = if (Build.VERSION.SDK_INT >= 34) WifiManager.WIFI_MODE_FULL_LOW_LATENCY else WifiManager.WIFI_MODE_FULL_HIGH_PERF
            wifi = applicationContext.getSystemService(WifiManager::class.java).createWifiLock(mode, "pairova:transfer").apply { acquire() }
        } else {
            wake?.let { if (it.isHeld) it.release() }
            wifi?.let { if (it.isHeld) it.release() }
            wake = null
            wifi = null
        }
    }

    private fun ring(on: Boolean, from: String = "") {
        tone?.stop()
        tone = null
        notes.cancel("ring", 6)
        if (!on) return
        val am = getSystemService(AudioManager::class.java)
        // Alarms play even when the ringer is off, which is the whole point.
        runCatching { am.setStreamVolume(AudioManager.STREAM_ALARM, am.getStreamMaxVolume(AudioManager.STREAM_ALARM), 0) }
        val uri = RingtoneManager.getDefaultUri(RingtoneManager.TYPE_ALARM) ?: RingtoneManager.getDefaultUri(RingtoneManager.TYPE_RINGTONE)
        tone = RingtoneManager.getRingtone(this, uri)?.apply {
            audioAttributes = AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_ALARM).build()
            if (Build.VERSION.SDK_INT >= 28) isLooping = true
            play()
        }
        post("ring", 6, "alerts") {
            setContentTitle("$from is looking for this phone").setContentText("Tap to stop the sound").setContentIntent(act("quiet")).setDeleteIntent(act("quiet")).setAutoCancel(true)
        }
        main.postDelayed({ ring(false) }, 60_000)
    }

    private fun updateStatus() {
        val s = statusText()
        if (s != shown) {
            shown = s
            notes.notify(1, status())
        }
    }

    private fun statusText(): String {
        val on = Core.online
        return when {
            on.isNotEmpty() -> "Connected to " + on.joinToString { it.optString("name") }
            Core.devices.any { it.optBoolean("paired") } -> "Waiting for your devices"
            else -> "Tap to pair a device"
        }
    }

    private fun status(): Notification = Notification.Builder(this, "link")
        .setSmallIcon(R.drawable.ic_note).setColor(getColor(R.color.blue)).setContentTitle(statusText())
        .setOngoing(true).setShowWhen(false).setContentIntent(open()).setDeleteIntent(act("again"))
        .addAction(action("Send clipboard", PendingIntent.getActivity(this, 1, ClipActivity.intent(this), PendingIntent.FLAG_IMMUTABLE)))
        .apply { if (Build.VERSION.SDK_INT >= 31) setForegroundServiceBehavior(Notification.FOREGROUND_SERVICE_IMMEDIATE) }
        .build()

    private fun open() = PendingIntent.getActivity(this, 0, Intent(this, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE)

    private fun act(name: String, vararg extra: Pair<String, Any>): PendingIntent {
        val i = Intent(this, LinkService::class.java).setAction(name)
        for ((k, v) in extra) if (v is Boolean) i.putExtra(k, v) else i.putExtra(k, v.toString())
        return PendingIntent.getService(this, (name + extra.joinToString { it.second.toString() }).hashCode(), i, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
    }

    private fun action(label: String, pi: PendingIntent) = Notification.Action.Builder(null, label, pi).build()

    private fun post(tag: String, id: Int, channel: String, build: Notification.Builder.() -> Unit) {
        notes.notify(tag, id, Notification.Builder(this, channel).setSmallIcon(R.drawable.ic_note).setColor(getColor(R.color.blue)).setOnlyAlertOnce(true).apply(build).build())
    }

    companion object {
        fun start(c: Context) { c.startForegroundService(Intent(c, LinkService::class.java)) }

        fun channels(c: Context) {
            val m = c.getSystemService(NotificationManager::class.java)
            m.createNotificationChannels(listOf(
                NotificationChannel("link", "Connection", NotificationManager.IMPORTANCE_LOW).apply { setShowBadge(false) },
                NotificationChannel("progress", "Transfers in progress", NotificationManager.IMPORTANCE_LOW).apply { setShowBadge(false) },
                // Near the top, where the Stop button is easy to find, but without a sound.
                NotificationChannel("screen", "Screen control", NotificationManager.IMPORTANCE_DEFAULT).apply { setSound(null, null); setShowBadge(false) },
                NotificationChannel("alerts", "Files, links and pairing", NotificationManager.IMPORTANCE_HIGH),
            ))
        }
    }
}
