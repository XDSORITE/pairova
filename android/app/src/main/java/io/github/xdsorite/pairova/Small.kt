package io.github.xdsorite.pairova

import android.annotation.SuppressLint
import android.app.Activity
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.os.Build
import android.service.quicksettings.TileService
import android.widget.Toast

class BootReceiver : BroadcastReceiver() {
    override fun onReceive(c: Context, i: Intent) {
        if (i.action == Intent.ACTION_BOOT_COMPLETED || i.action == Intent.ACTION_MY_PACKAGE_REPLACED) runCatching { LinkService.start(c) }
    }
}

/**
 * Sends the clipboard. Android only shows it to the app in front, so this opens an invisible
 * window for a moment, reads the text and closes again.
 */
class ClipActivity : Activity() {
    private var done = false

    override fun onWindowFocusChanged(focused: Boolean) {
        super.onWindowFocusChanged(focused)
        if (!focused || done) return
        done = true
        val id = intent.getStringExtra("id")
        send(this, id)
        finish()
    }

    companion object {
        fun intent(c: Context, id: String? = null): Intent =
            Intent(c, ClipActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_NO_ANIMATION).putExtra("id", id)

        /** Only works from a focused window. */
        fun send(a: Activity, id: String?) {
            val clip = a.getSystemService(ClipboardManager::class.java).primaryClip
            val text = clip?.takeIf { it.itemCount > 0 }?.getItemAt(0)?.coerceToText(a)?.toString().orEmpty()
            val to = Core.online.filter { id == null || it.optString("id") == id }
            val say = when {
                text.isEmpty() -> "The clipboard has no text"
                to.isEmpty() -> "No device is connected"
                else -> {
                    Core.cmd("clip", "text" to text, "id" to (id ?: org.json.JSONObject.NULL), "force" to true)
                    "Sent to " + to.joinToString { it.optString("name") }
                }
            }
            Toast.makeText(a, say, Toast.LENGTH_SHORT).show()
        }
    }
}

class ClipTile : TileService() {
    @SuppressLint("StartActivityAndCollapseDeprecated")
    override fun onClick() {
        val i = ClipActivity.intent(this)
        if (Build.VERSION.SDK_INT >= 34) {
            startActivityAndCollapse(PendingIntent.getActivity(this, 2, i, PendingIntent.FLAG_IMMUTABLE))
        } else {
            @Suppress("DEPRECATION")
            startActivityAndCollapse(i)
        }
    }
}
