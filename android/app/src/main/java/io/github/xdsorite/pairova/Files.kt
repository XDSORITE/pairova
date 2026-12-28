package io.github.xdsorite.pairova

import android.app.Activity
import android.content.Context
import android.net.Uri
import android.os.ParcelFileDescriptor
import android.provider.DocumentsContract
import android.provider.DocumentsContract.Document
import android.provider.OpenableColumns
import android.widget.Toast
import org.json.JSONArray
import java.io.File
import kotlin.concurrent.thread

fun size(b: Long): String {
    var v = b.toDouble()
    var u = 0
    while (v >= 1000 && u < 4) { v /= 1000; u++ }
    val unit = arrayOf("bytes", "KB", "MB", "GB", "TB")[u]
    return if (u == 0 || v >= 100) "%.0f %s".format(v, unit) else "%.1f %s".format(v, unit)
}

/** Opens what the user picked and hands the open files to the core, which then owns them. */
object Files {
    /** Every open file counts towards a system limit, so big folders go in several transfers. */
    private const val BATCH = 400

    private class Item(val name: String, val uri: Uri, val time: Long)

    fun send(a: Activity, id: String, uris: List<Uri>) = work(a, id) { c ->
        val used = HashSet<String>()
        uris.map { u ->
            var (name, time) = describe(c, u)
            val (stem, ext) = name.lastIndexOf('.').let { if (it > 0) name.take(it) to name.drop(it) else name to "" }
            var n = 1
            while (!used.add(name)) name = "$stem (${n++})$ext"
            Item(name, u, time)
        }
    }

    fun sendTree(a: Activity, id: String, tree: Uri) = work(a, id) { c ->
        val out = ArrayList<Item>()
        val root = DocumentsContract.getTreeDocumentId(tree)
        val name = describe(c, DocumentsContract.buildDocumentUriUsingTree(tree, root)).first
        walk(c, tree, root, name, out, 0)
        out
    }

    private fun work(a: Activity, id: String, list: (Context) -> List<Item>) {
        val c = a.applicationContext
        thread {
            var bad = 0
            val items = runCatching { list(c) }.getOrDefault(emptyList())
            items.chunked(BATCH).forEach { part ->
                val ready = JSONArray()
                part.forEach { i -> open(c, i)?.let { ready.put(it) } ?: bad++ }
                if (ready.length() > 0) Core.cmd("send_fds", "id" to id, "items" to ready)
            }
            val say = when {
                items.isEmpty() -> "There was nothing to send"
                bad > 0 -> "$bad files couldn't be opened"
                else -> return@thread
            }
            a.runOnUiThread { Toast.makeText(c, say, Toast.LENGTH_LONG).show() }
        }
    }

    private fun open(c: Context, i: Item) = runCatching {
        var fd: ParcelFileDescriptor? = c.contentResolver.openFileDescriptor(i.uri, "r")
        if (fd == null || fd.statSize < 0) {
            // A stream without a known size, such as a cloud file. Save it first, then unlink it:
            // the space comes back by itself when the transfer ends.
            fd?.close()
            val f = File.createTempFile("send", null, c.cacheDir)
            c.contentResolver.openInputStream(i.uri)!!.use { s -> f.outputStream().use { s.copyTo(it) } }
            fd = ParcelFileDescriptor.open(f, ParcelFileDescriptor.MODE_READ_ONLY)
            f.delete()
        }
        val size = fd!!.statSize
        json("name" to i.name, "size" to size, "fd" to fd.detachFd(), "mtime" to i.time / 1000)
    }.getOrNull()

    private fun describe(c: Context, u: Uri): Pair<String, Long> {
        var name: String? = null
        var time = 0L
        runCatching {
            c.contentResolver.query(u, null, null, null, null)?.use { q ->
                if (q.moveToFirst()) {
                    q.getColumnIndex(OpenableColumns.DISPLAY_NAME).takeIf { it >= 0 }?.let { name = q.getString(it) }
                    q.getColumnIndex(Document.COLUMN_LAST_MODIFIED).takeIf { it >= 0 }?.let { time = q.getLong(it) }
                }
            }
        }
        return (name ?: u.lastPathSegment ?: "file").replace('/', '_') to time
    }

    private fun walk(c: Context, tree: Uri, doc: String, path: String, out: MutableList<Item>, depth: Int) {
        if (depth > 40) return
        val cols = arrayOf(Document.COLUMN_DOCUMENT_ID, Document.COLUMN_DISPLAY_NAME, Document.COLUMN_MIME_TYPE, Document.COLUMN_LAST_MODIFIED)
        c.contentResolver.query(DocumentsContract.buildChildDocumentsUriUsingTree(tree, doc), cols, null, null, null)?.use { q ->
            while (q.moveToNext()) {
                val child = path + "/" + q.getString(1).replace('/', '_')
                if (q.getString(2) == Document.MIME_TYPE_DIR) walk(c, tree, q.getString(0), child, out, depth + 1)
                else out += Item(child, DocumentsContract.buildDocumentUriUsingTree(tree, q.getString(0)), q.getLong(3))
            }
        }
    }
}
