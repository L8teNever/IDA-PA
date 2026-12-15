package @PKG@

import android.Manifest
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.ContentProvider
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.database.Cursor
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.PorterDuff
import android.graphics.PorterDuffXfermode
import android.graphics.Rect
import android.net.Uri
import android.os.Build
import android.os.Looper
import android.webkit.CookieManager
import android.webkit.JavascriptInterface
import android.webkit.WebView
import androidx.core.app.ActivityCompat
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.app.Person
import androidx.core.app.RemoteInput
import androidx.core.content.ContextCompat
import androidx.core.content.pm.ShortcutInfoCompat
import androidx.core.content.pm.ShortcutManagerCompat
import androidx.core.graphics.drawable.IconCompat
import com.google.firebase.FirebaseApp
import com.google.firebase.FirebaseOptions
import com.google.firebase.messaging.FirebaseMessaging
import com.google.firebase.messaging.FirebaseMessagingService
import com.google.firebase.messaging.RemoteMessage
import org.json.JSONObject
import java.io.File
import java.net.HttpURLConnection
import java.net.URL

/**
 * Benachrichtigungen der Android-App über Googles FCM.
 *
 * In der APK steckt KEINE Firebase-Konfiguration (das Repo ist öffentlich): Die Chats-Seite holt die Verbindungsdaten nach der
 * Anmeldung vom eigenen Server und gibt sie über [Bridge.pushSetup] herein. Sie werden hier gemerkt, damit die App auch nach einem
 * Neustart des Handys Meldungen annehmen kann, ohne dass die Seite offen ist ([PushInit]).
 * Im Hintergrund läuft nichts: Google weckt die App nur, wenn eine Nachricht kommt.
 */
object Push {
    private const val PREFS = "ida_push"
    private const val CHANNEL = "chats"
    const val REPLY_KEY = "reply"
    @Volatile var visible = false          // App gerade im Vordergrund: dann zeigt die Seite selbst den Hinweis
    @Volatile var pending: String? = null   // Chat aus einer angetippten Meldung, den die Seite beim Start öffnen soll

    private fun prefs(ctx: Context) = ctx.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
    fun enabled(ctx: Context) = prefs(ctx).getBoolean("on", false)

    /** Privat-Modus der Seite (app.js: pvSave): {hide, names, chats: {Chat: 1|0}}. Gemerkt, weil Meldungen auch bei geschlossener App kommen. */
    fun setPrivacy(ctx: Context, json: String) { prefs(ctx).edit().putString("privacy", json).apply() }
    /** null = Meldung normal; sonst ohne Text (und bei names=true auch ohne Namen und Bild). */
    private fun privacy(ctx: Context, chat: String): Boolean? = try {
        val f = JSONObject(prefs(ctx).getString("privacy", null) ?: "{}")
        val own = f.optJSONObject("chats")?.takeIf { chat.isNotEmpty() && it.has(chat) }?.optInt(chat)
        if (if (own == null) f.optBoolean("hide") else own == 1) f.optBoolean("names") else null
    } catch (e: Exception) { null }

    /** Firebase mit den gemerkten Daten einrichten. false = noch nichts gemerkt oder Daten unbrauchbar. */
    fun init(ctx: Context): Boolean {
        val raw = prefs(ctx).getString("cfg", null) ?: return false
        return try {
            val c = JSONObject(raw)
            val opt = FirebaseOptions.Builder()
                .setApiKey(c.getString("api_key")).setApplicationId(c.getString("app_id"))
                .setProjectId(c.getString("project_id")).setGcmSenderId(c.getString("sender_id")).build()
            val app = FirebaseApp.getApps(ctx).firstOrNull { it.name == FirebaseApp.DEFAULT_APP_NAME }
            if (app != null && app.options != opt) app.delete()   // anderes Firebase-Projekt hochgeladen
            if (app == null || app.options != opt) FirebaseApp.initializeApp(ctx.applicationContext, opt)
            true
        } catch (e: Exception) {
            false
        }
    }

