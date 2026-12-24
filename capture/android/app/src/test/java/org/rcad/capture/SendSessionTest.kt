package org.rcad.capture

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.fail
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import java.io.File

class SendSessionTest {
    @get:Rule val tmp = TemporaryFolder()

    /** A receiver as rcad_capture_receiver.py answers: 404 for a session it hasn't got, 411 for an empty photo. */
    private class Receiver : Api("", "") {
        val sessions = HashMap<String, MutableList<String>>()
        val finished = ArrayList<String>()
        var made = 0
        override fun postJson(path: String, body: JSONObject): JSONObject {
            if (path == "/api/sessions") return JSONObject().put("id", "s${++made}").also { sessions["s$made"] = ArrayList() }
            val id = path.split('/')[3]
            if (id !in sessions) throw ApiException(404, "no such session")
            finished += id
            return JSONObject()
        }
        override fun putPhoto(sessionId: String, file: File) {
            val s = sessions[sessionId] ?: throw ApiException(404, "no such session")
            if (file.length() == 0L) throw ApiException(411, "bad size")
            s += file.name
        }
    }

    private val receiver = Receiver()

    private fun session(vararg photos: String): LocalSession {
        val dir = tmp.newFolder()
        File(dir, "meta.json").writeText(JSONObject().put("name", "x").toString())
        photos.forEach { File(dir, it).writeText("jpg") }
        return Store.open(dir)
    }

    @Test fun `photos of a session deleted on netdash go to a new one`() {
        val s = session("IMG_0003.jpg")
        s.serverId = "deleted"
        s.finished = true
        sendSession(receiver, s, "phone") {}
        assertEquals(listOf("IMG_0003.jpg"), receiver.sessions["s1"])
        assertEquals(listOf("s1"), receiver.finished)
        assertFalse(s.dir.exists())
    }

    @Test fun `a finished session deleted on netdash with nothing left to send is done`() {
        val s = session()
        s.serverId = "deleted"
        s.finished = true
        sendSession(receiver, s, "phone") {}
        assertFalse(s.dir.exists())
        assertEquals(0, receiver.made)
    }

    @Test fun `an empty photo doesn't stop the ones after it`() {
        val s = session("IMG_0002.jpg")
        File(s.dir, "IMG_0001.jpg").writeText("")
        sendSession(receiver, s, "phone") {}
        assertEquals(listOf("IMG_0002.jpg"), receiver.sessions["s1"])
        assertEquals(1, s.uploaded)
        assertEquals(0, s.pendingPhotos().size)
    }

    @Test fun `a refusal is reported once and nothing is deleted`() {
        val s = session("IMG_0001.jpg")
        val api = object : Api("", "") {
            var calls = 0
            override fun postJson(path: String, body: JSONObject): JSONObject {
                calls++
                throw ApiException(404, "not found")
            }
        }
        try {
            sendSession(api, s, "phone") {}
            fail("expected ApiException")
        } catch (e: ApiException) {
            assertEquals(404, e.code)
        }
        assertEquals(1, api.calls)
        assertEquals(1, s.pendingPhotos().size)
    }
}
