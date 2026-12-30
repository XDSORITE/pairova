package io.github.xdsorite.pairova

import android.accessibilityservice.AccessibilityService
import android.accessibilityservice.GestureDescription
import android.accessibilityservice.GestureDescription.StrokeDescription
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.graphics.Path
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.provider.Settings
import android.view.KeyCharacterMap
import android.view.KeyEvent
import android.view.accessibility.AccessibilityEvent
import android.view.accessibility.AccessibilityNodeInfo
import android.view.inputmethod.EditorInfo
import kotlin.math.abs

/**
 * Taps, scrolls and types for a computer that was approved on this phone. Only [Screen] calls it,
 * and only during a session. It asks Android for no events. On Android 13 and newer it can't read
 * windows at all; older versions need that to put text into the field that has the cursor.
 */
class ControlService : AccessibilityService() {
    override fun onServiceConnected() { on = this; Screen.touchChanged() }
    override fun onAccessibilityEvent(e: AccessibilityEvent?) {}
    override fun onInterrupt() {}
    override fun onUnbind(i: Intent?): Boolean { gone(); return false }
    override fun onDestroy() { gone(); super.onDestroy() }
    private fun gone() { if (on === this) { on = null; Screen.touchChanged() } }

    // Touch. Android plays one piece of a gesture at a time, and a new piece cancels a running one.
    // So steps wait here, and each piece starts when the one before it has finished.

    private class Step(val kind: String, val x: Int, val y: Int)
    private val steps = ArrayDeque<Step>()
    private var stroke: StrokeDescription? = null // the finger is down
    private var x = 0
    private var y = 0
    private var busy = false
    private var down = false // what the computer thinks
    private var downAt = 0L
    private var turnX = 0f
    private var turnY = 0f

    fun touch(kind: String, x: Int, y: Int) {
        when (kind) {
            "down" -> {
                if (down) steps += Step("up", x, y)
                down = true
            }
            "move" -> {
                if (!down) return
                // Far behind: only the newest place matters.
                if (steps.size > 60 && steps.last().kind == "move") steps.removeLast()
            }
            "up" -> {
                if (!down) return
                down = false
            }
            else -> return
        }
        if (steps.size > 200) return letGo()
        steps += Step(kind, x, y)
        next()
    }

    /** Lift the finger, for when a session ends in the middle of a drag. */
    fun letGo() {
        steps.clear()
        turnX = 0f
        turnY = 0f
        down = false
        secret = ""
        secretIn = null
        main.removeCallbacksAndMessages(null)
        waiting = 0
        turn = 0
        afterKey = 0
        if (stroke != null) steps += Step("up", x, y)
        next()
    }

    private fun next() {
        if (busy) return
        val s = steps.removeFirstOrNull() ?: return wheel()
        val old = stroke
        if (s.kind == "down") {
            x = s.x
            y = s.y
            downAt = SystemClock.uptimeMillis()
            return play(StrokeDescription(Path().apply { moveTo(x.toFloat(), y.toFloat()) }, 0, 1, true), true)
        }
        if (old == null) return next() // someone touched the screen and ended this gesture
        // Whole pixels, because each piece must start exactly where the last one ended.
        val path = Path().apply { moveTo(x.toFloat(), y.toFloat()) }
        var last = s
        if (s.x != x || s.y != y) path.lineTo(s.x.toFloat(), s.y.toFloat())
        while (last.kind == "move" && steps.firstOrNull()?.kind == "move") {
            val n = steps.removeFirst()
            if (n.x != last.x || n.y != last.y) path.lineTo(n.x.toFloat(), n.y.toFloat())
            last = n
        }
        val still = last.x == x && last.y == y
        if (last.kind == "move" && still) return next()
        x = last.x
        y = last.y
        val more = last.kind == "move"
        // A touchpad's click has no length, and Android then misses the second one of a pair.
        val time = if (still) (60 - (SystemClock.uptimeMillis() - downAt)).coerceAtLeast(1) else 12
        play(old.continueStroke(path, 0, time, more), more)
    }

    private fun play(s: StrokeDescription, more: Boolean) {
        busy = true
        stroke = if (more) s else null
        val done = object : GestureResultCallback() {
            override fun onCompleted(g: GestureDescription?) { busy = false; next() }
            override fun onCancelled(g: GestureDescription?) { busy = false; stroke = null; next() }
        }
        val sent = runCatching { dispatchGesture(GestureDescription.Builder().addStroke(s).build(), done, null) }.getOrDefault(false)
        if (!sent) {
            busy = false
            stroke = null
            steps.clear()
        }
    }

