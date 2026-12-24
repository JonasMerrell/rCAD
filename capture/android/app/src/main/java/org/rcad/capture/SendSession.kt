package org.rcad.capture

import org.json.JSONObject

/**
 * Sends a session's waiting photos, deleting each once netdash has it, and completes the session
 * when it is finished. `sent` is called after each photo.
 */
fun sendSession(api: Api, s: LocalSession, device: String, sent: () -> Unit) {
    try {
        sendOnce(api, s, device, sent)
    } catch (e: ApiException) {
        // 404: its folder was removed on netdash, or this is another receiver
        if (e.code != 404 || s.serverId == null) throw e
        s.serverId = null
        if (s.pendingPhotos().isNotEmpty()) sendOnce(api, s, device, sent)
        else if (s.finished && s.writingCount() == 0) s.dir.deleteRecursively()
    }
}

private fun sendOnce(api: Api, s: LocalSession, device: String, sent: () -> Unit) {
    if (s.serverId == null) {
        val body = JSONObject()
            .put("name", s.name)
            .put("stamp", s.meta.optString("stamp"))
            .put("created", s.meta.optString("created"))
            .put("client_id", s.meta.optString("client_id"))
            .put("notes", s.meta.optString("notes"))
            .put("ruler_mm", s.meta.opt("ruler_mm"))
            .put("device", device)
            .put("app", "rCAD Capture ${BuildConfigShim.VERSION}")
            .put("camera", s.meta.optJSONObject("camera") ?: JSONObject())
            .put("reference", s.reference ?: JSONObject.NULL)
        s.serverId = api.postJson("/api/sessions", body).getString("id")
    }
    val sid = s.serverId!!
    for (f in s.pendingPhotos()) {
        val empty = f.length() == 0L // no photo, and netdash refuses it
        if (!empty) api.putPhoto(sid, f)
        f.delete()
        if (!empty) s.markUploaded()
        sent()
    }
    if (s.finished && s.writingCount() == 0 && s.pendingPhotos().isEmpty()) {
        api.postJson("/api/sessions/${Api.enc(sid)}/finish", JSONObject()
            .put("captured", s.shots)
            .put("reference", s.reference ?: JSONObject.NULL)
            .put("ruler_mm", s.meta.opt("ruler_mm"))
            .put("camera", s.meta.optJSONObject("camera") ?: JSONObject()))
        s.dir.deleteRecursively()
    }
}
