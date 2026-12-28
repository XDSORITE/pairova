package io.github.xdsorite.pairova

import android.app.Activity
import android.content.Context
import android.content.res.ColorStateList
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.graphics.drawable.RippleDrawable
import android.os.Build
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.view.ViewGroup.LayoutParams.MATCH_PARENT
import android.view.ViewGroup.LayoutParams.WRAP_CONTENT
import android.view.WindowInsets
import android.widget.LinearLayout
import android.widget.ProgressBar
import android.widget.Switch
import android.widget.TextView

// A few helpers over plain Android views. No UI library, which keeps the app small and quick to open.

fun Context.dp(v: Int) = (v * resources.displayMetrics.density + 0.5f).toInt()

fun Context.column(pad: Int = 0, build: LinearLayout.() -> Unit = {}) =
    LinearLayout(this).apply { orientation = LinearLayout.VERTICAL; setPadding(dp(pad), dp(pad), dp(pad), dp(pad)); build() }

fun Context.row(build: LinearLayout.() -> Unit) =
    LinearLayout(this).apply { gravity = Gravity.CENTER_VERTICAL; build() }

fun LinearLayout.put(v: View, top: Int = 0, weight: Float = 0f, left: Int = 0, wide: Boolean = orientation == LinearLayout.VERTICAL): View {
    val w = if (weight > 0) 0 else if (wide) MATCH_PARENT else WRAP_CONTENT
    addView(v, LinearLayout.LayoutParams(w, WRAP_CONTENT, weight).apply { topMargin = context.dp(top); marginStart = context.dp(left) })
    return v
}

fun Context.label(text: String, size: Float = 16f, color: Int = R.color.ink, bold: Boolean = false) = TextView(this).apply {
    this.text = text
    textSize = size
    setTextColor(getColor(color))
    if (bold) typeface = Typeface.create("sans-serif-medium", Typeface.NORMAL)
}

fun Context.shape(color: Int, radius: Int, stroke: Int = 0) = GradientDrawable().apply {
    setColor(getColor(color))
    cornerRadius = dp(radius).toFloat()
    if (stroke != 0) setStroke(dp(1), getColor(stroke))
}

fun Context.button(text: String, primary: Boolean = false, click: () -> Unit) = TextView(this).apply {
    this.text = text
    textSize = 15f
    gravity = Gravity.CENTER
    minHeight = dp(48)
    setPadding(dp(18), dp(8), dp(18), dp(8))
    setTextColor(getColor(if (primary) R.color.on_blue else R.color.ink))
    typeface = Typeface.create("sans-serif-medium", Typeface.NORMAL)
    val base = if (primary) shape(R.color.blue, 12) else shape(R.color.card, 12, R.color.line)
    background = RippleDrawable(ColorStateList.valueOf(getColor(R.color.soft) and 0x40FFFFFF), base, null)
    isFocusable = true
    accessibilityDelegate = object : View.AccessibilityDelegate() {
        override fun onInitializeAccessibilityNodeInfo(h: View, i: android.view.accessibility.AccessibilityNodeInfo) {
            super.onInitializeAccessibilityNodeInfo(h, i)
            i.className = "android.widget.Button"
        }
    }
    setOnClickListener { click() }
}

fun View.enable(on: Boolean) = apply { isEnabled = on; alpha = if (on) 1f else 0.4f }

fun Context.card(build: LinearLayout.() -> Unit) = column(16, build).apply { background = shape(R.color.card, 16) }

fun Context.option(title: String, hint: String, on: Boolean, change: (Boolean) -> Unit) = row {
    val s = Switch(context).apply { isChecked = on; contentDescription = title; setOnCheckedChangeListener { _, v -> change(v) } }
    put(column { put(label(title)); put(label(hint, 13f, R.color.soft)) }, weight = 1f)
    put(s, left = 12)
    minimumHeight = dp(56)
    setOnClickListener { s.toggle() }
}

fun Context.progress(part: Float) = ProgressBar(this, null, android.R.attr.progressBarStyleHorizontal).apply {
    max = 1000
    progress = (part * 1000).toInt()
    progressTintList = ColorStateList.valueOf(getColor(R.color.blue))
}

/** Keep content clear of the status bar, the navigation bar and the keyboard. */
fun Activity.fit(v: View) {
    v.setOnApplyWindowInsetsListener { view, i ->
        if (Build.VERSION.SDK_INT >= 30) {
            val b = i.getInsets(WindowInsets.Type.systemBars() or WindowInsets.Type.ime() or WindowInsets.Type.displayCutout())
            view.setPadding(b.left, b.top, b.right, b.bottom)
        } else {
            @Suppress("DEPRECATION")
            view.setPadding(i.systemWindowInsetLeft, i.systemWindowInsetTop, i.systemWindowInsetRight, i.systemWindowInsetBottom)
        }
        i
    }
    setContentView(v, ViewGroup.LayoutParams(MATCH_PARENT, MATCH_PARENT))
}
