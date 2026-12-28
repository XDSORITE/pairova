package io.github.xdsorite.pairova

import android.app.Activity
import android.content.Intent
import android.net.Uri
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.view.Gravity
import android.widget.FrameLayout
import android.widget.LinearLayout
import org.json.JSONObject

/** The share sheet entry. Sends right away when there is only one connected device. */
class ShareActivity : Activity() {
    private lateinit var box: LinearLayout
    private var sent = false
    private val events: (JSONObject) -> Unit = { if (it.optString("ev") in setOf("state", "connected", "disconnected")) render() }

    override fun onCreate(s: Bundle?) {
        super.onCreate(s)
        LinkService.start(this)
        box = column(24)
        box.background = shape(R.color.page, 24)
        fit(FrameLayout(this).apply {
            setOnClickListener { finish() }
            addView(box, FrameLayout.LayoutParams(-1, -2, Gravity.BOTTOM))
        })
        Core.listen(events)
        // The app may have been asleep. Give the devices a moment to appear before asking.
        Handler(Looper.getMainLooper()).postDelayed({ if (!sent && Core.online.size == 1) send(Core.online[0]) }, 600)
        render()
    }

    override fun onDestroy() { Core.unlisten(events); super.onDestroy() }

    private fun render() {
        if (sent) return
        box.removeAllViews()
        box.put(label("Send with Pairova", 22f, bold = true))
        val on = Core.online
        if (on.isEmpty()) box.put(label("No device is connected yet. Open Pairova on the other device and it will show up here.", 15f, R.color.soft), 6)
        on.forEach { d -> box.put(button(d.optString("name"), true) { send(d) }, 10) }
        box.put(button("Cancel") { finish() }, 10)
    }

    private fun send(d: JSONObject) {
        sent = true
        val id = d.optString("id")
        @Suppress("DEPRECATION")
        val uris: List<Uri> = when (intent.action) {
            Intent.ACTION_SEND_MULTIPLE -> intent.getParcelableArrayListExtra<Uri>(Intent.EXTRA_STREAM).orEmpty()
            else -> listOfNotNull(intent.getParcelableExtra<Uri>(Intent.EXTRA_STREAM))
        }
        val text = intent.getStringExtra(Intent.EXTRA_TEXT)
        if (uris.isNotEmpty()) {
            Files.send(this, id, uris)
        } else if (text != null) {
            // A shared link opens over there. Anything else lands on the clipboard.
            val link = text.trim()
            if (link.startsWith("http") && !link.contains(' ') && !link.contains('\n')) Core.feature(id, "k" to "url", "url" to link)
            else Core.cmd("clip", "text" to text, "id" to id, "force" to true)
        }
        android.widget.Toast.makeText(this, "Sending to ${d.optString("name")}", android.widget.Toast.LENGTH_SHORT).show()
        finish()
    }
}
