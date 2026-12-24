package org.rcad.mobile

import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import java.io.ByteArrayOutputStream
import java.io.IOException
import java.net.InetAddress
import java.net.ServerSocket
import java.util.zip.GZIPOutputStream
import kotlin.concurrent.thread

class PageCacheTest {
    @get:Rule val tmp = TemporaryFolder()

    private lateinit var srv: ServerSocket
    private lateinit var answering: Thread
    private lateinit var api: Api
    private var page: String? = "one"
    private var tag = "aa-1"
    private var gzip = true
    private val asked = mutableListOf<String>()

    /** A web server of a few lines: a request's head in, one answer out, the connection closed. */
    @Before fun start() {
        srv = ServerSocket(0, 5, InetAddress.getLoopbackAddress())
        answering = thread(isDaemon = true) {
            while (true) {
                val c = try { srv.accept() } catch (e: IOException) { break }
                c.use {
                    val head = generateSequence(c.getInputStream().bufferedReader()::readLine).takeWhile { it.isNotEmpty() }.toList()
                    val match = head.firstOrNull { it.startsWith("If-None-Match:") }?.substringAfter(": ")
                    asked += "${head[0]} $match"
                    val p = page
                    val zip = p != null && gzip
                    var b = (p ?: "building").toByteArray()
                    if (zip) b = ByteArrayOutputStream().also { o -> GZIPOutputStream(o).use { it.write(b) } }.toByteArray()
                    val same = p != null && match == "\"$tag\""
                    val lines = listOfNotNull(if (same) "HTTP/1.1 304 Not Modified" else "HTTP/1.1 200 OK", "Connection: close",
                        "ETag: \"$tag\"".takeIf { p != null }, "Content-Encoding: gzip".takeIf { zip && !same },
                        "Content-Length: ${b.size}".takeIf { !same })
                    c.getOutputStream().apply {
                        write((lines.joinToString("\r\n") + "\r\n\r\n").toByteArray())
                        if (!same) write(b)
                        flush()
                    }
                }
            }
        }
        api = Api("http://127.0.0.1:${srv.localPort}", "secret")
    }

    @After fun stop() = srv.close()

    private fun PageCache.Copy?.text() = this?.html?.use { it.readBytes().decodeToString() }

    @Test fun keepsAndRevalidates() {
        val c = PageCache(tmp.root)
        assertNull(c.open("d", "studio=0"))
        assertEquals("one", c.fetch(api, "d", "studio=0").text())
        assertEquals("one", c.open("d", "studio=0").text())
        assertNull(c.open("d", "studio=1"))
        assertEquals("one", c.fetch(api, "d", "studio=0").text())
        assertTrue(asked.last().endsWith("\"aa-1\""))
        page = "two"; tag = "bb-1"; gzip = false
        assertEquals("two", c.fetch(api, "d", "studio=0").text())
        assertEquals("two", c.open("d", "studio=0").text())
        // the token is in neither the address asked nor the file names
        assertFalse(asked.any { "secret" in it })
        assertFalse(tmp.root.list()!!.any { "secret" in it || "studio" in it })
    }

    @Test fun aProgressPageAndALostConnectionLeaveTheCopy() {
        val c = PageCache(tmp.root)
        c.fetch(api, "d", "s")?.html?.close()
        page = null
        assertNull(c.fetch(api, "d", "s"))
        assertEquals("one", c.open("d", "s").text())
        srv.close()
        // the port is only let go when the thread waiting on it is out
        answering.join(5000)
        try {
            c.fetch(api, "d", "s")
            fail("no server")
        } catch (e: IOException) {
        }
        assertEquals("one", c.open("d", "s").text())
    }

    @Test fun theLeastRecentlyUsedGo() {
        val c = PageCache(tmp.root, limit = 1000)
        val noise = { ByteArray(400).also { java.util.Random(7).nextBytes(it) }.inputStream() }
        for ((i, sel) in listOf("a", "b").withIndex()) {
            c.store("d", sel, "t", noise(), false)
            Thread.sleep(20L * (i + 1))
        }
        c.open("d", "a")!!.html.close()
        Thread.sleep(20)
        c.store("d", "c", "t", noise(), false)
        assertTrue(c.has("d", "a") && c.has("d", "c"))
        assertFalse(c.has("d", "b"))
    }

    @Test fun aDamagedCopyIsDropped() {
        val c = PageCache(tmp.root)
        c.fetch(api, "d", "s")?.html?.close()
        tmp.root.listFiles()!!.single().writeBytes(byteArrayOf(0, 1, 65, 9))
        assertNull(c.open("d", "s"))
        assertFalse(c.has("d", "s"))
    }
}