    private var wheelX = 0
    private var wheelY = 0

    /** In notches. Positive is up and left. */
    fun scroll(x: Int, y: Int, dx: Float, dy: Float) {
        if (down) return
        wheelX = x
        wheelY = y
        turnX = (turnX + dx).coerceIn(-20f, 20f)
        turnY = (turnY + dy).coerceIn(-20f, 20f)
        next()
    }

    /** Turn what the wheel has collected into one swipe, which drags the page along. */
    private fun wheel() {
        val notch = 72 * resources.displayMetrics.density
        val upright = abs(turnY) >= abs(turnX)
        val turn = if (upright) turnY else turnX
        if (abs(turn) < 0.3f || stroke != null) return
        turnX = 0f
        turnY = 0f
        val m = resources.displayMetrics
        // Stay away from the edges, where a swipe means back, home or notifications.
        val size = if (upright) m.heightPixels else m.widthPixels
        val low = size / 10
        val high = size - low
        val way = (turn * notch).toInt().coerceIn(-size * 6 / 10, size * 6 / 10)
        val start = (if (upright) wheelY else wheelX).coerceIn(low - minOf(way, 0), high - maxOf(way, 0))
        val path = Path().apply {
            if (upright) { moveTo(wheelX.toFloat(), start.toFloat()); lineTo(wheelX.toFloat(), (start + way).toFloat()) }
            else { moveTo(start.toFloat(), wheelY.toFloat()); lineTo((start + way).toFloat(), wheelY.toFloat()) }
        }
        play(StrokeDescription(path, 0, 120, false), false)
    }

    // Keys and text. An app gets to a key a moment later than to text, so text sent right after a key
    // would overtake it. It waits a little instead, and whatever follows stays in line behind it.

    private val main = Handler(Looper.getMainLooper())
    private var waiting = 0
    private var turn = 0L // of the last one in line
    private var afterKey = 0L

    private fun inLine(key: Boolean, what: () -> Unit) {
        if (waiting > 200) return
        val now = SystemClock.uptimeMillis()
        turn = maxOf(now, turn, if (key) 0 else afterKey)
        if (key) afterKey = turn + 80
        if (turn == now && waiting == 0) return what()
        waiting++
        main.postAtTime({ waiting--; what() }, turn)
    }

    fun key(name: String) = inLine(true) { press(name) }

    fun type(text: String) {
        if (text.isEmpty()) return
        if (Build.VERSION.SDK_INT < 33) return edit { t, a, b -> t.replaceRange(a, b, text) to a + text.length }
        inLine(false) { inputMethod?.takeIf { it.currentInputStarted }?.currentInputConnection?.commitText(text, 1, null) }
    }

    private fun press(name: String) {
        val global = when (name) {
            "back" -> GLOBAL_ACTION_BACK
            "home" -> GLOBAL_ACTION_HOME
            "recents" -> GLOBAL_ACTION_RECENTS
            "notifications" -> GLOBAL_ACTION_NOTIFICATIONS
            else -> 0
        }
        if (global != 0) {
            performGlobalAction(global)
            return
        }
        if (Build.VERSION.SDK_INT < 33) return editKey(name)
        val code = when (name) {
            "enter" -> KeyEvent.KEYCODE_ENTER
            "backspace" -> KeyEvent.KEYCODE_DEL
            "delete" -> KeyEvent.KEYCODE_FORWARD_DEL
            "left" -> KeyEvent.KEYCODE_DPAD_LEFT
            "right" -> KeyEvent.KEYCODE_DPAD_RIGHT
            "up" -> KeyEvent.KEYCODE_DPAD_UP
            "down" -> KeyEvent.KEYCODE_DPAD_DOWN
            else -> return
        }
        val field = inputMethod?.takeIf { it.currentInputStarted }
        val link = field?.currentInputConnection
        if (link == null) {
            // No text field has the cursor. Arrows and Enter can still move around and choose.
            val move = when (name) {
                "left" -> GLOBAL_ACTION_DPAD_LEFT
                "right" -> GLOBAL_ACTION_DPAD_RIGHT
                "up" -> GLOBAL_ACTION_DPAD_UP
                "down" -> GLOBAL_ACTION_DPAD_DOWN
                "enter" -> GLOBAL_ACTION_DPAD_CENTER
                else -> return
            }
            performGlobalAction(move)
            return
        }
        if (name == "enter") {
            // Search, Go or Send, if the field has such a button on the phone's keyboard.
            val o = field.currentInputEditorInfo?.imeOptions ?: 0
            val action = o and EditorInfo.IME_MASK_ACTION
            if (o and EditorInfo.IME_FLAG_NO_ENTER_ACTION == 0 && action != EditorInfo.IME_ACTION_NONE && action != EditorInfo.IME_ACTION_UNSPECIFIED) return link.performEditorAction(action)
        }
        val now = SystemClock.uptimeMillis()
        for (a in intArrayOf(KeyEvent.ACTION_DOWN, KeyEvent.ACTION_UP)) link.sendKeyEvent(KeyEvent(now, now, a, code, 0, 0, KeyCharacterMap.VIRTUAL_KEYBOARD, 0, KeyEvent.FLAG_SOFT_KEYBOARD or KeyEvent.FLAG_KEEP_TOUCH_MODE))
    }

