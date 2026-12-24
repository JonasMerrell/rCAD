package org.rcad.capture

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import java.io.File
import kotlin.concurrent.thread

class StoreTest {
    @get:Rule val tmp = TemporaryFolder()

    private fun session(name: String): File = tmp.newFolder(name).also {
        File(it, "meta.json").writeText(JSONObject().put("name", name).put("client_id", name).put("shots", 0).toString())
    }

    private fun onDisk(dir: File) = JSONObject(File(dir, "meta.json").readText())

    @Test fun `an upload doesn't undo what the camera screen saved`() {
        val dir = session("a")
        val screen = Store.all(tmp.root).single()
        val uploader = Store.all(tmp.root).single()
        repeat(3) { screen.nextFile(false).second.writeText("jpg") }
        uploader.serverId = "2026-a"
        uploader.markUploaded()
        assertEquals(3, onDisk(dir).getInt("shots"))
        screen.finished = true
        uploader.markUploaded()
        val meta = onDisk(dir)
        assertTrue(meta.getBoolean("finished"))
        assertEquals("2026-a", meta.getString("serverId"))
        assertEquals(2, meta.getInt("uploaded"))
    }

    @Test fun `both can save at the same time`() {
        val dir = session("a")
        val a = Store.all(tmp.root).single()
        val b = Store.all(tmp.root).single()
        val t = thread { repeat(500) { b.markUploaded() } }
        repeat(500) { a.nextFile(false) }
        t.join()
        assertEquals(500, onDisk(dir).getInt("shots"))
        assertEquals(500, onDisk(dir).getInt("uploaded"))
    }

    @Test fun `a photo number in use is never given out again`() {
        val dir = session("a")
        File(dir, "IMG_0007.jpg").writeText("taken")
        assertEquals("IMG_0008.jpg", Store.open(dir).nextFile(false).second.name)
    }

    @Test fun `photos next to a damaged meta file still go to their session`() {
        val dir = session("20261224-101500-abc123")
        File(dir, "meta.json").writeText("{\"name\": \"brack")
        File(dir, "CAL_0004.jpg").writeText("taken")
        val s = Store.all(tmp.root).single()
        assertEquals("20261224-101500-abc123", s.meta.getString("client_id"))
        assertEquals(4, s.shots)
        assertTrue(s.finished)
        assertEquals(1, s.pendingPhotos().size)
    }
}