    fun setup(act: MainActivity, cfg: String, done: (token: String?, error: String?) -> Unit) {
        prefs(act).edit().putString("cfg", cfg).apply()
        if (!init(act)) return done(null, "Die Firebase-Daten vom Server sind unvollständig")
        if (Build.VERSION.SDK_INT >= 33 && ContextCompat.checkSelfPermission(act, Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED)
            ActivityCompat.requestPermissions(act, arrayOf(Manifest.permission.POST_NOTIFICATIONS), 71)
        try {
            FirebaseMessaging.getInstance().token.addOnCompleteListener { t ->
                if (t.isSuccessful && t.result != null) { prefs(act).edit().putBoolean("on", true).apply(); done(t.result, null) }
                else done(null, t.exception?.message ?: "Google hat kein Token vergeben")
            }
        } catch (e: Exception) {
            done(null, e.message ?: "Firebase ließ sich nicht starten")
        }
    }

    fun off(ctx: Context) {
        prefs(ctx).edit().putBoolean("on", false).apply()
        try { if (init(ctx)) FirebaseMessaging.getInstance().deleteToken() } catch (e: Exception) { /* egal */ }
    }

    /** Adresse der Chats-Seite merken: von dort holt [avatar] das Profilbild. */
    fun origin(ctx: Context, o: String) = prefs(ctx).edit().putString("origin", o).apply()
    fun originOf(ctx: Context): String = prefs(ctx).getString("origin", null) ?: "@CHATS_URL@"

    /**
     * Profilbild des Chats, rund zugeschnitten – oder null (dann bleibt es beim App-Symbol). Die Anmeldung (Cloudflare) kommt aus den
     * Cookies der WebView. Das Bild liegt einen Tag im Cache der App, damit nicht jede Meldung das Netz braucht.
     */
    private fun avatar(ctx: Context, av: String): Bitmap? {
        if (av.isEmpty()) return null
        return try {
            val f = File(ctx.cacheDir, "av-" + Integer.toHexString(av.hashCode()))
            if (!f.exists() || System.currentTimeMillis() - f.lastModified() > 86_400_000L) {
                val url = originOf(ctx) + "/api/v1/avatar/" + Uri.encode(av)
                val c = URL(url).openConnection() as HttpURLConnection
                try {
                    c.connectTimeout = 4000
                    c.readTimeout = 4000
                    c.instanceFollowRedirects = false   // Umleitung = Anmeldung abgelaufen
                    CookieManager.getInstance().getCookie(url)?.let { c.setRequestProperty("Cookie", it) }
                    if (c.responseCode != 200 || c.contentType?.startsWith("image/") != true) return null
                    f.writeBytes(c.inputStream.use { it.readBytes() })
                } finally {
                    c.disconnect()
                }
            }
            val src = BitmapFactory.decodeFile(f.path) ?: return null
            val n = 192
            val s = minOf(src.width, src.height)
            val out = Bitmap.createBitmap(n, n, Bitmap.Config.ARGB_8888)
            val cv = Canvas(out)
            val p = Paint(Paint.ANTI_ALIAS_FLAG or Paint.FILTER_BITMAP_FLAG)
            cv.drawCircle(n / 2f, n / 2f, n / 2f, p)
            p.xfermode = PorterDuffXfermode(PorterDuff.Mode.SRC_IN)
            cv.drawBitmap(src, Rect((src.width - s) / 2, (src.height - s) / 2, (src.width + s) / 2, (src.height + s) / 2), Rect(0, 0, n, n), p)
            out
        } catch (e: Exception) {
            null
        }
    }

    fun allowed(ctx: Context) = NotificationManagerCompat.from(ctx).areNotificationsEnabled()

    /** Meldung des Chats wegnehmen: Chat geöffnet oder gelesen (auch in Beeper oder auf einem anderen Gerät). */
    fun dismiss(ctx: Context, chat: String) {
        if (chat.isEmpty()) return
        try { NotificationManagerCompat.from(ctx).cancel("chat-$chat", 1) } catch (e: Exception) { /* egal */ }
    }

    /**
     * Text für die Sprachausgabe (Android Auto liest Meldungen vor): Symbole wie 🎤 würden als „Mikrofon“ o. Ä. vorgelesen oder
     * übersprungen. Darum stehen die Wörter da: „Sprachnachricht“, „Foto“, „Video“, „Audio“, „Datei“ (auch hinter „Name: “ in Gruppen).
     */
    fun speakable(body: String): String = body
        .replace("🎤 Sprachnachricht", "Sprachnachricht").replace("🎵 Audio", "Audio").replace("🎥 Video", "Video")
        .replace("📷 Foto", "Foto").replace("📎 Datei", "Datei")

    /** Die schon gezeigten Nachrichten dieses Chats (höchstens 4), damit eine neue Meldung den Verlauf behält. */
    private fun history(ctx: Context, chat: String): List<NotificationCompat.MessagingStyle.Message> {
        if (chat.isEmpty()) return emptyList()
        return try {
            val nm = ctx.getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
            val old = nm.activeNotifications.firstOrNull { it.id == 1 && it.tag == "chat-$chat" }?.notification ?: return emptyList()
            NotificationCompat.MessagingStyle.extractMessagingStyleFromNotification(old)?.messages?.takeLast(4) ?: emptyList()
        } catch (e: Exception) { emptyList() }
    }

    /** Meldung zeigen: eine pro Chat (neue ersetzt die alte), mit dem Profilbild des Chats, Tipp öffnet den Chat. */
    fun show(ctx: Context, d: Map<String, String>) {
        if (!allowed(ctx)) return
        val nm = ctx.getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
        if (Build.VERSION.SDK_INT >= 26 && nm.getNotificationChannel(CHANNEL) == null)
            nm.createNotificationChannel(NotificationChannel(CHANNEL, "Nachrichten", NotificationManager.IMPORTANCE_HIGH))
        val chat = d["chat"].orEmpty()
        val open = Intent(ctx, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP).putExtra("chat", chat)
        val pi = PendingIntent.getActivity(ctx, chat.hashCode(), open, PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE)
        val pv = if (d["test"] == "1" || d["quiet"] == "1") null else privacy(ctx, chat)
        val realTitle = d["title"]?.takeIf { it.isNotEmpty() } ?: "Chats"
        val title = if (pv == true) "Chats" else realTitle
        val body = if (pv != null && d["type"] == "read") "Deine Nachricht wurde gelesen" else when (pv) { null -> d["body"].orEmpty(); true -> "Neue Nachricht"; false -> "Neue Nachricht von $realTitle" }
        val b = NotificationCompat.Builder(ctx, CHANNEL)
            .setSmallIcon(android.R.drawable.stat_notify_chat)
            .setContentTitle(title).setContentText(body)
        val pic = if (pv == true) null else avatar(ctx, d["av"].orEmpty())
        val icon = pic?.let { IconCompat.createWithBitmap(it) }
        val who = Person.Builder().setName(title).setKey(chat.ifEmpty { "chats" }).apply { if (icon != null) setIcon(icon) }.build()
        // Immer als Unterhaltung (MessagingStyle): nur so liest Android Auto die Meldung vor und bietet Antworten per Sprache an.
        // Die letzten Nachrichten des Chats bleiben darin stehen, damit Auto mehr als die letzte Zeile vorliest.
        val style = NotificationCompat.MessagingStyle(Person.Builder().setName("Ich").setKey("me").build())
        // type "text": dieselbe Sprachnachricht mit Text (vom Server umgewandelt) – ersetzt die letzte Zeile, ohne neuen Ton
        val upd = d["type"] == "text"
        if (d["quiet"] != "1" && d["type"] != "read" && d["test"] != "1") history(ctx, chat).let { if (upd) it.dropLast(1) else it }.forEach { style.addMessage(it) }
        style.addMessage(speakable(body), System.currentTimeMillis(), who)
        b.setStyle(style)
        if (pic != null) b.setLargeIcon(pic)
        if (pic != null && icon != null && chat.isNotEmpty()) {
            try {
                val sc = ShortcutInfoCompat.Builder(ctx, "chat-$chat").setShortLabel(title).setLongLived(true).setIcon(icon).setPerson(who)
                    .setIntent(Intent(open).setAction(Intent.ACTION_VIEW)).build()
                if (ShortcutManagerCompat.pushDynamicShortcut(ctx, sc)) b.setShortcutId("chat-$chat")
            } catch (e: Exception) { /* ohne Kurzbefehl bleibt es eine normale Meldung mit Bild */ }
        }
        // „Antworten“ direkt in der Meldung (ReplyReceiver in Share.kt) – nicht für Ida/WebUntis und die Test-Meldung
        val from = d["from"].orEmpty().ifEmpty { chat }
        if (chat.isNotEmpty() && from != "ida" && !from.startsWith("untis:") && d["test"] != "1") {
            val ri = RemoteInput.Builder(REPLY_KEY).setLabel("Antworten").build()
            val rIntent = Intent(ctx, ReplyReceiver::class.java).putExtra("chat", chat).putExtra("from", from).putExtra("title", title)
            val rFlags = PendingIntent.FLAG_UPDATE_CURRENT or (if (Build.VERSION.SDK_INT >= 31) PendingIntent.FLAG_MUTABLE else 0)
            val rpi = PendingIntent.getBroadcast(ctx, ("reply-$chat").hashCode(), rIntent, rFlags)
            b.addAction(NotificationCompat.Action.Builder(IconCompat.createWithResource(ctx, android.R.drawable.ic_menu_send), "Antworten", rpi)
                .addRemoteInput(ri).setAllowGeneratedReplies(true).setShowsUserInterface(false)
                .setSemanticAction(NotificationCompat.Action.SEMANTIC_ACTION_REPLY).build())
            // „Gelesen“ (auch im Auto per Sprache): markiert den Chat am Server als gelesen und nimmt die Meldung weg
            val readIntent = Intent(ctx, MarkReadReceiver::class.java).putExtra("chat", chat).putExtra("from", from)
            val readPi = PendingIntent.getBroadcast(ctx, ("read-$chat").hashCode(), readIntent, PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE)
            b.addAction(NotificationCompat.Action.Builder(IconCompat.createWithResource(ctx, android.R.drawable.ic_menu_view), "Gelesen", readPi)
                .setShowsUserInterface(false).setSemanticAction(NotificationCompat.Action.SEMANTIC_ACTION_MARK_AS_READ).build())
        }
        if (d["quiet"] == "1" || upd) b.setOnlyAlertOnce(true).setSilent(true)
        val n = b.setCategory(NotificationCompat.CATEGORY_MESSAGE).setPriority(NotificationCompat.PRIORITY_HIGH)
            .setNumber(d["unread"]?.toIntOrNull() ?: 0)
            .setAutoCancel(true).setContentIntent(pi).build()
        try { NotificationManagerCompat.from(ctx).notify("chat-$chat", 1, n) } catch (e: SecurityException) { /* Erlaubnis entzogen */ }
    }
}

/** Nimmt die Meldungen von Google an – auch wenn die App zu ist. */
class PushService : FirebaseMessagingService() {
    override fun onMessageReceived(m: RemoteMessage) {
        if (m.data["type"] == "dismiss") return Push.dismiss(this, m.data["chat"].orEmpty())   // anderswo gelesen
        if (!Push.enabled(this)) return
        if (Push.visible && m.data["test"] != "1") return   // App offen: die Seite zeigt den Hinweis selbst
        Push.show(this, m.data)
    }
    // Neues Token: die Seite meldet es beim nächsten Start der App am Server an (dort liegt die Anmeldung).
    override fun onNewToken(token: String) { }
}

/** Läuft beim Start des App-Prozesses noch vor allem anderen: richtet Firebase mit den gemerkten Daten ein. */
class PushInit : ContentProvider() {
    override fun onCreate(): Boolean { context?.let { Push.init(it) }; return true }
    override fun query(u: Uri, p: Array<String>?, s: String?, a: Array<String>?, o: String?): Cursor? = null
    override fun getType(u: Uri): String? = null
    override fun insert(u: Uri, v: ContentValues?): Uri? = null
    override fun delete(u: Uri, s: String?, a: Array<String>?): Int = 0
    override fun update(u: Uri, v: ContentValues?, s: String?, a: Array<String>?): Int = 0
}

/** Das, was die Chats-Seite von der App nutzen darf (window.IDAChatsNative). Nur auf den eigenen Adressen. */
class Bridge(private val act: MainActivity, private val web: WebView) {
    private fun own(): Boolean {
        val h = Uri.parse(web.url ?: "").host ?: return false
        return h == "@OWN_DOMAIN@" || h.endsWith(".@OWN_DOMAIN@")
    }
    private fun event(name: String, detail: JSONObject) =
        web.evaluateJavascript("window.dispatchEvent(new CustomEvent(${JSONObject.quote(name)},{detail:$detail}))", null)

