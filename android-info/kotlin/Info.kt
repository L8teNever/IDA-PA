package @PKG@

import android.app.NotificationManager
import android.content.Context
import android.location.Location
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import android.os.BatteryManager
import android.os.Build
import android.os.PowerManager
import androidx.work.Constraints
import androidx.work.ExistingPeriodicWorkPolicy
import androidx.work.ExistingWorkPolicy
import androidx.work.NetworkType
import androidx.work.OneTimeWorkRequestBuilder
import androidx.work.PeriodicWorkRequestBuilder
import androidx.work.WorkManager
import androidx.work.Worker
import androidx.work.WorkerParameters
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.net.HttpURLConnection
import java.net.URL
import java.security.MessageDigest
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit

/**
 * Kern von IDA Info auf dem Handy: Kopplung, Warteschlange und Senden an den Server (POST /device/report).
 *
 * Strom sparen: Es läuft kein Dienst und keine offene Verbindung. Android weckt die App nur bei einem Bereichs-Wechsel
 * (Tracker.kt), einem Aktivitäts-Wechsel, einer Position während der Fahrt oder einer Push-Nachricht (Push.kt).
 * Gesendet wird gebündelt über WorkManager – erst, wenn Netz da ist. Ohne Netz bleibt alles in der Warteschlange (Datei).
 */
object Info {
    private const val PREFS = "ida_info"
    private const val MAX_QUEUE = 5000
    val io = Executors.newSingleThreadExecutor()
    private val lock = Any()

    fun prefs(ctx: Context) = ctx.applicationContext.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
    fun url(ctx: Context) = prefs(ctx).getString("url", "") ?: ""
    fun secret(ctx: Context) = prefs(ctx).getString("secret", "") ?: ""
    fun paired(ctx: Context) = secret(ctx).isNotEmpty() && url(ctx).isNotEmpty()

    fun version(ctx: Context): String = try {
        ctx.packageManager.getPackageInfo(ctx.packageName, 0).versionName ?: "?"
    } catch (e: Exception) { "?" }

    // ---------- kleines Protokoll für die Bedienseite ----------
    fun log(ctx: Context, msg: String) {
        val p = prefs(ctx)
        val a = try { JSONArray(p.getString("log", "[]")) } catch (e: Exception) { JSONArray() }
        a.put(JSONObject().put("t", System.currentTimeMillis()).put("m", msg.take(300)))
        val out = JSONArray()
        for (i in maxOf(0, a.length() - 60) until a.length()) out.put(a.get(i))
        p.edit().putString("log", out.toString()).apply()
    }

    fun sha256Hex(s: String): String =
        MessageDigest.getInstance("SHA-256").digest(s.toByteArray(Charsets.UTF_8)).joinToString("") { "%02x".format(it) }

    // ---------- HTTP ----------
    class Answer(val code: Int, val body: JSONObject?) {
        val ok get() = code in 200..299
        fun error(): String = body?.optString("detail")?.takeIf { it.isNotEmpty() } ?: if (code == 0) "Server nicht erreichbar" else "HTTP $code"
    }

    fun http(ctx: Context, method: String, path: String, body: JSONObject? = null, base: String? = null, auth: Boolean = true): Answer {
        val root = (base ?: url(ctx)).trimEnd('/')
        if (root.isEmpty()) return Answer(0, null)
        var c: HttpURLConnection? = null
        return try {
            c = URL("$root/api/v1$path").openConnection() as HttpURLConnection
            c.requestMethod = method
            c.connectTimeout = 15000
            c.readTimeout = 20000
            c.setRequestProperty("Accept", "application/json")
            if (auth) c.setRequestProperty("Authorization", "Bearer " + secret(ctx))
            if (body != null) {
                c.doOutput = true
                c.setRequestProperty("Content-Type", "application/json")
                c.outputStream.use { it.write(body.toString().toByteArray(Charsets.UTF_8)) }
            }
            val code = c.responseCode
            val text = (if (code < 400) c.inputStream else c.errorStream)?.bufferedReader()?.use { it.readText() } ?: ""
            Answer(code, try { JSONObject(text) } catch (e: Exception) { null })
        } catch (e: Exception) {
            Answer(0, JSONObject().put("detail", "Server nicht erreichbar (${e.javaClass.simpleName})"))
        } finally {
            c?.disconnect()
        }
    }

    // ---------- Koppeln ----------
    /** Koppelt das Handy mit dem Einmal-Code von der Info-Seite. Gibt null zurück oder die Fehlermeldung. */
    fun pair(ctx: Context, rawUrl: String, code: String, name: String): String? {
        var u = rawUrl.trim().trimEnd('/')
        if (u.isEmpty()) return "Adresse fehlt"
        if (!u.startsWith("http://") && !u.startsWith("https://")) u = "https://$u"
        if (u.startsWith("http://")) return "Bitte eine https-Adresse"
        val a = http(ctx, "POST", "/device/pair", JSONObject().put("code", code.trim().lowercase()).put("name", name.trim()), base = u, auth = false)
        if (!a.ok) return a.error()
        val b = a.body ?: return "Leere Antwort vom Server"
        val secret = b.optString("secret")
        if (secret.isEmpty()) return "Antwort ohne Geräteschlüssel"
        prefs(ctx).edit()
            .putString("url", u).putString("secret", secret).putString("hash", sha256Hex(secret))
            .putString("device_id", b.optString("device_id")).putString("name", name.trim())
            .putLong("zones_version", -1L).remove("last_send").remove("error")
            .apply()
        b.optJSONObject("fcm")?.let { Push.save(ctx, it) }
        log(ctx, "Gekoppelt mit $u")
        Zones.sync(ctx)
        Tracker.setup(ctx)
        Push.register(ctx)
        heartbeat(ctx)
        flush(ctx, 0)
        return null
    }

