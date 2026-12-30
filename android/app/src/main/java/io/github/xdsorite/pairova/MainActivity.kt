package io.github.xdsorite.pairova

import android.annotation.SuppressLint
import android.app.Activity
import android.app.AlertDialog
import android.content.Intent
import android.net.Uri
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.provider.Settings
import android.view.MotionEvent
import android.view.View
import android.view.inputmethod.EditorInfo
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.Space
import android.widget.SeekBar
import android.widget.Toast
import android.window.OnBackInvokedCallback
import android.window.OnBackInvokedDispatcher
import org.json.JSONObject

class MainActivity : Activity() {
    private lateinit var page: LinearLayout
    private lateinit var scroll: ScrollView
    /** "" is the device list, "settings", "setup", or a device ID. */
    private var screen = ""
    private var target = ""
    private var lock: WifiManager.MulticastLock? = null
    private var codeDialog: AlertDialog? = null
    private val main = Handler(Looper.getMainLooper())
    private val draw = Runnable { redraw() }
    private var held = false
    private var name: EditText? = null
    private var changed = false
    private var dragging = false
    private val look = object : Runnable {
        override fun run() { Core.cmd("refresh"); main.postDelayed(this, 12_000) }
    }

    private val events: (JSONObject) -> Unit = events@{ e ->
        when (e.optString("ev")) {
            "error" -> Toast.makeText(this, e.optString("text"), Toast.LENGTH_LONG).show()
            "pair_done" -> if (e.optBoolean("ok")) {
                screen = e.optString("id")
                changed = true // another page, also when the name in Settings is being typed
            } else {
                Toast.makeText(this, "Not paired with ${e.optString("name")}", Toast.LENGTH_SHORT).show()
            }
        }
        // Every tap from a computer is one of these, and none of them changes this page.
        if (e.optString("ev") == "app" && e.optJSONObject("body")?.optString("k") == "screen") return@events
        // Many events can arrive in one go. Draw once for all of them.
        main.removeCallbacks(draw)
        main.postDelayed(draw, 60)
    }

    override fun onCreate(s: Bundle?) {
        super.onCreate(s)
        screen = s?.getString("screen") ?: if (getPreferences(0).getBoolean("welcomed", false)) "" else "setup"
        target = s?.getString("target").orEmpty()
        page = column(20)
        page.isFocusableInTouchMode = true // or Android 8 opens the keyboard for the name in Settings
        scroll = ScrollView(this).apply { addView(page); isFillViewport = true }
        fit(scroll)
        LinkService.start(this)
    }

    override fun onSaveInstanceState(o: Bundle) { o.putString("screen", screen); o.putString("target", target); super.onSaveInstanceState(o) }

    override fun onStart() {
        super.onStart()
        visible = true
        Core.listen(events)
        // Phones ignore broadcasts from other devices unless asked, which costs battery. So ask
        // only while someone is looking at this list.
        lock = applicationContext.getSystemService(WifiManager::class.java).createMulticastLock("pairova:look").apply { acquire() }
        main.postDelayed(look, 400)
    }

    override fun onResume() { super.onResume(); render(); Screen.remind(this) }

    override fun onStop() {
        visible = false
        held = false
        Core.unlisten(events)
        main.removeCallbacks(look)
        lock?.release()
        lock = null
        super.onStop()
    }

    // Android 13 and newer only call this callback, and only while it is registered.
    private val back = if (Build.VERSION.SDK_INT >= 33) OnBackInvokedCallback { go("") } else null
    private var backOn = false

    private fun watchBack() {
        val want = screen.isNotEmpty() && screen != "setup"
        if (Build.VERSION.SDK_INT < 33 || want == backOn) return
        backOn = want
        if (want) onBackInvokedDispatcher.registerOnBackInvokedCallback(OnBackInvokedDispatcher.PRIORITY_DEFAULT, back!!)
        else onBackInvokedDispatcher.unregisterOnBackInvokedCallback(back!!)
    }

