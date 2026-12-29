package io.github.xdsorite.pairova

import android.content.Context
import android.graphics.Point
import android.hardware.display.DisplayManager
import android.hardware.display.VirtualDisplay
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaFormat
import android.media.projection.MediaProjection
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.HandlerThread
import android.os.SystemClock
import android.util.Log
import android.view.Display
import android.view.Surface
import java.nio.ByteBuffer

private const val AVC = MediaFormat.MIMETYPE_VIDEO_AVC

/**
 * Turns the screen into H.264 and hands it to the core. It has one thread, which lives as long as
 * the session. A still screen gives at most two tiny frames a second.
 */
class Capture(
    c: Context, // the application, because Android holds on to it for a while
    private val projection: MediaProjection,
    private val max: Int,
    private val fps: Int,
    private val ready: () -> Unit,
    private val over: () -> Unit,
) {
    /** The screen's size and the size of the picture made from it. */
    private class Shape(val from: Point, val w: Int, val h: Int)

    private val thread = HandlerThread("pairova-screen").apply { start() }
    private val on = Handler(thread.looper)
    private val displays = c.getSystemService(DisplayManager::class.java)
    private val dpi = c.resources.configuration.densityDpi
    private var codec: MediaCodec? = null
    private var surface: Surface? = null
    private var mirror: VirtualDisplay? = null
    @Volatile private var shape: Shape? = null
    /** A computer is receiving. */
    @Volatile var linked = false; private set
    @Volatile private var closed = false

    private var head: ByteArray? = null // SPS and PPS
    private var joined = ByteBuffer.allocateDirect(0)
    private val small = ByteBuffer.allocateDirect(4)
    private var sized = false
    private var fresh = false // no key frame from this encoder yet
    private var wanted = false
    private var keyAt = 0L
    private var shrink = 1f
    private var ease = 1f // part of the full bitrate, lower while the network can't keep up
    private var easedAt = 0L
    private var giveUp = 0L
    private var firstUs = -1L
    private var strict = false // this encoder wants to hear the level too
    private var quickest = Long.MAX_VALUE // from the screen to here, in microseconds, give or take a constant
    private var lateAt = 0L
    private var late = 0

    /** Separate from the constructor, so the thread never sees a half-made object. */
    fun begin() {
        on.post {
            if (open()) {
                displays.registerDisplayListener(turned, on)
                ready()
            } else over()
        }
    }

    /** Wait for the computer to fetch the picture, but not forever. */
    fun serve() {
        on.post {
            giveUp = SystemClock.uptimeMillis() + 30_000
            waiting.run()
        }
    }

    /** Call from any thread. Asking often gives at most a few key frames per second. */
    fun wantKey() { on.post { needKey() } }

    fun close() {
        closed = true
        on.post {
            displays.unregisterDisplayListener(turned)
            on.removeCallbacksAndMessages(null)
            shut()
            mirror?.release()
            thread.quitSafely()
        }
    }

    /** From a place in the picture to a pixel on the screen, or null if that makes no sense. */
    fun point(x: Double, y: Double): Pair<Int, Int>? {
        val s = shape ?: return null
        if (!x.isFinite() || !y.isFinite()) return null
        // Rounding the picture's size can leave a thin border around the screen.
        val scale = minOf(s.w.toDouble() / s.from.x, s.h.toDouble() / s.from.y)
        fun at(v: Double, picture: Int, screen: Int) = ((v.coerceIn(0.0, 1.0) * picture - (picture - screen * scale) / 2) / scale).toInt().coerceIn(0, screen - 1)
        return at(x, s.w, s.from.x) to at(y, s.h, s.from.y)
    }

    @Suppress("DEPRECATION") // the replacement needs a window, and there is none here
    private fun screen() = Point().also { displays.getDisplay(Display.DEFAULT_DISPLAY)?.getRealSize(it) }

    private val turned = object : DisplayManager.DisplayListener {
        override fun onDisplayAdded(id: Int) {}
        override fun onDisplayRemoved(id: Int) {}
        override fun onDisplayChanged(id: Int) { if (id == Display.DEFAULT_DISPLAY) look() }
    }

    /** Android 14 can still report the old size when it says that the display changed. So the service asks again. */
    fun check() { on.post { look() } }

    private fun look() { if (!closed && shape != null && shape?.from != screen()) restart() }

    private val waiting = object : Runnable {
        override fun run() {
            if (closed) return
            when (sendSize()) {
                // A still screen gives no new frame by itself, and a new encoder always starts with one.
                0, 1 -> { linked = true; restart() }
                2 -> if (SystemClock.uptimeMillis() < giveUp) on.postDelayed(this, 50) else over()
                else -> over()
            }
        }
    }

    private fun sendSize(): Int {
        val s = shape ?: return 3
        small.clear()
        small.putShort(s.w.toShort()).putShort(s.h.toShort())
        return Core.nativeScreenPush(1, false, 0, small, 4).also { sized = it == 0 }
    }

    private fun restart() {
        if (!closed && !open()) over()
    }

    /** Make an encoder for the screen as it is now, smaller if this phone can't do the full size. */
    private fun open(): Boolean {
        // Phones may allow only one encoder at a time, so the old one goes first.
        shut()
        val from = screen()
        if (from.x <= 0 || from.y <= 0) return false
        while (true) {
            val c = runCatching { MediaCodec.createEncoderByType(AVC) }.getOrNull() ?: return false
            val can = c.codecInfo.getCapabilitiesForType(AVC)
            val able = can.videoCapabilities
            val varies = can.encoderCapabilities?.isBitrateModeSupported(MediaCodecInfo.EncoderCapabilities.BITRATE_MODE_VBR) == true
            val scale = minOf(1f, max.toFloat() / maxOf(from.x, from.y)) * shrink
            fun fit(v: Int, step: Int) = (v * scale).toInt().let { it - it % maxOf(2, step) }
            val w = fit(from.x, able?.widthAlignment ?: 2)
            val h = fit(from.y, able?.heightAlignment ?: 2)
            if (minOf(w, h) < 96) {
                c.release()
                return false
            }
            val worked = able?.isSizeSupported(w, h) != false && runCatching {
                c.setCallback(output, on)
                c.configure(format(w, h, varies), null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
                val s = c.createInputSurface()
                surface = s
                codec = c
                shape = Shape(from, w, h)
                head = null
                fresh = true
                quickest = Long.MAX_VALUE
                lateAt = 0
                sized = false
                c.start()
                // One projection may make only one display, so later encoders take over the first one.
                val m = mirror
                if (m == null) {
                    mirror = projection.createVirtualDisplay("Pairova", w, h, dpi, DisplayManager.VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR, s, null, on)
                } else {
                    m.resize(w, h, dpi)
                    m.surface = s
                }
            }.onFailure { Log.w("Pairova", "no ${w}x$h picture from ${c.name}", it) }.isSuccess
            if (worked) break
            if (codec == null) c.release() else shut()
            if (!strict) strict = true else shrink *= 0.75f
        }
        return true
    }

    private fun shut() {
        on.removeCallbacks(askKey)
        on.removeCallbacks(forceKey)
        wanted = false
        mirror?.surface = null
        codec?.let { c ->
            runCatching { c.stop() }
            c.release()
        }
        surface?.release()
        codec = null
        surface = null
    }

    private fun bitrate(w: Int, h: Int) = ((w.toLong() * h * fps / 10).coerceIn(1_500_000, 14_000_000) * ease).toInt()

    private fun format(w: Int, h: Int, varies: Boolean) = MediaFormat.createVideoFormat(AVC, w, h).apply {
        setInteger(MediaFormat.KEY_COLOR_FORMAT, MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface)
        setInteger(MediaFormat.KEY_PROFILE, MediaCodecInfo.CodecProfileLevel.AVCProfileBaseline)
        // Android 11 and older can refuse a profile without a level. Newer ones find the level themselves.
        if (strict) setInteger(MediaFormat.KEY_LEVEL, level(w, h))
        setInteger(MediaFormat.KEY_BIT_RATE, bitrate(w, h))
        // A steady bitrate would pad a still picture.
        if (varies) setInteger(MediaFormat.KEY_BITRATE_MODE, MediaCodecInfo.EncoderCapabilities.BITRATE_MODE_VBR)
        setInteger(MediaFormat.KEY_FRAME_RATE, fps)
        setFloat("max-fps-to-encoder", fps.toFloat()) // has a name in the SDK only since Android 10
        // Nothing gets lost on the way, so key frames are only made when someone needs one.
        setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 3600)
        // Written into the video, so the computer turns it back into the same colours.
        setInteger(MediaFormat.KEY_COLOR_STANDARD, MediaFormat.COLOR_STANDARD_BT709)
        setInteger(MediaFormat.KEY_COLOR_RANGE, MediaFormat.COLOR_RANGE_LIMITED)
        setInteger(MediaFormat.KEY_COLOR_TRANSFER, MediaFormat.COLOR_TRANSFER_SDR_VIDEO)
        // Sharpens the picture after movement stops. Some phones keep repeating, so not too often.
        setLong(MediaFormat.KEY_REPEAT_PREVIOUS_FRAME_AFTER, 500_000)
        setInteger(MediaFormat.KEY_PRIORITY, 0)
        setInteger(MediaFormat.KEY_LATENCY, 1)
        if (Build.VERSION.SDK_INT >= 29) setInteger(MediaFormat.KEY_MAX_B_FRAMES, 0)
        // Not KEY_PREPEND_HEADER_TO_SYNC_FRAMES: Android's own encoder then refuses to work. See [join].
    }

    /** The lowest one that allows this many blocks of 16 by 16 pixels, in one picture and in a second. */
    private fun level(w: Int, h: Int): Int {
        val blocks = ((w + 15) / 16) * ((h + 15) / 16)
        return when {
            blocks <= 3600 && blocks * fps <= 108_000 -> MediaCodecInfo.CodecProfileLevel.AVCLevel31
            blocks <= 8192 && blocks * fps <= 245_760 -> MediaCodecInfo.CodecProfileLevel.AVCLevel4
            blocks <= 8704 && blocks * fps <= 522_240 -> MediaCodecInfo.CodecProfileLevel.AVCLevel42
            else -> MediaCodecInfo.CodecProfileLevel.AVCLevel51
        }
    }

    private val output = object : MediaCodec.Callback() {
        override fun onInputBufferAvailable(c: MediaCodec, i: Int) {}
        override fun onOutputFormatChanged(c: MediaCodec, f: MediaFormat) {}

        override fun onOutputBufferAvailable(c: MediaCodec, i: Int, info: MediaCodec.BufferInfo) {
            if (c !== codec) return
            runCatching {
                val b = c.getOutputBuffer(i)
                if (b != null && info.size > 0) {
                    b.position(info.offset).limit(info.offset + info.size)
                    if (info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG != 0) head = ByteArray(info.size).also { b.get(it) }
                    else if (linked) frame(b.slice(), info)
                }
                if (c === codec) c.releaseOutputBuffer(i, false)
            }
        }

        override fun onError(c: MediaCodec, e: MediaCodec.CodecException) {
            if (c !== codec) return
            Log.w("Pairova", "the encoder failed", e)
            shrink *= 0.75f
            restart()
        }
    }

    private fun frame(b: ByteBuffer, info: MediaCodec.BufferInfo) {
        val key = info.flags and MediaCodec.BUFFER_FLAG_KEY_FRAME != 0
        if (fresh && !key) return
        if (key) {
            // A computer that missed the new size could not place this frame.
            if (!sized) when (sendSize()) {
                0 -> {}
                1 -> return needKey()
                else -> return over()
            }
            fresh = false
            wanted = false
            keyAt = SystemClock.uptimeMillis()
            on.removeCallbacks(forceKey)
        }
        if (tooSlow(info.presentationTimeUs)) {
            shrink *= 0.75f
            return restart()
        }
        if (firstUs < 0) firstUs = info.presentationTimeUs
        val ms = ((info.presentationTimeUs - firstUs) / 1000).toInt()
        val h = head
        val data = if (key && h != null && !startsWithSps(b)) join(h, b) else b
        when (Core.nativeScreenPush(2, key, ms, data, data.remaining())) {
            0 -> if (ease < 1f && SystemClock.uptimeMillis() - easedAt > 5000) pace(ease * 1.2f)
            1 -> {
                if (SystemClock.uptimeMillis() - easedAt > 1000) pace(ease * 0.7f)
                needKey()
            }
            else -> over()
        }
    }

    /**
     * An encoder that can't keep up works through a queue of old pictures, seconds behind the screen.
     * True once that has lasted for two seconds of movement.
     */
    private fun tooSlow(us: Long): Boolean {
        val age = System.nanoTime() / 1000 - us
        quickest = minOf(quickest, age)
        if (age - quickest < 400_000 || shrink < 0.6f) {
            lateAt = 0
            return false
        }
        val now = SystemClock.uptimeMillis()
        if (lateAt == 0L) {
            lateAt = now
            late = 0
        }
        // A still screen gives two pictures a second, and those don't say anything.
        return ++late > 8 && now - lateAt > 2000
    }

    private fun startsWithSps(b: ByteBuffer): Boolean {
        val at = if (b.remaining() > 4 && b[2].toInt() == 1) 3 else 4
        return b.remaining() > at && b[at].toInt() and 31 == 7
    }

    private fun join(h: ByteArray, b: ByteBuffer): ByteBuffer {
        val n = h.size + b.remaining()
        if (joined.capacity() < n) joined = ByteBuffer.allocateDirect(n * 3 / 2)
        joined.clear()
        joined.put(h).put(b).flip()
        return joined
    }

    private fun pace(part: Float) {
        ease = part.coerceIn(0.05f, 1f)
        easedAt = SystemClock.uptimeMillis()
        val s = shape ?: return
        runCatching { codec?.setParameters(Bundle().apply { putInt(MediaCodec.PARAMETER_KEY_VIDEO_BITRATE, bitrate(s.w, s.h)) }) }
    }

    private fun needKey() {
        if (wanted || closed || !linked) return
        wanted = true
        on.postDelayed(askKey, (keyAt + 400 - SystemClock.uptimeMillis()).coerceAtLeast(0))
    }

    private val askKey = Runnable {
        runCatching { codec?.setParameters(Bundle().apply { putInt(MediaCodec.PARAMETER_KEY_REQUEST_SYNC_FRAME, 0) }) }
        on.postDelayed(forceKey, 700)
    }

    /** The encoder answers with its next frame. If there is none because nothing moves, start it again. */
    private val forceKey = Runnable { restart() }
}
