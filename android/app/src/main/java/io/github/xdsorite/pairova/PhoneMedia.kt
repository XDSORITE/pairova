package io.github.xdsorite.pairova

import android.content.ComponentName
import android.content.Context
import android.media.AudioManager
import android.media.MediaMetadata
import android.media.session.MediaController
import android.media.session.MediaSessionManager
import android.media.session.PlaybackState
import android.os.Handler
import android.os.Looper
import org.json.JSONArray
import org.json.JSONObject

/** Lets paired computers see and control what plays on this phone. Needs notification access. */
class PhoneMedia(private val c: Context) {
    private val main = Handler(Looper.getMainLooper())
    private val sessions = c.getSystemService(MediaSessionManager::class.java)
    private val audio = c.getSystemService(AudioManager::class.java)
    private val me = ComponentName(c, NotesService::class.java)
    private var players = emptyList<MediaController>()
    private val push = Runnable { if (Core.online.isNotEmpty()) share(null) }
    private var listening = false

    private val callback = object : MediaController.Callback() {
        override fun onPlaybackStateChanged(s: PlaybackState?) = soon()
        override fun onMetadataChanged(m: MediaMetadata?) = soon()
    }
    private val changed = MediaSessionManager.OnActiveSessionsChangedListener { use(it.orEmpty()); soon() }

    // Players report the position many times during one change. Send the result once.
    private fun soon() { main.removeCallbacks(push); main.postDelayed(push, 400) }

    private fun use(list: List<MediaController>) {
        players.forEach { it.unregisterCallback(callback) }
        players = list
        players.forEach { it.registerCallback(callback, main) }
    }

    private fun listen(): Boolean {
        if (listening) return true
        listening = runCatching {
            sessions.addOnActiveSessionsChangedListener(changed, me)
            use(sessions.getActiveSessions(me))
        }.isSuccess // fails until notification access is granted
        return listening
    }

    fun close() {
        main.removeCallbacks(push)
        use(emptyList())
        if (listening) sessions.removeOnActiveSessionsChangedListener(changed)
    }

    fun share(id: String?) {
        if (!Core.settings.optBoolean("media")) return
        listen()
        val list = JSONArray()
        players.sortedBy { it.playbackState?.state != PlaybackState.STATE_PLAYING }.forEach { p ->
            val m = p.metadata
            list.put(json(
                "id" to p.packageName,
                "name" to appName(c, p.packageName),
                "title" to (m?.getString(MediaMetadata.METADATA_KEY_TITLE) ?: ""),
                "artist" to (m?.getString(MediaMetadata.METADATA_KEY_ARTIST) ?: ""),
                "playing" to (p.playbackState?.state == PlaybackState.STATE_PLAYING),
            ))
        }
        val max = audio.getStreamMaxVolume(AudioManager.STREAM_MUSIC).coerceAtLeast(1)
        Core.feature(id, "k" to "media", "op" to "state", "players" to list, "volume" to audio.getStreamVolume(AudioManager.STREAM_MUSIC) * 100 / max)
    }

    fun handle(b: JSONObject) {
        when (b.optString("op")) {
            "volume" -> {
                val max = audio.getStreamMaxVolume(AudioManager.STREAM_MUSIC)
                runCatching { audio.setStreamVolume(AudioManager.STREAM_MUSIC, (b.optInt("level").coerceIn(0, 100) * max + 50) / 100, 0) }
                soon()
            }
            "cmd" -> {
                val p = players.find { it.packageName == b.optString("player") } ?: return
                when (b.optString("act")) {
                    "play_pause" -> if (p.playbackState?.state == PlaybackState.STATE_PLAYING) p.transportControls.pause() else p.transportControls.play()
                    "next" -> p.transportControls.skipToNext()
                    "prev" -> p.transportControls.skipToPrevious()
                    "stop" -> p.transportControls.stop()
                }
            }
        }
    }
}

fun appName(c: Context, pkg: String): String =
    runCatching { c.packageManager.run { getApplicationLabel(getApplicationInfo(pkg, 0)).toString() } }.getOrDefault(pkg)
