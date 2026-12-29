package io.github.xdsorite.pairova

import android.Manifest
import android.annotation.SuppressLint
import android.app.Activity
import android.app.NotificationManager
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.PowerManager
import android.provider.Settings
import android.widget.LinearLayout

/** What Pairova asks for, why, and whether it already has it. */
class Need(val title: String, val why: String, val ok: (Context) -> Boolean, val ask: (Activity) -> Unit)

@SuppressLint("BatteryLife", "InlinedApi") // staying reachable in the background is what this app is for
object Setup {
    private fun has(c: Context, p: String) = c.checkSelfPermission(p) == PackageManager.PERMISSION_GRANTED

    fun directPermission() = if (Build.VERSION.SDK_INT >= 33) Manifest.permission.NEARBY_WIFI_DEVICES else Manifest.permission.ACCESS_FINE_LOCATION

    fun directOk(c: Context) = has(c, directPermission())

    /** Android 8 refuses to write for an app that may not read. */
    private val storage = arrayOf(Manifest.permission.READ_EXTERNAL_STORAGE, Manifest.permission.WRITE_EXTERNAL_STORAGE)

    /** Android only offers the way out after it has refused once. */
    const val RESTRICTED = "If Android denies this or shows it in grey, tap it once anyway. Then open App info, tap the three dots, choose Allow restricted settings and try again."

    val needs: List<Need> = buildList {
        add(Need("Show notifications", "Keeps a small Pairova notification in place with a Send clipboard button, and tells you when files arrive.",
            { it.getSystemService(NotificationManager::class.java).areNotificationsEnabled() },
            { a ->
                if (Build.VERSION.SDK_INT >= 33 && !a.shouldShowRequestPermissionRationale(Manifest.permission.POST_NOTIFICATIONS) && a.getPreferences(0).getBoolean("asked", false) || Build.VERSION.SDK_INT < 33) {
                    a.startActivity(Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS).putExtra(Settings.EXTRA_APP_PACKAGE, a.packageName))
                } else {
                    a.getPreferences(0).edit().putBoolean("asked", true).apply()
                    a.requestPermissions(arrayOf(Manifest.permission.POST_NOTIFICATIONS), 1)
                }
            }))
        add(Need("Run in the background", "Stops Android from putting Pairova to sleep, so your computers can always reach this phone.",
            { it.getSystemService(PowerManager::class.java).isIgnoringBatteryOptimizations(it.packageName) },
            { it.startActivity(Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS, Uri.parse("package:${it.packageName}"))) }))
        if (Build.VERSION.SDK_INT <= 29) add(Need("Save files", "Puts received files in Download/Pairova.",
            { storage.all { p -> has(it, p) } }, { it.requestPermissions(storage, 1) }))
        if (Build.VERSION.SDK_INT >= 29) add(Need("Find nearby Wi-Fi devices", "Used only for Wi-Fi Direct, to connect when there is no shared network." + if (Build.VERSION.SDK_INT < 33) " This Android version calls it location; Pairova never reads your location." else "",
            { directOk(it) }, { it.requestPermissions(arrayOf(directPermission(), Manifest.permission.ACCESS_COARSE_LOCATION), 1) }))
        add(Need("Read notifications", "Shows this phone's notifications and media controls on your computers." + if (Build.VERSION.SDK_INT >= 33) " $RESTRICTED" else "",
            { NotesService.allowed(it) }, { it.startActivity(Intent(Settings.ACTION_NOTIFICATION_LISTENER_SETTINGS)) }))
    }

    fun missing(c: Context) = needs.filterNot { it.ok(c) }

    fun fill(a: Activity, into: LinearLayout, list: List<Need>) = list.forEach { n ->
        into.put(a.card {
            put(a.label(n.title, 17f, bold = true))
            put(a.label(n.why, 14f, R.color.soft), 4)
            if (n.ok(a)) put(a.label("Allowed", 14f, R.color.blue, true), 10) else put(a.button("Allow", true) { n.ask(a) }, 12, wide = false)
        }, 10)
    }
}