    @SuppressLint("GestureBackNavigation") // for Android 12 and older
    @Deprecated("Deprecated in Java")
    @Suppress("DEPRECATION")
    override fun onBackPressed() { if (screen.isEmpty() || screen == "setup") super.onBackPressed() else go("") }

    override fun onRequestPermissionsResult(c: Int, p: Array<out String>, r: IntArray) {
        // The service started before permission was given, so its notification needs another go.
        LinkService.start(this)
        startService(Intent(this, LinkService::class.java).setAction("again"))
        render()
    }

    /** Drawing makes new buttons, and one that is being pressed would lose its tap. */
    private fun redraw() {
        if (held) main.postDelayed(draw, 100)
        else if (name?.hasFocus() == true && !changed) pairDialog() // and it would undo what someone is typing
        else render()
    }

    override fun dispatchTouchEvent(e: MotionEvent): Boolean {
        when (e.actionMasked) {
            MotionEvent.ACTION_DOWN -> held = true
            MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> held = false
        }
        return super.dispatchTouchEvent(e)
    }

    private fun go(s: String) { screen = s; scroll.scrollTo(0, 0); render() }

    private fun render() {
        if (dragging) return
        name = null
        changed = false
        page.removeAllViews()
        when (screen) {
            "" -> list()
            "setup" -> setup()
            "settings" -> settings()
            else -> Core.devices.find { it.optString("id") == screen && it.optBoolean("paired") }?.let { device(it) } ?: run { screen = ""; list() }
        }
        pairDialog()
        watchBack()
    }

    private fun head(title: String, sub: String = "", side: View? = null) {
        page.put(row {
            if (screen.isNotEmpty() && screen != "setup") put(button("Back") { go("") }.apply { background = null; setPadding(0, 0, dp(16), 0) })
            put(Space(context), weight = 1f)
            side?.let { put(it) }
        })
        page.put(label(title, 28f, bold = true), 4)
        if (sub.isNotEmpty()) page.put(label(sub, 15f, R.color.soft), 2)
    }

    private fun setup() {
        head("Set up Pairova", "Your phone and computers talk to each other directly. Nothing goes through a server. Allow what you want to use; you can change any of it later.")
        Setup.fill(this, page, Setup.needs)
        page.put(button("Continue", true) { getPreferences(0).edit().putBoolean("welcomed", true).apply(); go("") }, 20)
    }

    private fun list() {
        head("Pairova", side = button("Settings") { go("settings") })
        Screen.viewer?.let { v ->
            page.put(card {
                put(label("${v.name} can see this phone", 17f, bold = true))
                put(button("Stop", true) { Screen.end(byHand = true); render() }, 12, wide = false)
            }, 14)
        }
        val offers = Core.offers.values.toList()
        offers.forEach { o ->
            page.put(card {
                put(label("${o.optString("name")} wants to send you files", 17f, bold = true))
                put(label("${o.optString("label")} (${size(o.optLong("bytes"))})", 14f, R.color.soft), 2)
                put(row {
                    put(button("Accept", true) { answer(o, true) })
                    put(button("Decline") { answer(o, false) }, left = 8)
                }, 12)
            }, 14)
        }
        val (mine, near) = Core.devices.partition { it.optBoolean("paired") }
        if (mine.isNotEmpty()) page.put(label("Your devices", 15f, R.color.soft, true), 22)
        mine.forEach { d -> page.put(entry(d, status(d)) { go(d.optString("id")) }, 8) }
        page.put(label(if (near.isEmpty()) "Looking for devices" else "Nearby", 15f, R.color.soft, true), 22)
        near.forEach { d -> page.put(entry(d, "Tap to pair") { Core.cmd("pair", "id" to d.optString("id")) }, 8) }
        if (near.isEmpty()) page.put(label("Open Pairova on your computer. Both devices need to be on the same network.", 15f, R.color.soft), 6)
        page.put(button("Add by IP address") { askAddress() }, 16, wide = false)
        val missing = Setup.missing(this)
        if (missing.isNotEmpty()) page.put(card {
            put(label("Some features are off", 17f, bold = true))
            put(label(missing.joinToString { it.title }, 14f, R.color.soft), 2)
            put(button("Review") { go("setup") }, 12, wide = false)
        }, 24)
    }

