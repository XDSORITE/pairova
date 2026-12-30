package io.github.xdsorite.pairova

import android.app.Notification
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.ServiceInfo
import android.content.res.Configuration
import android.media.projection.MediaProjection
import android.media.projection.MediaProjectionManager
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.PowerManager
import android.util.Log

/** Runs for one approved session and keeps its notification with the Stop button up. */
class ScreenService : Service() {
    private val main = Handler(Looper.getMainLooper())
    private var projection: MediaProjection? = null
    private var awake: PowerManager.WakeLock? = null
    private var wifi: WifiManager.WifiLock? = null
    var capture: Capture? = null; private set

    override fun onBind(i: Intent?): IBinder? = null

    override fun onStartCommand(i: Intent?, flags: Int, id: Int): Int {
        when (i?.action) {
            "stop" -> Screen.end(byHand = true)
            // Android 14 lets people swipe this away while the session keeps running.
            "again" -> renew()
            else -> begin()
        }
        if (Screen.viewer == null) stopSelf()
        return START_NOT_STICKY
    }

    fun renew() { if (Screen.viewer != null) getSystemService(NotificationManager::class.java).notify(8, note()) }

    private fun begin() {
        if (capture != null) return
        // Android wants this order: the person agrees, the service goes to the front, the capture starts.
        val shown = runCatching {
            if (Build.VERSION.SDK_INT >= 29) startForeground(8, note(), ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION) else startForeground(8, note())
        }.onFailure { Log.w("Pairova", "screen service", it) }.isSuccess
        val v = Screen.viewer
        val grant = Screen.grant
        if (!shown || v == null || grant == null) return Screen.end()
        Screen.service = this
        val app = applicationContext // Android keeps what it gets here for a while after the end
        val p = runCatching { app.getSystemService(MediaProjectionManager::class.java).getMediaProjection(android.app.Activity.RESULT_OK, grant) }.onFailure { Log.w("Pairova", "screen permission", it) }.getOrNull() ?: return Screen.end()
        projection = p
        p.registerCallback(stopped, main)
        registerReceiver(off, IntentFilter(Intent.ACTION_SCREEN_OFF))
        // Otherwise the screen would time out and lock while someone is watching it from the computer.
        @Suppress("DEPRECATION")
        awake = app.getSystemService(PowerManager::class.java).newWakeLock(PowerManager.SCREEN_DIM_WAKE_LOCK, "pairova:screen").apply { acquire(4 * 60 * 60 * 1000L) }
        @Suppress("DEPRECATION")
        val mode = if (Build.VERSION.SDK_INT >= 29) WifiManager.WIFI_MODE_FULL_LOW_LATENCY else WifiManager.WIFI_MODE_FULL_HIGH_PERF
        wifi = app.getSystemService(WifiManager::class.java).createWifiLock(mode, "pairova:screen").apply { acquire() }
        capture = Capture(app, p, v.max, v.fps, { mine { Screen.started() } }, { mine { Screen.end() } }).also { it.begin() }
    }

    /** The capture reports from its own thread, maybe after this session has ended. */
    private fun mine(act: () -> Unit) { main.post { if (Screen.service === this) act() } }

    private val stopped = object : MediaProjection.Callback() {
        override fun onStop() {
            Log.i("Pairova", "Android ended the screen session")
            // Mostly the person, from the status bar or by locking the phone.
            if (Screen.service === this@ScreenService) Screen.end(byHand = true)
        }
    }

    private val off = object : BroadcastReceiver() {
        override fun onReceive(c: Context, i: Intent) { if (Screen.service === this@ScreenService) Screen.end(byHand = true) }
    }

    /** Called by [Screen.end]. */
    fun finish() {
        if (Screen.service === this) Screen.service = null
        capture?.close()
        capture = null
        projection?.let { p ->
            p.unregisterCallback(stopped)
            runCatching { p.stop() }
            runCatching { unregisterReceiver(off) }
        }
        projection = null
        awake?.let { if (it.isHeld) it.release() }
        wifi?.let { if (it.isHeld) it.release() }
        awake = null
        wifi = null
        stopForeground(STOP_FOREGROUND_REMOVE)
        stopSelf()
    }

    override fun onConfigurationChanged(c: Configuration) {
        super.onConfigurationChanged(c)
        capture?.check()
    }

    override fun onDestroy() {
        if (Screen.service === this) Screen.end()
        super.onDestroy()
    }

    private fun act(name: String) = PendingIntent.getService(this, 8, Intent(this, ScreenService::class.java).setAction(name), PendingIntent.FLAG_IMMUTABLE)

    private fun note(): Notification {
        val name = Screen.viewer?.name.orEmpty()
        val touch = ControlService.on != null
        return Notification.Builder(this, "screen").setSmallIcon(R.drawable.ic_note).setColor(getColor(R.color.blue))
            .setContentTitle(if (touch) "$name can see and control this phone" else "$name can see this phone")
            .setContentText(if (touch) "Locking the phone also ends this." else "It can't touch anything until you allow that in Settings.")
            .setContentIntent(PendingIntent.getActivity(this, 0, Intent(this, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE))
            .addAction(Notification.Action.Builder(null, "Stop", act("stop")).build()).setDeleteIntent(act("again"))
            // Its own group, so Android doesn't fold it and hide the button.
            .setGroup("screen").setOngoing(true).setOnlyAlertOnce(true).setCategory(Notification.CATEGORY_SERVICE)
            .apply { if (Build.VERSION.SDK_INT >= 31) setForegroundServiceBehavior(Notification.FOREGROUND_SERVICE_IMMEDIATE) }
            .build()
    }
}