    // Android 12 and older have no way to type, only to replace what a field holds.

    private fun editKey(name: String) {
        when (name) {
            "backspace" -> edit { t, a, b -> if (a < b) t.removeRange(a, b) to a else if (a > 0) back(t, a).let { t.removeRange(it, a) to it } else null }
            "delete" -> edit { t, a, b -> if (a < b) t.removeRange(a, b) to a else if (a < t.length) t.removeRange(a, t.offsetByCodePoints(a, 1)) to a else null }
            "left" -> edit { t, a, _ -> if (a > 0) t to back(t, a) else null }
            "right" -> edit { t, _, b -> if (b < t.length) t to t.offsetByCodePoints(b, 1) else null }
            "enter" -> {
                val f = findFocus(AccessibilityNodeInfo.FOCUS_INPUT) ?: return
                if (Build.VERSION.SDK_INT >= 30 && f.performAction(AccessibilityNodeInfo.AccessibilityAction.ACTION_IME_ENTER.id)) return
                if (f.isMultiLine) type("\n")
            }
        }
    }

    private fun back(t: String, at: Int) = t.offsetByCodePoints(at, -1)

    private var secret = ""
    private var secretIn: AccessibilityNodeInfo? = null

    private fun edit(change: (String, Int, Int) -> Pair<String, Int>?) {
        val f = findFocus(AccessibilityNodeInfo.FOCUS_INPUT)?.takeIf { it.refresh() && it.isEditable } ?: return
        val hint = f.isShowingHintText
        var old = if (hint) "" else f.text?.toString().orEmpty()
        // A password only shows as dots here, and writing those back would ruin it. So work with
        // what was typed from the computer, and leave the field alone if that isn't what it holds.
        if (f.isPassword) {
            if (old.isEmpty()) secret = ""
            else if (f != secretIn || old.length != secret.length) return
            else old = secret
        }
        val a = f.textSelectionStart.let { if (it < 0) old.length else it.coerceAtMost(old.length) }
        val b = f.textSelectionEnd.let { if (it < 0) old.length else it.coerceAtMost(old.length) }
        val (new, at) = change(old, minOf(a, b), maxOf(a, b)) ?: return
        if (f.isPassword) {
            secret = new
            secretIn = f
        }
        if (new != old) f.performAction(AccessibilityNodeInfo.ACTION_SET_TEXT, Bundle().apply { putCharSequence(AccessibilityNodeInfo.ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE, new) })
        f.performAction(AccessibilityNodeInfo.ACTION_SET_SELECTION, Bundle().apply {
            putInt(AccessibilityNodeInfo.ACTION_ARGUMENT_SELECTION_START_INT, at)
            putInt(AccessibilityNodeInfo.ACTION_ARGUMENT_SELECTION_END_INT, at)
        })
    }

    companion object {
        /** Set while Android has the service running. */
        var on: ControlService? = null; private set

        fun allowed(c: Context) = Settings.Secure.getString(c.contentResolver, Settings.Secure.ENABLED_ACCESSIBILITY_SERVICES).orEmpty()
            .split(':').any { ComponentName.unflattenFromString(it) == ComponentName(c, ControlService::class.java) }
    }
}