    private fun answer(o: JSONObject, yes: Boolean) {
        Core.offers.remove(o.optString("xfer"))
        Core.cmd("answer", "xfer" to o.optString("xfer"), "accept" to yes)
        render()
    }

    private fun entry(d: JSONObject, sub: String, click: () -> Unit) = card {
        put(label(d.optString("name"), 17f, bold = true))
        put(label(sub, 14f, if (d.optBoolean("paired") && d.optBoolean("online")) R.color.blue else R.color.soft), 1)
        foreground = getDrawable(android.util.TypedValue().also { context.theme.resolveAttribute(android.R.attr.selectableItemBackground, it, true) }.resourceId)
        isFocusable = true
        setOnClickListener { click() }
    }

    private fun status(d: JSONObject): String {
        if (!d.optBoolean("online")) return "Offline"
        val b = Core.info[d.optString("id") to "battery"] ?: return "Connected"
        return "Connected, battery ${b.optInt("level")}%" + if (b.optBoolean("charging")) " charging" else ""
    }

    private fun device(d: JSONObject) {
        val id = d.optString("id")
        val on = d.optBoolean("online")
        head(d.optString("name"), status(d))
        page.put(button("Send files", true) { pick(id, 1, Intent(Intent.ACTION_OPEN_DOCUMENT).setType("*/*").addCategory(Intent.CATEGORY_OPENABLE).putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true)) }.enable(on), 20)
        page.put(row {
            put(button("Send folder") { pick(id, 2, Intent(Intent.ACTION_OPEN_DOCUMENT_TREE)) }.enable(on), weight = 1f)
            put(button("Send clipboard") { ClipActivity.send(this@MainActivity, id) }.enable(on), weight = 1f, left = 8)
        }, 8)
        page.put(row {
            put(button("Touchpad") { startActivity(Intent(context, PadActivity::class.java).putExtra("id", id)) }.enable(on && d.optString("kind") != "android"), weight = 1f)
            put(button("Ring it") { Core.feature(id, "k" to "ring", "on" to true) }.enable(on), weight = 1f, left = 8)
        }, 8)

        val moving = Core.transfers.values.filter { it.optString("id") == id }.takeLast(8).reversed()
        if (moving.isNotEmpty()) {
            page.put(label("Transfers", 15f, R.color.soft, true), 24)
            moving.forEach { page.put(transfer(it), 8) }
        }

        Core.info[id to "media"]?.takeIf { it.optJSONArray("players").objects().isNotEmpty() || !it.isNull("volume") }?.let { m ->
            page.put(label("Playing on ${d.optString("name")}", 15f, R.color.soft, true), 24)
            m.optJSONArray("players").objects().take(3).forEach { p ->
                fun act(a: String) = Core.feature(id, "k" to "media", "op" to "cmd", "player" to p.optString("id"), "act" to a)
                page.put(card {
                    put(label(p.optString("title").ifEmpty { p.optString("name") }, 17f, bold = true))
                    put(label(p.optString("artist").ifEmpty { p.optString("name") }, 14f, R.color.soft))
                    put(row {
                        put(button("Previous") { act("prev") }, weight = 1f)
                        put(button(if (p.optBoolean("playing")) "Pause" else "Play", true) { act("play_pause") }, weight = 1f, left = 8)
                        put(button("Next") { act("next") }, weight = 1f, left = 8)
                    }, 12)
                }, 8)
            }
            if (!m.isNull("volume")) page.put(card {
                put(label("Volume"))
                put(SeekBar(context).apply {
                    max = 100
                    progress = m.optInt("volume")
                    contentDescription = "Volume"
                    setOnSeekBarChangeListener(object : SeekBar.OnSeekBarChangeListener {
                        override fun onProgressChanged(s: SeekBar, v: Int, user: Boolean) {}
                        override fun onStartTrackingTouch(s: SeekBar) { dragging = true }
                        override fun onStopTrackingTouch(s: SeekBar) {
                            dragging = false
                            Core.feature(id, "k" to "media", "op" to "volume", "level" to s.progress)
                        }
                    })
                }, 8)
            }, 8)
        }

