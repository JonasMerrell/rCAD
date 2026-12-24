package org.rcad.mobile

import java.io.DataInputStream
import java.io.DataOutputStream
import java.io.File
import java.io.IOException
import java.io.InputStream
import java.net.HttpURLConnection
import java.net.URL
import java.security.MessageDigest
import java.util.zip.GZIPInputStream
import java.util.zip.GZIPOutputStream

/**
 * The viewer pages looked at last, kept on the phone so a document opens at once, and opens at all
 * when netdash is slow or away. A page asks netdash itself whether it is still current and says so
 * when it isn't (rcad_pages.py, PAGE_JS), so an old copy is never passed off as the model as it is.
 *
 * One file per tab, named by a hash of the document's id and the tab (never the address, which has the
 * token in it): the page's etag, then the page gzipped. The least recently used go over [limit] bytes.
 */
class PageCache(private val dir: File, private val limit: Long = 150L shl 20) {

    class Copy(val etag: String, val html: InputStream)

    private fun file(doc: String, sel: String): File {
        val h = MessageDigest.getInstance("SHA-256").digest("$doc\n$sel".toByteArray())
        return File(dir, h.joinToString("") { "%02x".format(it) }.take(32) + ".page")
    }

    fun has(doc: String, sel: String): Boolean = file(doc, sel).isFile

    /** The copy of a tab's page, or null when there is none (or it can't be read). */
    fun open(doc: String, sel: String): Copy? {
        val f = file(doc, sel)
        return try {
            val d = DataInputStream(f.inputStream().buffered(1 shl 16))
            try {
                val etag = d.readUTF()
                f.setLastModified(System.currentTimeMillis())
                Copy(etag, GZIPInputStream(d, 1 shl 16))
            } catch (e: IOException) {
                d.close()
                f.delete()
                null
            }
        } catch (e: IOException) {
            null
        }
    }

    /** Keep a page: [body] as it came, gzipped or not. A download cut short leaves the old copy. */
    @Synchronized
    fun store(doc: String, sel: String, etag: String, body: InputStream, gzipped: Boolean) {
        dir.mkdirs()
        val part = File.createTempFile("get", ".part", dir)
        try {
            part.outputStream().buffered(1 shl 16).use { o ->
                DataOutputStream(o).apply { writeUTF(etag); flush() }
                if (gzipped) body.copyTo(o, 1 shl 16) else GZIPOutputStream(o).use { body.copyTo(it, 1 shl 16) }
            }
            if (!part.renameTo(file(doc, sel))) throw IOException("Can't keep the page")
        } finally {
            part.delete()
        }
        trim(file(doc, sel))
    }

    fun drop(doc: String, sel: String) {
        file(doc, sel).delete()
    }

    private fun trim(keep: File) {
        var left = 0L
        for (f in (dir.listFiles() ?: return).sortedByDescending { it.lastModified() }) {
            left += f.length()
            if (left > limit && f != keep) {
                left -= f.length()
                f.delete()
            }
        }
    }

    /**
     * Bring the copy up to netdash's page and open it: a 304 keeps the copy. Null when netdash has no
     * page yet (its progress page has no etag, and isn't kept). Throws when netdash can't be reached
     * or says no.
     */
    fun fetch(api: Api, doc: String, sel: String): Copy? {
        val have = open(doc, sel)
        val c = URL(api.base + api.viewPath(doc, sel)).openConnection() as HttpURLConnection
        try {
            c.connectTimeout = 4000
            c.readTimeout = 30000
            c.useCaches = false
            c.setRequestProperty("Authorization", "Bearer ${api.token}")
            c.setRequestProperty("Accept-Encoding", "gzip")
            if (have != null) c.setRequestProperty("If-None-Match", "\"${have.etag}\"")
            val code = c.responseCode
            if (code == 304 && have != null) return have
            have?.html?.close()
            if (code != 200) throw ApiException(code, "HTTP $code")
            val etag = c.getHeaderField("ETag")?.trim('"') ?: return null
            c.inputStream.use { store(doc, sel, etag, it, c.contentEncoding == "gzip") }
        } catch (e: IOException) {
            have?.html?.close()
            throw e
        } finally {
            c.disconnect()
        }
        return open(doc, sel)
    }

    companion object {
        /** The folder in the app's cache. */
        const val DIR = "pages"
    }
}
