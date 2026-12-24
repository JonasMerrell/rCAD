package org.rcad.capture

import android.content.Context
import org.json.JSONException
import org.json.JSONObject
import java.io.File
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import java.util.UUID

/**
 * Capture sessions waiting on the phone. Photos live only in the app's private
 * storage (never the gallery) and are deleted as soon as netdash confirms them.
 *
 *   files/sessions/<localId>/meta.json
 *   files/sessions/<localId>/IMG_0001.jpg   (a finished capture, waiting to upload)
 *   files/sessions/<localId>/.IMG_0002.jpg.part (still being written by the camera)
 *
 * There is one LocalSession per folder in the process ([Store.open]): the camera screen and the
 * uploader both change meta.json, and two copies of it would undo each other's changes.
 */
class LocalSession internal constructor(val dir: File) {
    val metaFile = File(dir, "meta.json")
    val meta: JSONObject = try {
        if (metaFile.exists()) JSONObject(metaFile.readText()) else JSONObject()
    } catch (e: JSONException) {
        recovered()
    }

    /**
     * For a meta.json that can't be read: the photos must still reach netdash. The client id is the
     * folder's name, so they go to the netdash session they belong to; it is finished because the
     * next free photo number isn't known any more.
     */
    private fun recovered(): JSONObject = JSONObject()
        .put("name", "scan").put("client_id", dir.name).put("shots", lastNumber()).put("finished", true)

    /** The highest number of a photo still in the folder. */
    private fun lastNumber(): Int = (dir.list() ?: emptyArray()).maxOfOrNull { n ->
        Regex("""\.?(?:IMG|CAL)_(\d+)\.jpg(?:\.part)?""").matchEntire(n)?.groupValues?.get(1)?.toIntOrNull() ?: 0
    } ?: 0

    val localId: String get() = dir.name
    val name: String get() = meta.optString("name", "scan")
    var serverId: String?
        get() = meta.optString("serverId", "").ifEmpty { null }
        set(v) = put("serverId", v ?: "")
    var finished: Boolean
        get() = meta.optBoolean("finished", false)
        set(v) = put("finished", v)
    /** Photos taken in this session (also the next file number). */
    val shots: Int get() = meta.optInt("shots", 0)
    val uploaded: Int get() = meta.optInt("uploaded", 0)

    /** The known-size reference object for calibration photos, or null. */
    var reference: JSONObject?
        get() = meta.optJSONObject("reference")
        set(v) = put("reference", v ?: JSONObject.NULL)

    /** Change one value and write meta.json. */
    @Synchronized
    fun put(key: String, value: Any) {
        meta.put(key, value)
        save()
    }

    val calibrationShots: Int get() = meta.optInt("cal_shots", 0)

    /** Photos share one numbering; calibration photos (reference in view) are CAL_nnnn.jpg. */
    @Synchronized
    fun nextFile(calibration: Boolean): Pair<File, File> {
        val n = maxOf(shots, lastNumber()) + 1
        meta.put("shots", n)
        if (calibration) meta.put("cal_shots", calibrationShots + 1)
        save()
        val name = String.format(Locale.US, if (calibration) "CAL_%04d.jpg" else "IMG_%04d.jpg", n)
        return File(dir, ".$name.part") to File(dir, name)
    }

    @Synchronized
    fun markUploaded() {
        meta.put("uploaded", uploaded + 1)
        save()
    }

    @Synchronized
    fun pendingPhotos(): List<File> =
        (dir.listFiles() ?: emptyArray()).filter { it.isFile && (it.name.startsWith("IMG_") || it.name.startsWith("CAL_")) && it.name.endsWith(".jpg") }.sortedBy { it.name }

    fun writingCount(): Int = (dir.listFiles() ?: emptyArray()).count { it.name.endsWith(".part") }

    @Synchronized
    fun save() {
        val tmp = File(dir, "meta.json.tmp")
        tmp.writeText(meta.toString(2))
        tmp.renameTo(metaFile)
    }
}

object Store {
    fun root(context: Context): File = File(context.noBackupFilesDir, "sessions").apply { mkdirs() }

    private val opened = HashMap<File, LocalSession>()

    /** The one LocalSession of a folder. */
    @Synchronized
    fun open(dir: File): LocalSession = opened.getOrPut(dir.absoluteFile) { LocalSession(dir) }

    fun all(context: Context): List<LocalSession> = all(root(context))

    @Synchronized
    fun all(root: File): List<LocalSession> {
        opened.keys.removeAll { !it.isDirectory }
        return (root.listFiles() ?: emptyArray()).filter { it.isDirectory && File(it, "meta.json").exists() }
            .sortedBy { it.name }.map { open(it) }
    }

    fun create(context: Context, name: String, notes: String, rulerMm: Double?): LocalSession {
        val now = Date()
        val stamp = SimpleDateFormat("yyyy-MM-dd_HHmm", Locale.US).format(now)
        val iso = SimpleDateFormat("yyyy-MM-dd'T'HH:mm:ssZ", Locale.US).format(now)
        val id = SimpleDateFormat("yyyyMMdd-HHmmss", Locale.US).format(now) + "-" + UUID.randomUUID().toString().take(6)
        val dir = File(root(context), id).apply { mkdirs() }
        val s = open(dir)
        s.meta.put("name", name.ifBlank { "scan" })
        s.meta.put("notes", notes)
        s.meta.put("ruler_mm", rulerMm ?: JSONObject.NULL)
        s.meta.put("stamp", stamp)
        s.meta.put("created", iso)
        s.meta.put("client_id", id)
        s.meta.put("shots", 0)
        s.save()
        return s
    }

    fun pendingCount(context: Context): Int = all(context).sumOf { it.pendingPhotos().size }

    fun pendingBytes(context: Context): Long = all(context).sumOf { s -> s.pendingPhotos().sumOf { it.length() } }

    /** Leftover .part files from a crash are useless: remove them. */
    fun cleanStale(context: Context) {
        val cutoff = System.currentTimeMillis() - 10 * 60 * 1000
        all(context).forEach { s ->
            s.dir.listFiles()?.filter { it.name.endsWith(".part") && it.lastModified() < cutoff }?.forEach { it.delete() }
        }
    }
}
