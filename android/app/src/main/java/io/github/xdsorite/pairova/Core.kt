package io.github.xdsorite.pairova

import android.app.Application
import android.content.Context
import android.os.Build
import android.os.Environment
import android.os.Handler
import android.os.Looper
import android.provider.Settings
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.nio.ByteBuffer

class App : Application() {
    override fun onCreate() {
        super.onCreate()
        Core.app = this
    }
}

fun json(vararg pairs: Pair<String, Any?>) = JSONObject().apply { for ((k, v) in pairs) put(k, v) }

fun JSONArray?.objects(): List<JSONObject> = if (this == null) emptyList() else (0 until length()).map { getJSONObject(it) }

/** The Rust core, plus the last thing it told us. Everything here runs on the main thread. */
object Core {
    lateinit var app: Application
    private val main = Handler(Looper.getMainLooper())
    private val listeners = LinkedHashSet<(JSONObject) -> Unit>()

    var state = JSONObject(); private set
    val transfers = LinkedHashMap<String, JSONObject>()
    /** Latest battery and media reports, by device and kind. */
    val info = HashMap<Pair<String, String>, JSONObject>()
    var pairing: JSONObject? = null; private set
    val offers = LinkedHashMap<String, JSONObject>()
    var running = false; private set

    val devices get() = state.optJSONArray("devices").objects()
    val settings: JSONObject get() = state.optJSONObject("settings") ?: JSONObject()
    val online get() = devices.filter { it.optBoolean("paired") && it.optBoolean("online") }

    private external fun nativeStart(dir: String, downloads: String, name: String): Boolean
    private external fun nativeSend(json: String)
    private external fun nativeStop()

    // The video link. `data` must be a direct buffer, starting at its first byte.
    external fun nativeScreenOpen(id: String)
    /** 0 is queued, 1 is dropped until the next key frame, 2 is nobody there yet, 3 is over. */
    external fun nativeScreenPush(kind: Int, key: Boolean, ms: Int, data: ByteBuffer, size: Int): Int
    external fun nativeScreenClose()

    fun start(): Boolean {
        if (running) return true
        System.loadLibrary("pairova")
        @Suppress("DEPRECATION")
        val downloads = File(Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS), "Pairova")
        running = nativeStart(app.filesDir.path, downloads.path, deviceName(app))
        return running
    }

    fun stop() {
        if (!running) return
        nativeStop()
        running = false
        state = JSONObject()
    }

    fun send(o: JSONObject) { if (running) nativeSend(o.toString()) }
    fun cmd(name: String, vararg pairs: Pair<String, Any?>) = send(json("cmd" to name, *pairs))
    fun feature(id: String?, vararg pairs: Pair<String, Any?>) = cmd("app", "id" to (id ?: JSONObject.NULL), "body" to json(*pairs))

    fun listen(l: (JSONObject) -> Unit) { listeners += l }
    fun unlisten(l: (JSONObject) -> Unit) { listeners -= l }

    /** Called by Rust on its own thread. */
    @Suppress("unused")
    fun onEvent(text: String) { main.post { handle(JSONObject(text)) } }

    private fun handle(e: JSONObject) {
        val id = e.optString("id")
        when (e.optString("ev")) {
            "state" -> {
                state = e
                transfers.clear()
                e.optJSONArray("transfers").objects().forEach { transfers[it.optString("xfer")] = it }
            }
            "transfer" -> {
                transfers[e.optString("xfer")] = e
                if (e.optString("status") != "waiting") offers.remove(e.optString("xfer"))
            }
            "offer" -> offers[e.optString("xfer")] = e
            "pair_code" -> pairing = e
            "pair_done" -> if (pairing?.optString("id") == id) pairing = null
            "disconnected" -> info.keys.removeAll { it.first == id }
            "app" -> {
                val b = e.getJSONObject("body")
                val k = b.optString("k")
                if (k == "battery" || (k == "media" && b.optString("op") == "state")) info[id to k] = b
            }
        }
        listeners.toList().forEach { it(e) }
    }

    fun answerPair(yes: Boolean) {
        val p = pairing ?: return
        cmd("pair_answer", "id" to p.optString("id"), "accept" to yes)
        if (yes) p.put("waiting", true) else pairing = null
    }

    fun set(key: String, value: Any) = cmd("settings", "settings" to JSONObject(settings.toString()).put(key, value))

    private fun deviceName(c: Context): String =
        Settings.Global.getString(c.contentResolver, Settings.Global.DEVICE_NAME)?.takeIf { it.isNotBlank() } ?: Build.MODEL
}