        if (Direct.supported(this)) page.put(card {
            put(label("Wi-Fi Direct", 17f, bold = true))
            put(label("Connects the two devices without a router. Turn it on here, then choose Join direct link in Pairova on the other device. Experimental.", 14f, R.color.soft), 2)
            put(row {
                put(button(if (Direct.on) "Turn off" else "Turn on", !Direct.on) { direct(id, false) })
                if (d.optString("kind") == "android" && !Direct.on) put(button("Join") { direct(id, true) }, left = 8)
            }, 12)
        }, 24)
        page.put(button("Unpair") {
            AlertDialog.Builder(this).setTitle("Unpair ${d.optString("name")}?").setMessage("You can pair again at any time.")
                .setPositiveButton("Unpair") { _, _ -> Core.cmd("unpair", "id" to id); go("") }.setNegativeButton("Keep", null).show()
        }, 24, wide = false)
    }

    private fun direct(id: String, join: Boolean) {
        if (Direct.on) {
            Direct.stop(this)
            return render()
        }
        if (!Setup.directOk(this)) return Setup.needs.first { it.title.startsWith("Find nearby") }.ask(this)
        Direct.join = join
        Core.cmd("direct", "id" to id)
        main.postDelayed(draw, 2500)
    }

    private fun transfer(t: JSONObject) = card {
        val st = t.optString("status")
        val total = t.optLong("total")
        val out = t.optBoolean("outgoing")
        put(label(t.optString("label"), 16f, bold = true).apply { maxLines = 2 })
        val text = when (st) {
            "waiting" -> "Waiting for the other device"
            "active" -> "${size(t.optLong("done"))} of ${size(total)} over ${t.optString("route")}, ${size(t.optLong("rate"))}/s"
            "done" -> (if (out) "Sent " else "Received ") + size(total)
            "cancelled" -> t.optString("error").ifEmpty { "Cancelled" }
            else -> t.optString("error")
        }
        put(label(text, 14f, if (st == "failed") R.color.bad else R.color.soft), 1)
        if (st == "active") put(progress(if (total > 0) t.optLong("done").toFloat() / total else 0f), 8)
        if (st == "active" || st == "waiting") put(button("Cancel") { Core.cmd("cancel", "xfer" to t.optString("xfer")) }, 8, wide = false)
    }

    private fun settings() {
        head("Settings")
        val s = Core.settings
        page.put(card {
            put(label("This phone's name"))
            val e = EditText(context).apply { setText(Core.state.optString("name")); isSingleLine = true; imeOptions = EditorInfo.IME_ACTION_DONE }
            name = e
            put(e, 4)
            put(button("Rename") { Core.cmd("rename", "name" to e.text.toString()); Toast.makeText(context, "Renamed", Toast.LENGTH_SHORT).show() }, 8, wide = false)
            put(label("Address: ${Core.state.optString("addrs")}", 13f, R.color.soft), 10)
        }, 16)
        page.put(card {
            fun opt(k: String, t: String, h: String) = put(option(t, h, s.optBoolean(k)) { changed = true; Core.set(k, it) }, 8)
            opt("clipboard", "Receive clipboard", "Text copied on your computers appears here. To send this phone's clipboard, use the button in the notification.")
            opt("auto_accept", "Accept files automatically", "Files from paired devices go straight to Download/Pairova.")
            opt("notifications", "Share notifications", "Shows this phone's notifications on your computers.")
            opt("media", "Share media controls", "Lets your computers pause, skip and change the volume here.")
            put(option("Let paired computers control this phone", "This phone asks you every time, and shows a Stop button while a computer is connected.", s.optBoolean("screen")) { control(it) }, 8)
        }, 12)
        if (s.optBoolean("screen")) touch()
        page.put(card {
            put(label("Permissions", 17f, bold = true))
            put(button("Review") { go("setup") }, 10, wide = false)
        }, 12)
        val v = packageManager.getPackageInfo(packageName, 0).versionName
        page.put(label("Pairova $v by XDSORITE. Free software under the GPL-3.0.", 13f, R.color.soft), 20)
        page.put(button("Source code") { startActivity(Intent(Intent.ACTION_VIEW, Uri.parse("https://github.com/XDSORITE/pairova"))) }, 8, wide = false)
        page.put(button("Stop Pairova") { stopService(Intent(this, LinkService::class.java)); finishAndRemoveTask() }, 8, wide = false)
    }

    private fun control(on: Boolean) {
        if (on && !Screen.canShow(this)) {
            // The Stop button lives in a notification.
            Toast.makeText(this, "Allow Pairova's notifications first", Toast.LENGTH_LONG).show()
            startActivity(Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS).putExtra(Settings.EXTRA_APP_PACKAGE, packageName))
            return render()
        }
        changed = true
        Core.set("screen", on)
    }

    private fun touch() = page.put(card {
        val on = ControlService.allowed(context)
        put(label("Touch and typing", 17f, bold = true))
        put(label(if (on) "On. A computer you approve can tap, scroll and type here." else "Off. Computers can only watch. To change that, open accessibility settings, choose Pairova and turn it on. Pairova uses it only to tap, scroll and type while a computer you approved is connected.", 14f, R.color.soft), 4)
        if (!on && Build.VERSION.SDK_INT >= 33) put(label(Setup.RESTRICTED, 14f, R.color.soft), 8)
        put(row {
            put(button("Accessibility settings", !on) { startActivity(Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS)) })
            if (!on && Build.VERSION.SDK_INT >= 33) put(button("App info") { startActivity(Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.parse("package:$packageName"))) }, left = 8)
        }, 12)
    }, 12)

    private fun askAddress() {
        val e = EditText(this).apply { hint = "192.168.1.20"; isSingleLine = true; inputType = android.text.InputType.TYPE_CLASS_TEXT or android.text.InputType.TYPE_TEXT_VARIATION_URI }
        AlertDialog.Builder(this).setTitle("Add a device by IP address").setMessage("Find the address in Settings on the other device.").setView(column(20) { put(e) })
            .setPositiveButton("Connect") { _, _ -> Core.cmd("connect", "addr" to e.text.toString()) }.setNegativeButton("Cancel", null).show()
    }

    private fun pairDialog() {
        val p = Core.pairing
        if (p == null || p.optBoolean("waiting")) {
            codeDialog?.dismiss()
            codeDialog = null
            return
        }
        if (codeDialog != null) return
        val name = p.optString("name")
        codeDialog = AlertDialog.Builder(this).setTitle("Pair with $name?").setCancelable(false)
            .setView(column(24) {
                put(label("Check that $name shows the same code.", 15f, R.color.soft))
                put(label(p.optString("code"), 44f, bold = true).apply { letterSpacing = 0.12f; gravity = android.view.Gravity.CENTER }, 16)
            })
            .setPositiveButton("Codes match") { _, _ -> Core.answerPair(true); codeDialog = null; Toast.makeText(this, "Confirm on $name too", Toast.LENGTH_SHORT).show() }
            .setNegativeButton("They differ") { _, _ -> Core.answerPair(false); codeDialog = null }
            .show()
    }

    private fun pick(id: String, code: Int, i: Intent) {
        target = id
        runCatching { @Suppress("DEPRECATION") startActivityForResult(i, code) }.onFailure { Toast.makeText(this, "No file picker is installed", Toast.LENGTH_SHORT).show() }
    }

    @Deprecated("Deprecated in Java")
    override fun onActivityResult(code: Int, result: Int, data: Intent?) {
        if (result != RESULT_OK || data == null) return
        val clip = data.clipData
        val uris = if (clip != null) (0 until clip.itemCount).map { clip.getItemAt(it).uri } else listOfNotNull(data.data)
        if (code == 1) Files.send(this, target, uris) else data.data?.let { Files.sendTree(this, target, it) }
    }

    companion object { var visible = false }
}
