package io.github.xdsorite.pairova

import android.annotation.SuppressLint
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
import android.view.MotionEvent
import android.view.View
import android.widget.FrameLayout
import org.json.JSONObject
import java.text.Normalizer
import java.util.UUID

/**
 * Lets one paired computer see and control this phone. Every session starts with a question on this
 * phone that names the computer, and then Android's own. Everything here runs on the main thread, and nothing runs between sessions.
 */
object Screen {
    /**
     * One request, and the session that may come of it. What the question says about the computer is
     * decided once, so that a computer can't change one half of it before the question opens.
     */
    class Viewer(val id: String, val name: String, val was: String, val warnings: List<String>, val max: Int, val fps: Int) {
        /** Random, because Android can bring back a question from before Pairova was restarted. */
        val key = UUID.randomUUID().toString()
    }

    /** When a computer may ask again. All times are from [SystemClock.elapsedRealtime]. */
    private class Rest {
        var refused = 0
        var until = 0L
        val asked = ArrayList<Long>()
    }

    private const val WAIT = 60_000L
    /** After anything but a no: enough to not get in the way of what the person does next. */
    private const val SHORT = 15_000L
    private const val LONGEST = 10 * 60_000L
    private const val FORGET = 60 * 60_000L
    /** This many questions that nobody said yes to, in this time, are enough. */
    private const val MOST = 5
    private const val SPAN = 10 * 60_000L
    private const val NOTE = 7
    private val main = Handler(Looper.getMainLooper())
    private val expire = Runnable { asking?.let { refuse(it, "timeout") } }
    private val rests = HashMap<String, Rest>()
    private var quiet = 0L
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
            "start" -> return ask(c, viewer(id, name, b.optInt("max", 1600).coerceIn(480, 2400), b.optInt("fps", 60).coerceIn(10, 60)))
            "stop" -> {
                asking?.let { if (it.id == id) { forget(); rest(id, false) } }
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

    private fun paired(id: String) = Core.devices.find { it.optBoolean("paired") && it.optString("id") == id }

    /** Names can change while connected, so take the newest one. A computer can call itself anything, also what another one is called. */
    private fun viewer(id: String, name: String, max: Int, fps: Int): Viewer {
        fun plain(n: String) = Normalizer.normalize(n, Normalizer.Form.NFKC).lowercase().let { t -> t.filter { it.isLetterOrDigit() }.ifEmpty { t } }
        val now = paired(id)?.optString("name")?.ifEmpty { null } ?: name
        val was = paired(id)?.optString("was").orEmpty()
        val others = Core.devices.filter { it.optBoolean("paired") && it.optString("id") != id }
        val same = others.any { listOf(it.optString("name"), it.optString("was")).any { n -> n.isNotEmpty() && plain(n) == plain(now) } }
        return Viewer(id, now, was, listOfNotNull(
            if (same) "Careful: you paired another device with this name." else null,
            if (was.isNotEmpty()) "It was called $was when you paired it." else null,
        ), max, fps)
    }

    /** `left` is in milliseconds. Older versions only know the "denied". */
    private fun no(id: String, why: String, left: Long = 0) = tell(id, "denied", "why" to why, "wait" to seconds(left))
    private fun seconds(ms: Long) = (ms + 999) / 1000

    private fun ask(c: Context, v: Viewer) {
        if (!Core.settings.optBoolean("screen") || !canShow(c)) return tell(v.id, "off")
        // The same computer starting over. It would take "ended" as the answer to its new request.
        if (viewer?.id == v.id) end(false)
        asking?.let { return if (it.id == v.id) tell(v.id, "asking") else no(v.id, "busy") }
        if (viewer != null) return no(v.id, "busy")
        val now = SystemClock.elapsedRealtime()
        val r = rests.getOrPut(v.id) { Rest() }
        r.asked.removeAll { now - it >= SPAN }
        val until = maxOf(quiet, r.until, if (r.asked.size >= MOST) r.asked[0] + SPAN else 0)
        if (now < until) return no(v.id, "wait", until - now)
        r.asked += now
        tell(v.id, "asking")
        asking = v
        main.postDelayed(expire, WAIT)
        val open = question(c, v)
        if (MainActivity.visible) return c.startActivity(open)
        val flags = PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
        val n = Notification.Builder(c, "alerts").setSmallIcon(R.drawable.ic_note).setColor(c.getColor(R.color.blue))
            .setContentTitle("${v.name} wants to control this phone").setContentText("Tap to answer")
            .setContentIntent(PendingIntent.getActivity(c, NOTE, open, flags))
            .setDeleteIntent(PendingIntent.getService(c, NOTE, Intent(c, LinkService::class.java).setAction("screen_no").putExtra("key", v.key), flags))
            .setAutoCancel(true).setTimeoutAfter(WAIT).build()
        c.getSystemService(NotificationManager::class.java).notify("screen", NOTE, n)
    }

    private fun question(c: Context, v: Viewer) = Intent(c, ScreenActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK).putExtra("key", v.key)

    /**
     * Someone opened Pairova by itself instead of tapping the notification, or left the question with
     * Home. It isn't among the recent apps, so this is the way back. Android brings an open one to the front.
     */
    fun remind(c: Context) { asking?.let { c.startActivity(question(c, it)) } }

    /** Take the question away again. */
    private fun forget() {
        asking = null
        main.removeCallbacks(expire)
        Core.app.getSystemService(NotificationManager::class.java).cancel("screen", NOTE)
        windows.toList().forEach { it.close() }
    }

    /**
     * That computer has to wait now. After a no it is 30 seconds, then twice as long each time, until
     * it has left the person alone for an hour. And no other one gets to ask right away, while a
     * finger may still be coming down. Returns how long it is.
     */
    private fun rest(id: String, no: Boolean): Long {
        val now = SystemClock.elapsedRealtime()
        val r = rests.getOrPut(id) { Rest() }
        if (no) {
            if (now - r.until > FORGET) r.refused = 0
            r.refused++
        }
        val long = if (no) minOf(30_000L shl minOf(r.refused - 1, 7), LONGEST) else SHORT
        r.until = now + long
        quiet = now + 5_000
        return long
    }

    /** Only the request that is open right now can be answered. */
    fun current(key: String?) = asking?.takeIf { it.key == key }

    /** Only "refused" is the person's no. The rest just didn't come to an answer. */
    fun refuse(v: Viewer, why: String = "refused") {
        if (asking !== v) return
        forget()
        no(v.id, why, rest(v.id, why == "refused"))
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

    /** After the person ended it, the computer can't ask again while they are still busy with that. */
    fun end(say: Boolean = true, byHand: Boolean = false) {
        val v = viewer ?: return
        viewer = null
        told = false
        grant = null
        ControlService.on?.letGo()
        if (Core.running) Core.nativeScreenClose()
        service?.finish()
        val left = if (byHand) rest(v.id, false) else 0
        if (say) tell(v.id, "ended", "wait" to seconds(left))
    }

    /** End when the reason for a session is gone: the setting, the pairing or the link. */
    fun watch(e: JSONObject) {
        // The question would show a name that is no longer true, or miss a warning. Text that changes under a finger is no better.
        if (e.optString("ev") == "state") asking?.let { a ->
            if (paired(a.id)?.let { it.optString("name") != a.name || it.optString("was") != a.was } == true) refuse(a, "renamed")
        }
        val v = viewer ?: asking ?: return
        val over = when (e.optString("ev")) {
            "state" -> !Core.settings.optBoolean("screen") || paired(v.id) == null
            "disconnected" -> e.optString("id") == v.id
            // Can arrive late for an earlier session, so it only counts once this one had a viewer.
            "screen_gone" -> e.optString("id") == v.id && service?.capture?.linked == true
            else -> false
        }
        if (over) stop()
    }

    fun stop() {
        asking?.let { refuse(it, "gone") }
        end()
    }
}

/** Says which computer is asking, which Android's own question doesn't, and then shows that one. */
class ScreenActivity : Activity() {
    private var viewer: Screen.Viewer? = null
    private var done = false

    @SuppressLint("ClickableViewAccessibility") // the listener only looks, and a click stays a click
    override fun onCreate(s: Bundle?) {
        super.onCreate(s)
        val v = Screen.current(intent.getStringExtra("key"))
        viewer = v
        if (v == null) {
            // Left over from a request that is no longer open. A newer one gets its own window.
            close()
            return Screen.remind(this)
        }
        Screen.windows.toList().forEach { it.close() } // opened twice
        Screen.windows += this
        getSystemService(NotificationManager::class.java).cancel("screen", 7)
        val yes = button("Continue", true) { system() }.enable(false)
        // Another app could lie on top and hide what this is about. Older versions can't hide it, only tell.
        if (Build.VERSION.SDK_INT >= 31) window.setHideOverlayWindows(true)
        val covered = label("Another app is showing something on top of this. Close it there, then press Continue again.", 15f, R.color.bad, true)
        covered.visibility = View.GONE
        yes.setOnTouchListener { b, e ->
            val hidden = e.flags and (MotionEvent.FLAG_WINDOW_IS_OBSCURED or if (Build.VERSION.SDK_INT >= 29) MotionEvent.FLAG_WINDOW_IS_PARTIALLY_OBSCURED else 0) != 0
            if (hidden) {
                b.isPressed = false
                covered.visibility = View.VISIBLE
            }
            hidden
        }
        // This can appear under a finger that was about to tap something else.
        yes.postDelayed({ yes.enable(true) }, 1000)
        val box = column(24) {
            put(label("${v.name} wants to see and control this phone", 22f, bold = true))
            v.warnings.forEach { put(label(it, 15f, R.color.bad, true), 10) }
            put(label("It will see everything on the screen until you stop it or lock the phone. If you didn't start this yourself, decline.", 15f, R.color.soft), 10)
            put(covered, 10)
            put(yes, 18)
            put(button("Decline") { Screen.refuse(v) }, 10)
        }
        box.background = shape(R.color.page, 24)
        fit(FrameLayout(this).apply { addView(box, FrameLayout.LayoutParams(-1, -2, Gravity.BOTTOM)) })
    }

    private fun system() {
        val v = viewer ?: return
        val m = applicationContext.getSystemService(MediaProjectionManager::class.java)
        // Touches are placed on the whole screen, so don't offer to share a single app.
        val question = if (Build.VERSION.SDK_INT >= 34) m.createScreenCaptureIntent(MediaProjectionConfig.createConfigForDefaultDisplay()) else m.createScreenCaptureIntent()
        @Suppress("DEPRECATION")
        runCatching { startActivityForResult(question, 1) }.onFailure { Screen.refuse(v, "gone") }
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

    /** Going back is a no. */
    private fun left() { if (isFinishing && !done) viewer?.let { Screen.refuse(it) } }

    // Before Pairova's own page comes back, or that would open the question again.
    override fun onPause() { left(); super.onPause() }

    override fun onDestroy() {
        Screen.windows -= this
        left()
        super.onDestroy()
    }
}
