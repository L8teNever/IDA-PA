package @PKG@

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.provider.OpenableColumns
import android.util.Base64
import android.widget.Toast
import androidx.core.app.NotificationManagerCompat
import androidx.core.app.RemoteInput
import android.webkit.CookieManager
import org.json.JSONArray
import org.json.JSONObject
import java.net.HttpURLConnection
import java.net.URL

/**
 * Teilen an IDA Chats: Fotos, Videos, Dateien oder ein Link aus einer anderen App („Teilen“ → IDA Chats).
 * Die Activity nimmt das Intent an ([take]); die Seite fragt per Brücke nach ([info]), lässt einen Chat wählen und holt die Dateien
 * stückweise ([chunk]) – wie bei den Fotos im Plus-Menü. Gelesen werden nur die Adressen, die die andere App geteilt hat.
 */
object Share {
    @Volatile private var text = ""
    @Volatile private var uris: List<Uri> = emptyList()
    @Volatile private var fresh = false   // neu geteilt und von der Seite noch nicht abgeholt

    @Suppress("DEPRECATION")
    fun take(i: Intent?): Boolean {
        if (i == null || (i.action != Intent.ACTION_SEND && i.action != Intent.ACTION_SEND_MULTIPLE)) return false
        val t = listOfNotNull(i.getStringExtra(Intent.EXTRA_SUBJECT)?.takeIf { s -> i.getStringExtra(Intent.EXTRA_TEXT)?.contains(s) != true },
            i.getCharSequenceExtra(Intent.EXTRA_TEXT)?.toString()).joinToString("\n").trim()
        val u = if (i.action == Intent.ACTION_SEND_MULTIPLE) i.getParcelableArrayListExtra<Uri>(Intent.EXTRA_STREAM).orEmpty()
                else listOfNotNull(i.getParcelableExtra<Uri>(Intent.EXTRA_STREAM))
        if (t.isEmpty() && u.isEmpty()) return false
        text = t; uris = u.take(10); fresh = true
        i.action = Intent.ACTION_MAIN   // nach einer Drehung o. Ä. nicht noch einmal teilen
        return true
    }

    /** {text, files:[{name, mime, size}]} – nur einmal pro Teilen, danach {} */
    fun info(c: Context): String {
        if (!fresh) return "{}"
        fresh = false
        val files = JSONArray()
        for (u in uris) {
            var name = u.lastPathSegment ?: "datei"
            var size = -1L
            try {
                c.contentResolver.query(u, arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE), null, null, null)?.use { cur ->
                    if (cur.moveToFirst()) {
                        cur.getString(0)?.let { name = it }
                        if (!cur.isNull(1)) size = cur.getLong(1)
                    }
                }
            } catch (e: Exception) { }
            files.put(JSONObject().put("name", name).put("mime", c.contentResolver.getType(u) ?: "").put("size", size))
        }
        return JSONObject().put("text", text).put("files", files).toString()
    }

    /** Stück einer geteilten Datei als Base64 ("" = Ende oder Fehler) */
    fun chunk(c: Context, i: Int, off: Long, len: Int): String {
        val u = uris.getOrNull(i) ?: return ""
        return try {
            c.contentResolver.openInputStream(u)?.use { s ->
                var skip = off
                while (skip > 0) { val n = s.skip(skip); if (n <= 0) break; skip -= n }
                val buf = ByteArray(len.coerceIn(1, 4 shl 20))
                var got = 0
                while (got < buf.size) { val n = s.read(buf, got, buf.size - got); if (n < 0) break; got += n }
                if (got == 0) "" else Base64.encodeToString(buf, 0, got, Base64.NO_WRAP)
            } ?: ""
        } catch (e: Exception) { "" }
    }

    fun clear() { text = ""; uris = emptyList(); fresh = false }
}

/**
 * „Antworten“ direkt in der Benachrichtigung: schickt den Text über die Chats-Seite ab (POST /api/v1/chats/{chat}/send),
 * angemeldet mit den Cookies der WebView (Cloudflare Access). Danach verschwindet die Meldung; klappt es nicht, steht der Fehler darin.
 */
class ReplyReceiver : BroadcastReceiver() {
    override fun onReceive(ctx: Context, intent: Intent) {
        val text = RemoteInput.getResultsFromIntent(intent)?.getCharSequence(Push.REPLY_KEY)?.toString()?.trim().orEmpty()
        val chat = intent.getStringExtra("chat").orEmpty()
        val from = intent.getStringExtra("from").orEmpty().ifEmpty { chat }
        val title = intent.getStringExtra("title").orEmpty()
        if (text.isEmpty() || from.isEmpty()) return
        val done = goAsync()
        Thread {
            val err = try { post(ctx, from, text) } catch (e: Exception) { e.message ?: "Fehler" }
            android.os.Handler(android.os.Looper.getMainLooper()).post {
                try {
                    if (err == null) {
                        NotificationManagerCompat.from(ctx).cancel("chat-$chat", 1)
                        Toast.makeText(ctx, "Gesendet an $title", Toast.LENGTH_SHORT).show()
                    } else {
                        Push.show(ctx, mapOf("chat" to chat, "from" to from, "title" to title, "body" to "Antwort nicht gesendet ($err): $text", "quiet" to "1"))
                    }
                } finally { done.finish() }
            }
        }.start()
    }

    /** null = gesendet, sonst kurzer Fehlertext */
    private fun post(ctx: Context, chat: String, text: String): String? {
        val url = Push.originOf(ctx) + "/api/v1/chats/" + Uri.encode(chat) + "/send"
        val c = URL(url).openConnection() as HttpURLConnection
        try {
            c.requestMethod = "POST"
            c.connectTimeout = 8000
            c.readTimeout = 20000
            c.instanceFollowRedirects = false   // Umleitung = Anmeldung abgelaufen
            c.doOutput = true
            c.setRequestProperty("Content-Type", "application/json")
            CookieManager.getInstance().getCookie(url)?.let { c.setRequestProperty("Cookie", it) }
            c.outputStream.use { it.write(JSONObject().put("text", text).toString().toByteArray()) }
            val code = c.responseCode
            return when {
                code in 200..299 -> null
                code in 300..399 || code == 401 || code == 403 -> "Anmeldung abgelaufen – App einmal öffnen"
                else -> "HTTP $code"
            }
        } finally {
            c.disconnect()
        }
    }
}

/** „Gelesen“ in der Benachrichtigung (auch Android Auto): POST /api/v1/chats/{chat}/read, dann verschwindet die Meldung. */
class MarkReadReceiver : BroadcastReceiver() {
    override fun onReceive(ctx: Context, intent: Intent) {
        val chat = intent.getStringExtra("chat").orEmpty()
        val from = intent.getStringExtra("from").orEmpty().ifEmpty { chat }
        if (from.isEmpty()) return
        val done = goAsync()
        Thread {
            try {
                val url = Push.originOf(ctx) + "/api/v1/chats/" + Uri.encode(from) + "/read"
                val c = URL(url).openConnection() as HttpURLConnection
                try {
                    c.requestMethod = "POST"
                    c.connectTimeout = 8000
                    c.readTimeout = 15000
                    c.instanceFollowRedirects = false
                    CookieManager.getInstance().getCookie(url)?.let { c.setRequestProperty("Cookie", it) }
                    if (c.responseCode in 200..299) Push.dismiss(ctx, chat)
                } finally { c.disconnect() }
            } catch (e: Exception) { /* Meldung bleibt stehen */ } finally { done.finish() }
        }.start()
    }
}
