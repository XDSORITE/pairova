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
import android.os.SystemClock
import android.view.Gravity
import android.widget.FrameLayout
import org.json.JSONObject
import java.text.Normalizer

/**
 * Lets one paired computer see and control this phone. Every session starts with a question on this
 * phone that names the computer, and then Android's own. Everything here runs on the main thread, and nothing runs between sessions.
 */
object Screen {
    /** One request, and the session that may come of it. */
    class Viewer(val id: String, val name: String, val max: Int, val fps: Int) { val number = ++count }

    /** Don't ask again before `until`, on [SystemClock.elapsedRealtime]. */
    private class Rest(val times: Int, val until: Long)

    private const val WAIT = 60_000L
    private const val NOTE = 7
    private val main = Handler(Looper.getMainLooper())
    private val expire = Runnable { asking?.let { refuse(it) } }
    private val rests = HashMap<String, Rest>()
    private var quiet = 0L
    private var count = 0
    private var told = false // the computer knows that the session started

    /** Waiting for an answer on this phone. */
    var asking: Viewer? = null; private set
    /** Approved, and not over yet. */
    var viewer: Viewer? = null; private set
    var grant: Intent? = null; private set
    val windows = LinkedHashSet<ScreenActivity>()
    var service: ScreenService? = null

    private fun tell(id: String, op: String, vararg more: Pair<String, Any?>) = Core.feature(id, "k" to "screen", "op" to op, *more)

    /** The question can come as a notification, and the Stop button is in one, so both have to be allowed. */
    fun canShow(c: Context): Boolean {
        val m = c.getSystemService(NotificationManager::class.java)
        LinkService.channels(c)
        return m.areNotificationsEnabled() && listOf("screen", "alerts").all { m.getNotificationChannel(it)?.importance != NotificationManager.IMPORTANCE_NONE }
    }