    @JavascriptInterface fun pushState(): String = if (!Push.allowed(act) && Push.enabled(act)) "denied" else if (Push.enabled(act)) "on" else "off"

    @JavascriptInterface fun pushSetup(cfg: String) = act.runOnUiThread {
        if (!own()) return@runOnUiThread
        Uri.parse(web.url ?: "").let { u -> if (u.scheme == "https" && u.host != null) Push.origin(act, "https://${u.host}") }
        Push.setup(act, cfg) { token, error ->
            act.runOnUiThread { event("ida-fcm", JSONObject().put("token", token ?: JSONObject.NULL).put("error", error ?: JSONObject.NULL)) }
        }
    }

    @JavascriptInterface fun pushOff() = act.runOnUiThread { if (own()) Push.off(act) }

    @JavascriptInterface fun dismiss(chat: String) = act.runOnUiThread { if (own()) Push.dismiss(act, chat) }

    @JavascriptInterface fun setPrivacy(json: String) = act.runOnUiThread { if (own()) Push.setPrivacy(act, json) }

    @JavascriptInterface fun pendingChat(): String { val p = Push.pending.orEmpty(); Push.pending = null; return p }

    // --- Letzte Fotos und Videos fürs Plus-Menü (Media.kt). Die Seite ruft das von einem anderen Thread: Die Adressprüfung läuft deshalb auf
    // dem UI-Thread (WebView.getUrl darf nur dort aufgerufen werden); Fehler kommen nie bis zur Seite durch, sondern als leere Antwort. ---
    private fun ownSync(): Boolean {
        if (Looper.myLooper() == Looper.getMainLooper()) return own()
        val ok = java.util.concurrent.atomic.AtomicBoolean(false)
        val done = java.util.concurrent.CountDownLatch(1)
        act.runOnUiThread { try { ok.set(own()) } finally { done.countDown() } }
        return done.await(2, java.util.concurrent.TimeUnit.SECONDS) && ok.get()
    }

