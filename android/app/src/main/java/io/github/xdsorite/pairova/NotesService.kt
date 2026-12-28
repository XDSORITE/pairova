package io.github.xdsorite.pairova

import android.app.Notification
import android.content.ComponentName
import android.content.Context
import android.provider.Settings
import android.service.notification.NotificationListenerService
import android.service.notification.StatusBarNotification

/** Mirrors notifications to paired computers. */
class NotesService : NotificationListenerService() {
    /** What each notification last said, so updates that change nothing stay on the phone. */
    private val sent = HashMap<String, Int>()

    override fun onListenerConnected() { live = this; shareAll(null) }
    override fun onListenerDisconnected() { live = null }

    override fun onNotificationPosted(n: StatusBarNotification) = share(n, null, false)

    override fun onNotificationRemoved(n: StatusBarNotification) {
        if (sent.remove(n.key) != null && Core.online.isNotEmpty()) Core.feature(null, "k" to "notify", "op" to "gone", "key" to n.key)
    }

    private fun share(n: StatusBarNotification, id: String?, quiet: Boolean) {
        val x = n.notification
        val skip = n.packageName == packageName || !n.isClearable || x.flags and Notification.FLAG_GROUP_SUMMARY != 0 ||
            x.category in setOf(Notification.CATEGORY_TRANSPORT, Notification.CATEGORY_PROGRESS, Notification.CATEGORY_SERVICE)
        if (skip || Core.online.isEmpty() || !Core.settings.optBoolean("notifications")) return
        val title = x.extras.getCharSequence(Notification.EXTRA_TITLE)?.toString().orEmpty()
        val text = (x.extras.getCharSequence(Notification.EXTRA_BIG_TEXT) ?: x.extras.getCharSequence(Notification.EXTRA_TEXT))?.toString().orEmpty().take(1000)
        if (title.isEmpty() && text.isEmpty()) return
        val hash = (title + "\u0000" + text).hashCode()
        if (id == null && sent[n.key] == hash) return
        sent[n.key] = hash
        Core.feature(id, "k" to "notify", "op" to "post", "key" to n.key, "app" to appName(this, n.packageName), "title" to title.take(200), "text" to text, "time" to n.postTime, "quiet" to quiet)
    }

    companion object {
        private var live: NotesService? = null

        /** Fill a computer's list right after it connects, without making it beep for each one. */
        fun shareAll(id: String?) {
            val s = live ?: return
            runCatching { s.activeNotifications }.getOrNull()?.takeLast(30)?.forEach { s.share(it, id, true) }
        }

        fun dismiss(key: String) { runCatching { live?.cancelNotification(key) } }

        fun allowed(c: Context) = Settings.Secure.getString(c.contentResolver, "enabled_notification_listeners").orEmpty()
            .split(':').any { ComponentName.unflattenFromString(it)?.packageName == c.packageName }
    }
}
