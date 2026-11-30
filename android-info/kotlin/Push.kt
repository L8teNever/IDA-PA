package @PKG@

import android.content.ContentProvider
import android.content.ContentValues
import android.content.Context
import android.database.Cursor
import android.net.Uri
import com.google.android.gms.location.Priority
import com.google.firebase.FirebaseApp
import com.google.firebase.FirebaseOptions
import com.google.firebase.messaging.FirebaseMessaging
import com.google.firebase.messaging.FirebaseMessagingService
import com.google.firebase.messaging.RemoteMessage
import org.json.JSONObject
import java.security.MessageDigest
import javax.crypto.Mac
import javax.crypto.spec.SecretKeySpec

/**
 * Stille Push-Nachrichten über Firebase (FCM) – nur für „Jetzt abfragen“ und neue Bereiche, nie sichtbar.
 * In der APK steckt keine Firebase-Konfiguration: die Verbindungsdaten kommen beim Koppeln vom eigenen Server.
 */
object Push {
    private const val KEY = "fcm"

    /** Speichert die Verbindungsdaten. true = neu oder geändert. */
    fun save(ctx: Context, cfg: JSONObject): Boolean {
        val need = listOf("project_id", "sender_id", "app_id", "api_key")
        if (need.any { cfg.optString(it).isEmpty() }) return false
        val p = Info.prefs(ctx)
        val s = cfg.toString()
        if (p.getString(KEY, null) == s) return false
        p.edit().putString(KEY, s).apply()
        init(ctx)
        return true
    }

    fun configured(ctx: Context) = Info.prefs(ctx).getString(KEY, null) != null

    fun init(ctx: Context): Boolean {
        val s = Info.prefs(ctx).getString(KEY, null) ?: return false
        return try {
            val c = JSONObject(s)
            val opt = FirebaseOptions.Builder()
                .setProjectId(c.getString("project_id")).setGcmSenderId(c.getString("sender_id"))
                .setApplicationId(c.getString("app_id")).setApiKey(c.getString("api_key"))
                .build()
            val app = FirebaseApp.getApps(ctx).firstOrNull { it.name == FirebaseApp.DEFAULT_APP_NAME }
            if (app == null) FirebaseApp.initializeApp(ctx.applicationContext, opt)
            true
        } catch (e: Exception) {
            Info.log(ctx, "Push nicht startbar: ${e.message}")
            false
        }
    }

    /** Token holen und dem Server geben (nach dem Koppeln, bei neuen Verbindungsdaten). */
    fun register(ctx: Context) {
        val c = ctx.applicationContext
        if (!init(c)) return
        try {
            FirebaseMessaging.getInstance().token
                .addOnSuccessListener { t -> Info.io.execute { upload(c, t) } }
                .addOnFailureListener { e -> Info.log(c, "Push-Token fehlt: ${e.message}") }
        } catch (e: Exception) { Info.log(c, "Push: ${e.message}") }
    }

    fun upload(ctx: Context, token: String) {
        if (!Info.paired(ctx) || token.isEmpty()) return
        val a = Info.http(ctx, "PUT", "/device/fcm", JSONObject().put("token", token))
        if (a.ok) {
            Info.prefs(ctx).edit().putBoolean("push", true).apply()
            Info.log(ctx, "Push eingerichtet")
        } else Info.log(ctx, "Push-Token nicht gespeichert: ${a.error()}")
    }

    private fun hex(b: ByteArray) = b.joinToString("") { "%02x".format(it) }

    /** Unterschrift des Servers: HMAC-SHA256(SHA-256 des Geräteschlüssels als Hex, "id|level|exp"). */
    fun valid(ctx: Context, id: String, level: String, exp: String, sig: String): Boolean {
        val key = Info.prefs(ctx).getString("hash", "") ?: ""
        if (key.isEmpty() || id.isEmpty() || sig.isEmpty()) return false
        val e = exp.toLongOrNull() ?: return false
        if (e * 1000 < System.currentTimeMillis()) return false
        val mac = Mac.getInstance("HmacSHA256")
        mac.init(SecretKeySpec(key.toByteArray(Charsets.UTF_8), "HmacSHA256"))
        val want = hex(mac.doFinal("$id|$level|$exp".toByteArray(Charsets.UTF_8)))
        return MessageDigest.isEqual(want.toByteArray(), sig.lowercase().toByteArray())
    }

    /** „Jetzt abfragen“: grob = letzte bekannte Position (kein GPS), normal = WLAN/Funk, genau = GPS. Sofort senden. */
    fun answer(ctx: Context, id: String, level: String) {
        val l = when (level) {
            "genau" -> Tracker.current(ctx, Priority.PRIORITY_HIGH_ACCURACY, 8)
            "normal" -> Tracker.current(ctx, Priority.PRIORITY_BALANCED_POWER_ACCURACY, 6)
            else -> Tracker.last(ctx)
        }
        if (l != null) Info.queuePoint(ctx, l, "abfrage-$level")
        if (!Info.send(ctx, id)) Info.flush(ctx, 0)
        Info.log(ctx, "Abfrage ($level) beantwortet" + if (l == null) " – ohne Position" else "")
    }
}

class InfoPushService : FirebaseMessagingService() {
    // läuft schon im Hintergrund-Thread; bei hoher Priorität hat die App hier gut 10 Sekunden
    override fun onMessageReceived(m: RemoteMessage) {
        val d = m.data
        val ctx = applicationContext
        if (!Info.paired(ctx)) return
        when (d["t"]) {
            "req" -> {
                val id = d["id"] ?: ""
                val level = d["level"] ?: "grob"
                if (Push.valid(ctx, id, level, d["exp"] ?: "", d["sig"] ?: "")) Push.answer(ctx, id, level)
                else Info.log(ctx, "Abfrage mit falscher Unterschrift ignoriert")
            }
            "zones" -> Zones.sync(ctx)
        }
    }

    override fun onNewToken(token: String) {
        val c = applicationContext
        Info.io.execute { Push.upload(c, token) }
    }
}

/** Firebase beim Start des Prozesses einrichten – auch wenn nur eine Push-Nachricht die App weckt. */
class PushInit : ContentProvider() {
    override fun onCreate(): Boolean { try { context?.let { Push.init(it) } } catch (_: Throwable) { }; return true }
    override fun query(u: Uri, p: Array<String>?, s: String?, a: Array<String>?, o: String?): Cursor? = null
    override fun getType(u: Uri): String? = null
    override fun insert(u: Uri, v: ContentValues?): Uri? = null
    override fun delete(u: Uri, s: String?, a: Array<String>?): Int = 0
    override fun update(u: Uri, v: ContentValues?, s: String?, a: Array<String>?): Int = 0
}