    fun unpair(ctx: Context) {
        Tracker.stop(ctx)
        WorkManager.getInstance(ctx).cancelAllWork()
        synchronized(lock) { queueFile(ctx).delete() }
        val keepLog = prefs(ctx).getString("log", "[]")
        prefs(ctx).edit().clear().putString("log", keepLog).apply()
        log(ctx, "Entkoppelt")
    }

    /** Holt die Firebase-Verbindungsdaten nach, falls sie beim Koppeln noch nicht eingerichtet waren. */
    fun refreshConfig(ctx: Context) {
        if (!paired(ctx)) return
        val a = http(ctx, "GET", "/device/config")
        if (a.code == 401) { prefs(ctx).edit().putString("error", a.error()).apply(); return }
        val fcm = a.body?.optJSONObject("fcm") ?: return
        if (Push.save(ctx, fcm)) Push.register(ctx)
    }

    // ---------- Warteschlange (eine JSON-Zeile pro Position) ----------
    private fun queueFile(ctx: Context) = File(ctx.applicationContext.filesDir, "queue.jsonl")

    fun queued(ctx: Context): Int = synchronized(lock) {
        val f = queueFile(ctx)
        if (f.exists()) f.useLines { l -> l.count { it.isNotBlank() } } else 0
    }

    fun queuePoint(ctx: Context, l: Location, src: String) {
        val o = JSONObject().put("t", l.time).put("lat", l.latitude).put("lon", l.longitude).put("src", src)
        if (l.hasAccuracy()) o.put("acc", l.accuracy.toDouble())
        if (l.hasSpeed()) o.put("speed", l.speed.toDouble())
        if (l.hasAltitude()) o.put("alt", l.altitude)
        append(ctx, JSONObject().put("p", o))
    }

    fun queueState(ctx: Context, key: String, value: String, at: Long = System.currentTimeMillis()) {
        append(ctx, JSONObject().put("s", JSONObject().put("t", at).put("key", key).put("value", value)))
    }

    private fun append(ctx: Context, line: JSONObject) = synchronized(lock) {
        val f = queueFile(ctx)
        f.appendText(line.toString() + "\n")
        if (f.length() > 2_000_000) {   // sehr lange offline: nur die neuesten behalten
            val keep = f.readLines().filter { it.isNotBlank() }.takeLast(MAX_QUEUE)
            f.writeText(keep.joinToString("\n", postfix = "\n"))
        }
    }