    private fun media(empty: String, run: () -> String): String =
        try { if (ownSync() && Media.allowed(act)) run() else empty } catch (e: Throwable) { empty }

    @JavascriptInterface fun mediaState(): String = if (try { ownSync() && Media.allowed(act) } catch (e: Throwable) { false }) "yes" else "no"

    @JavascriptInterface fun mediaAsk() = act.runOnUiThread { if (own()) Media.ask(act) }

    @JavascriptInterface fun mediaList(limit: Int): String = media("[]") { Media.list(act, limit.coerceIn(1, 120)) }

    @JavascriptInterface fun mediaThumb(id: String, video: Boolean): String = media("") { Media.thumb(act, id.toLong(), video) }

    @JavascriptInterface fun mediaInfo(id: String, video: Boolean): String = media("{}") { Media.info(act, id.toLong(), video) }

    @JavascriptInterface fun mediaChunk(id: String, video: Boolean, off: Int, len: Int): String = media("") { Media.chunk(act, id.toLong(), video, off, len) }

    // --- Anrufen aus dem Chat-Kopf (Calls.kt): läuft auf dem UI-Thread (Rechte erfragen, Activity starten), Antwort als kurzer Text ---
    private fun ui(empty: String, run: () -> String): String {
        val out = java.util.concurrent.atomic.AtomicReference(empty)
        val done = java.util.concurrent.CountDownLatch(1)
        act.runOnUiThread { try { if (own()) out.set(run()) } catch (e: Throwable) { } finally { done.countDown() } }
        return if (done.await(3, java.util.concurrent.TimeUnit.SECONDS)) out.get() else empty
    }

    @JavascriptInterface fun callPhone(number: String): String = ui("error") { Calls.phone(act, number) }

    @JavascriptInterface fun callWhatsApp(number: String): String = ui("error") { Calls.whatsapp(act, number) }

    @JavascriptInterface fun contactsState(): String = if (try { Calls.contactsAllowed(act) } catch (e: Throwable) { false }) "yes" else "no"

    // --- Teilen an IDA Chats (Share.kt): die Seite holt, was geteilt wurde, lässt einen Chat wählen und lädt die Dateien stückweise ---
    @JavascriptInterface fun shareInfo(): String = try { if (ownSync()) Share.info(act) else "{}" } catch (e: Throwable) { "{}" }

    @JavascriptInterface fun shareChunk(i: Int, off: Double, len: Int): String = try { if (ownSync()) Share.chunk(act, i, off.toLong(), len) else "" } catch (e: Throwable) { "" }

    @JavascriptInterface fun shareClear() = Share.clear()

    fun shared() = act.runOnUiThread { event("ida-share", JSONObject()) }

    fun open(chat: String) = act.runOnUiThread { event("ida-open", JSONObject().put("chat", chat)) }
}
