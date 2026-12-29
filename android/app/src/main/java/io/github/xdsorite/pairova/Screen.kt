package io.github.xdsorite.pairova

import android.app.Activity
import android.app.Notification
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.media.projection.MediaProjectionConfig
import android.media.projection.MediaProjectionManager
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.widget.Toast
import org.json.JSONObject

/**
 * Lets one paired computer see and control this phone. Every session starts with Android's own
 * question on this phone. Everything here runs on the main thread, and nothing runs between sessions.
 */
object Screen {
    class Viewer(val id: String, val name: String, val max: Int, val fps: Int)

    private const val WAIT = 60_000L
    private const val NOTE = 7
    private val main = Handler(Looper.getMainLooper())
    private val expire = Runnable { refuse() }

    /** Waiting for an answer on this phone. */
    var asking: Viewer? = null; private set
    /** Approved, and not over yet. */
    var viewer: Viewer? = null; private set
    var grant: Intent? = null; private set
    var window: ScreenActivity? = null
    var service: ScreenService? = null

    private fun tell(id: String, op: String, vararg more: Pair<String, Any?>) = Core.feature(id, "k" to "screen", "op" to op, *more)

    /** Without its notification a session would have no visible Stop button, so it needs one. */
    fun canShow(c: Context): Boolean {
        val m = c.getSystemService(NotificationManager::class.java)
        LinkService.channels(c)
        return m.areNotificationsEnabled() && m.getNotificationChannel("screen")?.importance != NotificationManager.IMPORTANCE_NONE
    }

    fun handle(c: Context, id: String, name: String, b: JSONObject) {
        when (b.optString("op")) {
            "start" -> return ask(c, Viewer(id, name, b.optInt("max", 1600).coerceIn(480, 2400), b.optInt("fps", 60).coerceIn(10, 60)))
            "stop" -> {
                if (asking?.id == id) forget()
                if (viewer?.id == id) end()
                return
            }
        }
        // Everything else needs a running session with this same device.
        if (viewer?.id != id) return
        val capture = service?.capture ?: return
        if (b.optString("op") == "key_frame") return capture.wantKey()
        val hand = ControlService.on ?: return
        when (b.optString("op")) {
            "touch" -> {
                val (x, y) = capture.point(b.optDouble("x"), b.optDouble("y")) ?: return
                hand.touch(b.optString("a"), x, y)
            }
            "scroll" -> {
                val (x, y) = capture.point(b.optDouble("x"), b.optDouble("y")) ?: return
                val dx = b.optDouble("dx", 0.0)
                val dy = b.optDouble("dy", 0.0)
                if (dx.isFinite() && dy.isFinite()) hand.scroll(x, y, dx.coerceIn(-20.0, 20.0).toFloat(), dy.coerceIn(-20.0, 20.0).toFloat())
            }
            "text" -> hand.type(b.optString("text").take(1000))
            "key" -> hand.key(b.optString("key"))
        }
    }

    private fun ask(c: Context, v: Viewer) {
        if (!Core.settings.optBoolean("screen") || !canShow(c)) return tell(v.id, "off")
        if (viewer?.id == v.id) end()
        if (viewer != null || (asking != null && asking?.id != v.id)) return tell(v.id, "denied")
        tell(v.id, "asking")
        if (asking != null) return
        asking = v
        main.postDelayed(expire, WAIT)
        val open = Intent(c, ScreenActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        if (MainActivity.visible) return c.startActivity(open)
        val n = Notification.Builder(c, "alerts").setSmallIcon(R.drawable.ic_note).setColor(c.getColor(R.color.blue))
            .setContentTitle("${v.name} wants to control this phone").setContentText("Tap to answer")
            .setContentIntent(PendingIntent.getActivity(c, NOTE, open, PendingIntent.FLAG_IMMUTABLE))
            .setDeleteIntent(PendingIntent.getService(c, NOTE, Intent(c, LinkService::class.java).setAction("screen_no"), PendingIntent.FLAG_IMMUTABLE))
            .setAutoCancel(true).setTimeoutAfter(WAIT).build()
        c.getSystemService(NotificationManager::class.java).notify("screen", NOTE, n)
    }

    /** Take the question away again. */
    private fun forget() {
        asking = null
        main.removeCallbacks(expire)
        Core.app.getSystemService(NotificationManager::class.java).cancel("screen", NOTE)
        window?.close()
    }

    fun refuse() {
        val v = asking ?: return
        forget()
        tell(v.id, "denied")
    }

    fun allow(a: Activity, data: Intent) {
        val v = asking ?: return // too late, or the computer gave up
        viewer = v
        grant = data
        runCatching { a.startForegroundService(Intent(a, ScreenService::class.java)) }.onFailure { end() }
        forget()
    }

    /** The picture is ready to be fetched. */
    fun started() {
        val v = viewer ?: return
        Core.nativeScreenOpen(v.id)
        service?.capture?.serve()
        tell(v.id, "started", "touch" to (ControlService.on != null))
    }

    /** The person turned the accessibility service on or off in the middle of a session. */
    fun touchChanged() {
        val v = viewer ?: return
        if (service?.capture?.linked == true) tell(v.id, "started", "touch" to (ControlService.on != null))
        service?.renew()
    }

    fun end() {
        val v = viewer ?: return
        viewer = null
        grant = null
        ControlService.on?.letGo()
        if (Core.running) Core.nativeScreenClose()
        service?.finish()
        tell(v.id, "ended")
    }

    /** End when the reason for a session is gone: the setting, the pairing or the link. */
    fun watch(e: JSONObject) {
        val v = viewer ?: asking ?: return
        val over = when (e.optString("ev")) {
            "state" -> !Core.settings.optBoolean("screen") || Core.devices.none { it.optString("id") == v.id && it.optBoolean("paired") }
            "disconnected" -> e.optString("id") == v.id
            // Can arrive late for an earlier session, so it only counts once this one had a viewer.
            "screen_gone" -> e.optString("id") == v.id && service?.capture?.linked == true
            else -> false
        }
        if (over) stop()
    }

    fun stop() {
        refuse()
        end()
    }
}

/** An empty window that only exists to show Android's question about sharing the screen. */
class ScreenActivity : Activity() {
    override fun onCreate(s: Bundle?) {
        super.onCreate(s)
        val v = Screen.asking ?: return finish()
        Screen.window = this
        getSystemService(NotificationManager::class.java).cancel("screen", 7)
        if (s != null) return // turned while the question was open
        // Android's question does not say which computer is asking.
        Toast.makeText(this, "${v.name} wants to control this phone", Toast.LENGTH_LONG).show()
        val m = getSystemService(MediaProjectionManager::class.java)
        // Touches are placed on the whole screen, so don't offer to share a single app.
        val question = if (Build.VERSION.SDK_INT >= 34) m.createScreenCaptureIntent(MediaProjectionConfig.createConfigForDefaultDisplay()) else m.createScreenCaptureIntent()
        @Suppress("DEPRECATION")
        runCatching { startActivityForResult(question, 1) }.onFailure { Screen.refuse() }
    }

    @Deprecated("Deprecated in Java")
    override fun onActivityResult(code: Int, result: Int, data: Intent?) {
        if (result == RESULT_OK && data != null) Screen.allow(this, data) else Screen.refuse()
        finish()
    }

    fun close() {
        finishActivity(1)
        finish()
    }

    override fun onDestroy() {
        if (Screen.window === this) Screen.window = null
        super.onDestroy()
    }
}