    fun handle(c: Context, id: String, name: String, b: JSONObject) {
        when (b.optString("op")) {
            "start" -> return ask(c, Viewer(id, nameOf(id, name), b.optInt("max", 1600).coerceIn(480, 2400), b.optInt("fps", 60).coerceIn(10, 60)))
            "stop" -> {
                asking?.let { if (it.id == id) { forget(); rest(id) } }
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

    /** Names can change while connected, so take the newest one. */
    private fun nameOf(id: String, name: String) = Core.devices.find { it.optString("id") == id }?.optString("name")?.ifEmpty { null } ?: name

    private fun ask(c: Context, v: Viewer) {
        if (!Core.settings.optBoolean("screen") || !canShow(c)) return tell(v.id, "off")
        // The same computer starting over. It would take "ended" as the answer to its new request.
        if (viewer?.id == v.id) end(false)
        asking?.let { return tell(v.id, if (it.id == v.id) "asking" else "denied") }
        val now = SystemClock.elapsedRealtime()
        if (viewer != null || now < quiet || now < (rests[v.id]?.until ?: 0)) return tell(v.id, "denied")
        tell(v.id, "asking")
        asking = v
        main.postDelayed(expire, WAIT)
        val open = question(c, v)
        if (MainActivity.visible) return c.startActivity(open)
        val flags = PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
        val n = Notification.Builder(c, "alerts").setSmallIcon(R.drawable.ic_note).setColor(c.getColor(R.color.blue))
            .setContentTitle("${v.name} wants to control this phone").setContentText("Tap to answer")
            .setContentIntent(PendingIntent.getActivity(c, NOTE, open, flags))
            .setDeleteIntent(PendingIntent.getService(c, NOTE, Intent(c, LinkService::class.java).setAction("screen_no").putExtra("number", v.number), flags))
            .setAutoCancel(true).setTimeoutAfter(WAIT).build()
        c.getSystemService(NotificationManager::class.java).notify("screen", NOTE, n)
    }

    private fun question(c: Context, v: Viewer) = Intent(c, ScreenActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK).putExtra("number", v.number)

    /** Someone opened Pairova by itself instead of tapping the notification. */
    fun remind(c: Context) { asking?.let { if (windows.isEmpty()) c.startActivity(question(c, it)) } }

    /** Take the question away again. */
    private fun forget() {
        asking = null
        main.removeCallbacks(expire)
        Core.app.getSystemService(NotificationManager::class.java).cancel("screen", NOTE)
        windows.toList().forEach { it.close() }
    }

    /**
     * After a request that wasn't approved, that computer has to wait: 30 seconds, then twice as long
     * each time. And no other one gets to ask right away, while a finger may still be coming down.
     */
    private fun rest(id: String) {
        val now = SystemClock.elapsedRealtime()
        val times = (rests[id]?.times ?: 0) + 1
        rests[id] = Rest(times, now + (30_000L shl minOf(times - 1, 7)))
        quiet = now + 5_000
    }

    /** Only the request that is open right now can be answered. */
    fun current(number: Int) = asking?.takeIf { it.number == number }

    fun refuse(v: Viewer) {
        if (asking !== v) return
        forget()
        rest(v.id)
        tell(v.id, "denied")
    }

    fun allow(a: Activity, v: Viewer, data: Intent) {
        if (asking !== v || viewer != null) return // too late, or the computer gave up
        rests.remove(v.id)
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
        told = true
        tell(v.id, "started", "touch" to (ControlService.on != null))
    }

    /** The person turned the accessibility service on or off in the middle of a session. */
    fun touchChanged() {
        val v = viewer ?: return
        if (told) tell(v.id, "started", "touch" to (ControlService.on != null))
        service?.renew()
    }

    fun end(say: Boolean = true) {
        val v = viewer ?: return
        viewer = null
        told = false
        grant = null
        ControlService.on?.letGo()
        if (Core.running) Core.nativeScreenClose()
        service?.finish()
        if (say) tell(v.id, "ended")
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
        asking?.let { refuse(it) }
        end()
    }
}

/** Says which computer is asking, which Android's own question doesn't, and then shows that one. */
class ScreenActivity : Activity() {
    private var viewer: Screen.Viewer? = null
    private var done = false

    override fun onCreate(s: Bundle?) {
        super.onCreate(s)
        val v = Screen.current(intent.getIntExtra("number", 0))
        viewer = v
        // Opened twice, or left over from a request that is no longer open.
        Screen.windows.toList().forEach { it.close() }
        if (v == null) return close()
        Screen.windows += this
        getSystemService(NotificationManager::class.java).cancel("screen", 7)
        val yes = button("Continue", true) { system() }.enable(false)
        // Another app could lie on top and hide what this is about.
        yes.filterTouchesWhenObscured = true
        // This can appear under a finger that was about to tap something else.
        yes.postDelayed({ yes.enable(true) }, 1000)
        val box = column(24) {
            put(label("${v.name} wants to see and control this phone", 22f, bold = true))
            warnings(v).forEach { put(label(it, 15f, R.color.bad, true), 10) }
            put(label("It will see everything on the screen until you stop it or lock the phone. If you didn't start this yourself, decline.", 15f, R.color.soft), 10)
            put(yes, 18)
            put(button("Decline") { Screen.refuse(v) }, 10)
        }
        box.background = shape(R.color.page, 24)
        fit(FrameLayout(this).apply { addView(box, FrameLayout.LayoutParams(-1, -2, Gravity.BOTTOM)) })
    }

    /** A computer can call itself anything, also what another one is called. */
    private fun warnings(v: Screen.Viewer): List<String> {
        fun plain(n: String) = Normalizer.normalize(n, Normalizer.Form.NFKC).lowercase().let { t -> t.filter { it.isLetterOrDigit() }.ifEmpty { t } }
        val paired = Core.devices.filter { it.optBoolean("paired") }
        val was = paired.find { it.optString("id") == v.id }?.optString("was").orEmpty()
        val same = paired.any { it.optString("id") != v.id && listOf(it.optString("name"), it.optString("was")).any { n -> n.isNotEmpty() && plain(n) == plain(v.name) } }
        return listOfNotNull(
            if (same) "Careful: you paired another device with this name." else null,
            if (was.isNotEmpty()) "It was called $was when you paired it." else null,
        )
    }

    private fun system() {
        val v = viewer ?: return
        val m = applicationContext.getSystemService(MediaProjectionManager::class.java)
        // Touches are placed on the whole screen, so don't offer to share a single app.
        val question = if (Build.VERSION.SDK_INT >= 34) m.createScreenCaptureIntent(MediaProjectionConfig.createConfigForDefaultDisplay()) else m.createScreenCaptureIntent()
        @Suppress("DEPRECATION")
        runCatching { startActivityForResult(question, 1) }.onFailure { Screen.refuse(v) }
    }

    @Deprecated("Deprecated in Java")
    override fun onActivityResult(code: Int, result: Int, data: Intent?) {
        val v = viewer
        if (done || v == null) return
        if (result == RESULT_OK && data != null) Screen.allow(this, v, data) else Screen.refuse(v)
        close()
    }

    fun close() {
        done = true
        finishActivity(1)
        finish()
    }

    override fun onDestroy() {
        Screen.windows -= this
        // Going back is a no.
        if (isFinishing && !done) viewer?.let { Screen.refuse(it) }
        super.onDestroy()
    }
}
