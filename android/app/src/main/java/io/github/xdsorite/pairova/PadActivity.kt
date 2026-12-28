package io.github.xdsorite.pairova

import android.annotation.SuppressLint
import android.app.Activity
import android.os.Bundle
import android.text.Editable
import android.text.InputType
import android.text.TextWatcher
import android.view.HapticFeedbackConstants
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.View
import android.view.ViewConfiguration
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.Space
import android.widget.TextView
import android.widget.Toast
import org.json.JSONArray
import org.json.JSONObject
import kotlin.math.abs
import kotlin.math.hypot

/** Touchpad and keyboard for a paired computer. */
class PadActivity : Activity() {
    private lateinit var id: String
    private lateinit var keys: EditText
    private var skip = false

    private fun input(vararg p: Pair<String, Any?>) = Core.feature(id, "k" to "input", *p)

    private val events: (JSONObject) -> Unit = { e ->
        val b = e.optJSONObject("body")
        if (e.optString("ev") == "app" && b?.optString("k") == "input" && b.optString("op") == "off") {
            Toast.makeText(this, "Remote input is off on that computer. Turn on Allow remote input in its Pairova settings.", Toast.LENGTH_LONG).show()
        }
        if (e.optString("ev") == "disconnected" && e.optString("id") == id) finish()
    }

    @SuppressLint("ClickableViewAccessibility")
    override fun onCreate(s: Bundle?) {
        super.onCreate(s)
        id = intent.getStringExtra("id").orEmpty()
        val pad = TextView(this).apply {
            text = "Drag to move. Tap to click, tap with two fingers to right-click, and drag two fingers to scroll."
            gravity = android.view.Gravity.CENTER
            setTextColor(getColor(R.color.soft))
            setPadding(dp(32), 0, dp(32), 0)
            background = shape(R.color.card, 20, R.color.line)
            contentDescription = "Touchpad"
            setOnTouchListener(Touch())
        }
        // Always holds one character, so a backspace on an "empty" field can be noticed.
        keys = EditText(this).apply {
            hint = "Type here"
            inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD or InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS or InputType.TYPE_TEXT_FLAG_MULTI_LINE
            addTextChangedListener(Typing())
            setOnKeyListener { _, code, e ->
                val name = when (code) {
                    KeyEvent.KEYCODE_TAB -> "tab"
                    KeyEvent.KEYCODE_ESCAPE -> "escape"
                    KeyEvent.KEYCODE_DPAD_LEFT -> "left"
                    KeyEvent.KEYCODE_DPAD_RIGHT -> "right"
                    KeyEvent.KEYCODE_DPAD_UP -> "up"
                    KeyEvent.KEYCODE_DPAD_DOWN -> "down"
                    else -> null
                }
                if (name != null && e.action == KeyEvent.ACTION_DOWN) key(name)
                name != null
            }
        }
        fit(column {
            put(row {
                setPadding(dp(16), 0, dp(16), 0)
                put(button("Back") { finish() }.apply { background = null; setPadding(0, 0, dp(16), 0) })
                put(Space(context), weight = 1f)
                for ((t, k) in listOf("Esc" to "escape", "Tab" to "tab")) put(button(t) { key(k) }, left = 6)
                put(button("Copy") { key("c", "ctrl") }, left = 6)
                put(button("Paste") { key("v", "ctrl") }, left = 6)
            }, 8)
            addView(pad, LinearLayout.LayoutParams(-1, 0, 1f).apply { setMargins(dp(16), dp(12), dp(16), dp(8)) })
            put(row {
                setPadding(dp(16), 0, dp(16), 0)
                put(button("Left click") { input("op" to "click", "b" to "left") }, weight = 1f)
                put(button("Right click") { input("op" to "click", "b" to "right") }, weight = 1f, left = 8)
            })
            put(column { setPadding(dp(16), dp(4), dp(16), dp(8)); put(keys) })
        })
        reset()
        Core.listen(events)
        input("op" to "start")
    }

    override fun onDestroy() { Core.unlisten(events); super.onDestroy() }