    /** Aktueller Handy-Zustand – geht bei jeder Meldung mit, der Server speichert nur Wechsel. */
    fun snapshot(ctx: Context): JSONObject {
        val o = JSONObject().put("t", System.currentTimeMillis())
        try {
            val bm = ctx.getSystemService(Context.BATTERY_SERVICE) as BatteryManager
            val pct = bm.getIntProperty(BatteryManager.BATTERY_PROPERTY_CAPACITY)
            if (pct in 0..100) o.put("battery", pct)
            o.put("charging", bm.isCharging)
        } catch (e: Exception) { }
        try {
            val cm = ctx.getSystemService(Context.CONNECTIVITY_SERVICE) as ConnectivityManager
            val caps = cm.getNetworkCapabilities(cm.activeNetwork)
            o.put("network", when {
                caps == null -> "aus"
                caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) -> "wlan"
                caps.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR) -> "mobil"
                else -> "anderes"
            })
        } catch (e: Exception) { }
        try {
            val pm = ctx.getSystemService(Context.POWER_SERVICE) as PowerManager
            o.put("power_save", pm.isPowerSaveMode)
        } catch (e: Exception) { }
        dnd(ctx)?.let { o.put("dnd", it) }
        Tracker.activity(ctx)?.let { o.put("activity", it) }
        return o
    }

    /**
     * „Nicht stören“ / Modi: wie stark gerade gefiltert wird – immer mit Wert (auch „aus“), sonst bliebe ein alter Stand stehen.
     * Welcher Modus (Schlafenszeit, eigene Modi) das ausgelöst hat, verrät Android fremden Apps nicht.
     */
    fun dnd(ctx: Context): String? = try {
        when ((ctx.getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager).currentInterruptionFilter) {
            NotificationManager.INTERRUPTION_FILTER_ALL -> "aus"
            NotificationManager.INTERRUPTION_FILTER_PRIORITY -> "wichtig"
            NotificationManager.INTERRUPTION_FILTER_ALARMS -> "wecker"
            NotificationManager.INTERRUPTION_FILTER_NONE -> "still"
            else -> null
        }
    } catch (e: Exception) { null }

    /**
     * Schickt die Warteschlange (höchstens 500 Einträge pro Durchgang) samt Zustand. true = alles raus.
     * Läuft nie auf dem Haupt-Thread (WorkManager, Push oder io).
     */
    fun send(ctx: Context, requestId: String? = null): Boolean {
        if (!paired(ctx)) return true
        var rounds = 0
        while (true) {
            val lines = synchronized(lock) {
                val f = queueFile(ctx)
                if (f.exists()) f.readLines().filter { it.isNotBlank() }.take(500) else emptyList()
            }
            val points = JSONArray()
            val states = JSONArray()
            for (l in lines) {
                try {
                    val o = JSONObject(l)
                    o.optJSONObject("p")?.let { points.put(it) }
                    o.optJSONObject("s")?.let { states.put(it) }
                } catch (e: Exception) { }
            }
            val body = JSONObject().put("points", points).put("states", states).put("state", snapshot(ctx))
                .put("app_version", version(ctx))
                .put("info", JSONObject().put("model", Build.MANUFACTURER + " " + Build.MODEL).put("android", Build.VERSION.RELEASE)
                    .put("perms", Tracker.perms(ctx)))
            if (requestId != null && rounds == 0) body.put("request_id", requestId)
            val a = http(ctx, "POST", "/device/report", body)
            if (!a.ok) {
                prefs(ctx).edit().putString("error", a.error()).apply()
                if (a.code == 401) log(ctx, "Server kennt das Gerät nicht mehr – bitte neu koppeln")
                return false
            }
            synchronized(lock) {   // gesendete Zeilen entfernen (inzwischen Dazugekommene bleiben)
                val f = queueFile(ctx)
                val now = if (f.exists()) f.readLines().filter { it.isNotBlank() } else emptyList()
                val rest = now.drop(lines.size)
                if (rest.isEmpty()) f.delete() else f.writeText(rest.joinToString("\n", postfix = "\n"))
            }
            prefs(ctx).edit().putLong("last_send", System.currentTimeMillis()).remove("error").apply()
            val zv = a.body?.optLong("zones_version", -1L) ?: -1L
            if (zv >= 0 && zv != prefs(ctx).getLong("zones_version", -1L)) Zones.sync(ctx)
            rounds++
            if (lines.size < 500 || rounds >= 20) return lines.size < 500
        }
    }

    // ---------- Planung über WorkManager ----------
    /** Senden einplanen: delaySec = 0 sofort (sobald Netz da ist), sonst gebündelt – ein schon geplanter Termin bleibt. */
    fun flush(ctx: Context, delaySec: Long) {
        val req = OneTimeWorkRequestBuilder<SendWorker>()
            .setConstraints(Constraints.Builder().setRequiredNetworkType(NetworkType.CONNECTED).build())
            .setInitialDelay(delaySec, TimeUnit.SECONDS)
            .build()
        WorkManager.getInstance(ctx).enqueueUniqueWork("send", if (delaySec == 0L) ExistingWorkPolicy.REPLACE else ExistingWorkPolicy.KEEP, req)
    }

    /** Lebenszeichen alle 30 Minuten (Akku, Laden, Netz) und Zonen neu anmelden, falls Android sie verworfen hat. */
    fun heartbeat(ctx: Context) {
        val req = PeriodicWorkRequestBuilder<HeartbeatWorker>(30, TimeUnit.MINUTES)
            .setConstraints(Constraints.Builder().setRequiredNetworkType(NetworkType.CONNECTED).build())
            .build()
        WorkManager.getInstance(ctx).enqueueUniquePeriodicWork("heartbeat", ExistingPeriodicWorkPolicy.KEEP, req)
    }
}

class SendWorker(ctx: Context, params: WorkerParameters) : Worker(ctx, params) {
    override fun doWork(): Result = if (Info.send(applicationContext)) Result.success() else Result.retry()
}

class HeartbeatWorker(ctx: Context, params: WorkerParameters) : Worker(ctx, params) {
    override fun doWork(): Result {
        val ctx = applicationContext
        if (!Info.paired(ctx)) return Result.success()
        val p = Info.prefs(ctx)
        if (System.currentTimeMillis() - p.getLong("setup_at", 0L) > 6 * 3600_000L) {
            Info.refreshConfig(ctx)
            Zones.sync(ctx)
            Tracker.setup(ctx)
        }
        val guess = p.getLong("guess_until", 0L)   // siehe LocReceiver: „hier“ verlassen, aber nie Bewegung erkannt
        if (guess > 0 && System.currentTimeMillis() > guess && Tracker.activity(ctx).let { it == null || it == "STILL" }) {
            p.edit().remove("guess_until").apply()
            Tracker.still(ctx)
        }
        if (System.currentTimeMillis() - p.getLong("last_send", 0L) > 25 * 60_000L) Info.send(ctx)
        return Result.success()
    }
}
