package @PKG@

import android.Manifest
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.provider.ContactsContract
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat

/**
 * Anrufen aus dem Chat-Kopf (Bridge.callPhone / Bridge.callWhatsApp).
 * Telefon: mit Recht CALL_PHONE ruft das Handy gleich an, sonst öffnet sich die Telefon-App mit der Nummer.
 * WhatsApp: Einen öffentlichen Link für „anrufen“ gibt es nicht. WhatsApp legt aber zu jedem Kontakt, der WhatsApp hat, eine Zeile
 * „Sprachanruf“ in den Kontakten an – die öffnen wir. Dafür braucht es das Recht, Kontakte zu lesen, und die Nummer muss in den Kontakten stehen.
 */
object Calls {
    private const val ASK_CALL = 73
    private const val ASK_CONTACTS = 74
    private const val WA_VOICE = "vnd.android.cursor.item/vnd.com.whatsapp.voip.call"

    private fun has(c: Context, p: String) = ContextCompat.checkSelfPermission(c, p) == PackageManager.PERMISSION_GRANTED

    private fun digits(s: String) = s.filter { it.isDigit() }

    /** "call" = ruft an, "dial" = Telefon-App mit der Nummer (Recht wird dabei einmal erfragt) */
    fun phone(act: MainActivity, number: String): String {
        val n = number.filter { it.isDigit() || it == '+' }
        if (digits(n).length < 5) return "bad"
        val uri = Uri.parse("tel:$n")
        if (has(act, Manifest.permission.CALL_PHONE)) {
            act.startActivity(Intent(Intent.ACTION_CALL, uri).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
            return "call"
        }
        ActivityCompat.requestPermissions(act, arrayOf(Manifest.permission.CALL_PHONE), ASK_CALL)   // fürs nächste Mal
        act.startActivity(Intent(Intent.ACTION_DIAL, uri).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
        return "dial"
    }

    fun contactsAllowed(c: Context) = has(c, Manifest.permission.READ_CONTACTS)

    fun askContacts(act: MainActivity) = ActivityCompat.requestPermissions(act, arrayOf(Manifest.permission.READ_CONTACTS), ASK_CONTACTS)

    /** "ok" = WhatsApp ruft an, "ask" = erst Kontakte erlauben, "nocontact" = Nummer nicht in den Kontakten (oder ohne WhatsApp), "nowa" = WhatsApp fehlt */
    fun whatsapp(act: MainActivity, number: String): String {
        val want = digits(number)
        if (want.length < 5) return "bad"
        if (!contactsAllowed(act)) { askContacts(act); return "ask" }
        val tail = want.takeLast(9)   // Ländervorwahl/0 vorne ist mal da, mal nicht: die letzten 9 Ziffern reichen zum Vergleich
        var id: Long? = null
        act.contentResolver.query(
            ContactsContract.Data.CONTENT_URI,
            arrayOf(ContactsContract.Data._ID, ContactsContract.Data.DATA1, ContactsContract.Data.DATA3),
            "${ContactsContract.Data.MIMETYPE} = ?", arrayOf(WA_VOICE), null
        )?.use { c ->
            while (c.moveToNext()) {
                val a = digits(c.getString(1) ?: "").ifEmpty { digits(c.getString(2) ?: "") }
                if (a.endsWith(tail)) { id = c.getLong(0); break }
            }
        }
        val row = id ?: return "nocontact"
        val i = Intent(Intent.ACTION_VIEW).setDataAndType(Uri.parse("content://com.android.contacts/data/$row"), WA_VOICE)
            .setPackage("com.whatsapp").addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        return try { act.startActivity(i); "ok" } catch (e: Exception) { "nowa" }
    }
}