    private fun key(k: String, vararg mods: String) = input("op" to "key", "key" to k, "mods" to JSONArray(mods.toList()))

    private fun reset() {
        skip = true
        keys.setText(" ")
        keys.setSelection(1)
        skip = false
    }

    private inner class Typing : TextWatcher {
        override fun beforeTextChanged(s: CharSequence, a: Int, b: Int, c: Int) {}
        override fun afterTextChanged(e: Editable) {}
        override fun onTextChanged(s: CharSequence, start: Int, before: Int, count: Int) {
            if (skip) return
            // Send only what changed, including when the keyboard rewrites part of a word.
            val new = s.subSequence(start, start + count).toString()
            val same = if (count > before) last.regionMatches(start, new, 0, before) else false
            if (same) {
                input("op" to "text", "s" to new.substring(before))
            } else {
                repeat(before) { key("backspace") }
                if (count > 0) input("op" to "text", "s" to new)
            }
            last = s.toString()
            if (s.isEmpty() || s.length > 200 || new.contains('\n')) keys.post { reset(); last = " " }
        }
        private var last = " "
    }

    private inner class Touch : View.OnTouchListener {
        private var x = 0f
        private var y = 0f
        private var moved = false
        private var most = 0
        private var downAt = 0L
        private var dx = 0f
        private var dy = 0f
        private var sentAt = 0L
        private var drag = false
        private var tapAt = 0L
        private val slop = ViewConfiguration.get(this@PadActivity).scaledTouchSlop / 2f

        @SuppressLint("ClickableViewAccessibility")
        override fun onTouch(v: View, e: MotionEvent): Boolean {
            val n = e.pointerCount
            val cx = (0 until n).map { e.getX(it) }.average().toFloat()
            val cy = (0 until n).map { e.getY(it) }.average().toFloat()
            when (e.actionMasked) {
                MotionEvent.ACTION_DOWN -> {
                    moved = false; most = 1; downAt = e.eventTime; dx = 0f; dy = 0f; x = cx; y = cy
                    // Tap, then press and drag: hold the left button.
                    if (e.eventTime - tapAt < 250) { drag = true; input("op" to "down", "b" to "left") }
                }
                MotionEvent.ACTION_POINTER_DOWN -> { most = maxOf(most, n); x = cx; y = cy }
                MotionEvent.ACTION_POINTER_UP -> {
                    val left = (0 until n).filter { it != e.actionIndex }
                    x = left.map { e.getX(it) }.average().toFloat()
                    y = left.map { e.getY(it) }.average().toFloat()
                }
                MotionEvent.ACTION_MOVE -> {
                    dx += cx - x; dy += cy - y; x = cx; y = cy
                    if (!moved && hypot(dx, dy) < slop) return true
                    moved = true
                    if (e.eventTime - sentAt < 12) return true // about 80 updates a second is plenty
                    flush(n)
                    sentAt = e.eventTime
                }
                MotionEvent.ACTION_UP -> {
                    if (moved) flush(1)
                    if (drag) { drag = false; input("op" to "up", "b" to "left"); tapAt = 0 }
                    else if (!moved && e.eventTime - downAt < 300) {
                        v.performHapticFeedback(HapticFeedbackConstants.VIRTUAL_KEY)
                        input("op" to "click", "b" to when (most) { 1 -> "left"; 2 -> "right"; else -> "middle" })
                        if (most == 1) tapAt = e.eventTime
                    }
                }
                MotionEvent.ACTION_CANCEL -> if (drag) { drag = false; input("op" to "up", "b" to "left") }
            }
            return true
        }

        private fun flush(fingers: Int) {
            val d = resources.displayMetrics.density
            if (fingers >= 2 || most >= 2) {
                input("op" to "scroll", "dx" to -dx / d / 2, "dy" to -dy / d / 2)
            } else {
                // Slow moves stay precise, fast ones cross the screen.
                val speed = 1.2f + minOf(abs(dx) + abs(dy), 60f) / 40f
                input("op" to "move", "dx" to dx / d * speed, "dy" to dy / d * speed)
            }
            dx = 0f; dy = 0f
        }
    }
}
