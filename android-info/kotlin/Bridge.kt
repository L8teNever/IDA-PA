package @PKG@

import android.Manifest
import android.annotation.SuppressLint
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.provider.Settings
import android.webkit.JavascriptInterface
import android.webkit.WebView
import androidx.core.app.ActivityCompat
import com.google.android.gms.location.Priority
import org.json.JSONArray
import org.json.JSONObject

/**
 * Brücke zur Bedienseite (dist/index.html) als window.IDAInfoNative. Die Seite ist lokal in der App, sie lädt nichts von außen.
 * Langsame Dinge (Koppeln, Senden) laufen im Hintergrund und melden sich als Ereignis „ida-info“ zurück.
 */
class Bridge(private val act: MainActivity, private val web: WebView) {
    companion object {
        @Volatile var pendingPair: String? = null   // idainfo://pair?url=…&code=… (QR-Code mit der Kamera gescannt)
    }

    fun event(type: String, detail: JSONObject = JSONObject()) {
        val js = "window.dispatchEvent(new CustomEvent('ida-info',{detail:" + detail.put("type", type).toString() + "}))"
        web.post { try { web.evaluateJavascript(js, null) } catch (_: Throwable) { } }
    }

    /** Fehler in der Brücke dürfen nie die App beenden (Ausnahmen aus @JavascriptInterface beenden den Prozess). */
    private inline fun <T> safe(what: String, fallback: T, f: () -> T): T = try { f() } catch (e: Throwable) {
        try { Info.log(act, "$what: ${e.javaClass.simpleName} ${e.message ?: ""}") } catch (_: Throwable) { }
        fallback
    }

    @JavascriptInterface fun status(): String = safe("Status", "{}") { statusJson() }

    private fun statusJson(): String {
        val p = Info.prefs(act)
        return JSONObject()
            .put("paired", Info.paired(act)).put("url", Info.url(act)).put("name", p.getString("name", ""))
            .put("device_id", p.getString("device_id", "")).put("model", Build.MANUFACTURER + " " + Build.MODEL)
            .put("version", Info.version(act)).put("android", Build.VERSION.SDK_INT)
            .put("perms", Tracker.perms(act)).put("push", p.getBoolean("push", false)).put("push_config", Push.configured(act))
            .put("last_send", p.getLong("last_send", 0L)).put("error", p.getString("error", "")).put("queue", Info.queued(act))
            .put("activity", Tracker.activity(act) ?: "").put("dnd", Info.dnd(act) ?: "").put("zones", try { JSONArray(p.getString("zones", "[]")).length() } catch (e: Exception) { 0 })
            .put("log", try { JSONArray(p.getString("log", "[]")) } catch (e: Exception) { JSONArray() })
            .toString()
    }

    @JavascriptInterface fun pendingPair(): String = safe("Link", "") { val p = pendingPair.orEmpty(); pendingPair = null; p }

    @JavascriptInterface fun pair(url: String, code: String, name: String) {
        Info.io.execute {
            val err = safe("Koppeln", "Fehler in der App") { Info.pair(act, url, code, name) }
            event("paired", JSONObject().put("error", err ?: ""))
        }
    }

    @JavascriptInterface fun sendNow() {
        Info.io.execute {
            val ok = safe("Senden", false) {
                Tracker.current(act, Priority.PRIORITY_BALANCED_POWER_ACCURACY, 10)?.let { Info.queuePoint(act, it, "app") }
                Info.send(act)
            }
            event("sent", JSONObject().put("ok", ok).put("error", Info.prefs(act).getString("error", "")))
        }
    }

    @JavascriptInterface fun unpair() { Info.io.execute { safe("Entkoppeln", Unit) { Info.unpair(act) }; event("unpaired") } }

    /** Rechte Schritt für Schritt: erst Standort, dann „Immer erlauben“, Bewegung, Akku-Optimierung aus. */
    @JavascriptInterface fun ask(kind: String) { act.runOnUiThread { safe("Recht $kind", Unit) { askNow(kind) } } }

    @SuppressLint("BatteryLife")
    private fun askNow(kind: String) {
        when (kind) {
            "location" -> ActivityCompat.requestPermissions(act, arrayOf(Manifest.permission.ACCESS_FINE_LOCATION, Manifest.permission.ACCESS_COARSE_LOCATION), 41)
            // ab Android 11 öffnet das direkt die Einstellungsseite („Immer zulassen“)
            "background" -> if (Build.VERSION.SDK_INT >= 29) ActivityCompat.requestPermissions(act, arrayOf(Manifest.permission.ACCESS_BACKGROUND_LOCATION), 42)
            "activity" -> if (Build.VERSION.SDK_INT >= 29) ActivityCompat.requestPermissions(act, arrayOf(Manifest.permission.ACTIVITY_RECOGNITION), 43)
            "battery" -> try {
                act.startActivity(Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS, Uri.parse("package:" + act.packageName)))
            } catch (e: Exception) { act.startActivity(Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS)) }
            else -> act.startActivity(Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.parse("package:" + act.packageName)))
        }
    }

    /** Nach Rückkehr in die App (Rechte-Dialog, Einstellungen): alles neu anmelden und die Seite auffrischen. */
    fun resumed() {
        Info.io.execute {
            if (safe("Start", false) { Info.paired(act) }) safe("Anmelden", Unit) {
                Push.init(act)
                Tracker.setup(act)
                if (!Push.configured(act) || !Info.prefs(act).getBoolean("push", false)) {
                    Info.refreshConfig(act)
                    Push.register(act)
                }
            }
            event("resume")
        }
    }

    fun deepLink(i: Intent?): Boolean {
        val d = i?.data ?: return false
        if (d.scheme != "idainfo") return false
        pendingPair = d.toString()
        event("pairlink")
        return true
    }
}
