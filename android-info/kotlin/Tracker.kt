package @PKG@

import android.Manifest
import android.annotation.SuppressLint
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.location.Location
import android.os.Build
import android.os.PowerManager
import android.os.SystemClock
import androidx.core.content.ContextCompat
import com.google.android.gms.location.ActivityRecognition
import com.google.android.gms.location.ActivityTransition
import com.google.android.gms.location.ActivityTransitionRequest
import com.google.android.gms.location.ActivityTransitionResult
import com.google.android.gms.location.DetectedActivity
import com.google.android.gms.location.Geofence
import com.google.android.gms.location.GeofencingEvent
import com.google.android.gms.location.GeofencingRequest
import com.google.android.gms.location.LocationRequest
import com.google.android.gms.location.LocationResult
import com.google.android.gms.location.LocationServices
import com.google.android.gms.location.Priority
import com.google.android.gms.tasks.CancellationTokenSource
import com.google.android.gms.tasks.Tasks
import org.json.JSONArray
import org.json.JSONObject
import java.util.concurrent.TimeUnit

/**
 * Wann die App aufwacht – alles von Android/Play-Diensten gesteuert, die App selbst läuft nicht dauernd:
 *  - Aktivitäts-Wechsel (still, gehen, laufen, Fahrrad, Auto) → [ActivityReceiver]
 *  - Positionen nur während der Bewegung (gebündelt, Auto/Fahrrad genauer als zu Fuß) → [LocReceiver]
 *  - Bereiche als Android-Zonen + eine Zone „hier“ um den Ort, an dem das Handy zuletzt still lag → [GeoReceiver]
 * Ob ein Bereich wirklich betreten/verlassen wurde, rechnet der Server aus den Positionen; die Zonen wecken nur das Handy.
 */
object Tracker {
    private const val HERE = "__hier"

    fun has(ctx: Context, perm: String) = ContextCompat.checkSelfPermission(ctx, perm) == PackageManager.PERMISSION_GRANTED
    fun fine(ctx: Context) = has(ctx, Manifest.permission.ACCESS_FINE_LOCATION) || has(ctx, Manifest.permission.ACCESS_COARSE_LOCATION)
    fun background(ctx: Context) = Build.VERSION.SDK_INT < 29 || has(ctx, Manifest.permission.ACCESS_BACKGROUND_LOCATION)
    fun activityAllowed(ctx: Context) = Build.VERSION.SDK_INT < 29 || has(ctx, Manifest.permission.ACTIVITY_RECOGNITION)
    fun batteryFree(ctx: Context) = (ctx.getSystemService(Context.POWER_SERVICE) as PowerManager).isIgnoringBatteryOptimizations(ctx.packageName)

    fun perms(ctx: Context): JSONObject = JSONObject()
        .put("location", fine(ctx)).put("precise", has(ctx, Manifest.permission.ACCESS_FINE_LOCATION))
        .put("background", background(ctx)).put("activity", activityAllowed(ctx)).put("battery_free", batteryFree(ctx))

    fun activity(ctx: Context): String? = Info.prefs(ctx).getString("activity", null)

    private fun pi(ctx: Context, cls: Class<*>, code: Int): PendingIntent {
        // FLAG_MUTABLE: die Play-Dienste legen ihre Ergebnisse in diesen Intent
        val flags = PendingIntent.FLAG_UPDATE_CURRENT or (if (Build.VERSION.SDK_INT >= 31) PendingIntent.FLAG_MUTABLE else 0)
        return PendingIntent.getBroadcast(ctx, code, Intent(ctx, cls), flags)
    }
    fun geoPi(ctx: Context) = pi(ctx, GeoReceiver::class.java, 1)
    private fun actPi(ctx: Context) = pi(ctx, ActivityReceiver::class.java, 2)
    private fun locPi(ctx: Context) = pi(ctx, LocReceiver::class.java, 3)

    /** Alles anmelden (nach dem Koppeln, Neustart, Update, neuen Rechten). Doppelt anmelden schadet nicht. */
    @SuppressLint("MissingPermission")
    fun setup(ctx: Context) {
        val c = ctx.applicationContext
        if (!Info.paired(c)) return
        Info.prefs(c).edit().putLong("setup_at", System.currentTimeMillis()).apply()
        if (activityAllowed(c)) {
            val types = listOf(DetectedActivity.STILL, DetectedActivity.WALKING, DetectedActivity.RUNNING, DetectedActivity.ON_BICYCLE, DetectedActivity.IN_VEHICLE)
            val list = types.map { ActivityTransition.Builder().setActivityType(it).setActivityTransition(ActivityTransition.ACTIVITY_TRANSITION_ENTER).build() }
            try {
                ActivityRecognition.getClient(c).requestActivityTransitionUpdates(ActivityTransitionRequest(list), actPi(c))
                    .addOnFailureListener { Info.log(c, "Aktivität nicht verfügbar: ${it.message}") }
            } catch (e: SecurityException) { Info.log(c, "Aktivität: Recht fehlt") }
        }
        Zones.register(c)
        val a = activity(c)
        if (a != null && a != "STILL") moving(c, a)
    }

    fun stop(ctx: Context) {
        val c = ctx.applicationContext
        try { ActivityRecognition.getClient(c).removeActivityTransitionUpdates(actPi(c)) } catch (e: Exception) { }
        try { LocationServices.getFusedLocationProviderClient(c).removeLocationUpdates(locPi(c)) } catch (e: Exception) { }
        try { LocationServices.getGeofencingClient(c).removeGeofences(geoPi(c)) } catch (e: Exception) { }
    }

    /** In Bewegung: Positionen gebündelt anfordern. Auto/Fahrrad: GPS, alle 60 s/100 m. Zu Fuß: WLAN/Funk, alle 2 min/50 m. */
    @SuppressLint("MissingPermission")
    fun moving(ctx: Context, act: String) {
        if (!fine(ctx) || !background(ctx)) return
        val vehicle = act == "IN_VEHICLE" || act == "ON_BICYCLE"
        val req = LocationRequest.Builder(if (vehicle) Priority.PRIORITY_HIGH_ACCURACY else Priority.PRIORITY_BALANCED_POWER_ACCURACY, if (vehicle) 60_000L else 120_000L)
            .setMinUpdateDistanceMeters(if (vehicle) 100f else 50f)
            .setMaxUpdateDelayMillis(5 * 60_000L)   // Android bündelt: weckt die App höchstens alle 5 Minuten
            .build()
        try { LocationServices.getFusedLocationProviderClient(ctx).requestLocationUpdates(req, locPi(ctx)) } catch (e: SecurityException) { }
    }

    /** Still: keine Positionen mehr, eine letzte holen und die Zone „hier“ um den Ort legen (Verlassen weckt das Handy). */
    fun still(ctx: Context) {
        try { LocationServices.getFusedLocationProviderClient(ctx).removeLocationUpdates(locPi(ctx)) } catch (e: Exception) { }
        val l = current(ctx, Priority.PRIORITY_BALANCED_POWER_ACCURACY, 8) ?: return
        Info.queuePoint(ctx, l, "still")
        Info.prefs(ctx).edit().putString("here", JSONObject().put("lat", l.latitude).put("lon", l.longitude).toString()).apply()
        Zones.register(ctx)
    }

    /** Aktuelle Position (blockiert, nie auf dem Haupt-Thread). Fällt auf die letzte bekannte zurück. */
    @SuppressLint("MissingPermission")
    fun current(ctx: Context, priority: Int, timeoutSec: Long): Location? {
        if (!fine(ctx)) return null
        val f = LocationServices.getFusedLocationProviderClient(ctx)
        val now: Location? = try {
            Tasks.await(f.getCurrentLocation(priority, CancellationTokenSource().token), timeoutSec, TimeUnit.SECONDS)
        } catch (e: Exception) { null }
        return now ?: last(ctx)
    }

    @SuppressLint("MissingPermission")
    fun last(ctx: Context): Location? = if (!fine(ctx)) null else try {
        Tasks.await(LocationServices.getFusedLocationProviderClient(ctx).lastLocation, 3, TimeUnit.SECONDS)
    } catch (e: Exception) { null }

    fun hereId() = HERE
}

/** Bereiche vom Server → Android-Zonen (höchstens 100, nur Kreise: Flächen bekommen einen umschließenden Kreis). */
object Zones {
    fun sync(ctx: Context) {
        val a = Info.http(ctx, "GET", "/device/zones")
        val b = a.body ?: return
        if (!a.ok) return
        Info.prefs(ctx).edit().putString("zones", b.optJSONArray("zones")?.toString() ?: "[]").putLong("zones_version", b.optLong("version", 0L)).apply()
        Info.log(ctx, "Bereiche geladen: ${b.optJSONArray("zones")?.length() ?: 0}")
        Tracker.setup(ctx)
    }

    /** Mitte und Radius eines Bereichs in Metern. */
    fun circle(z: JSONObject): Triple<Double, Double, Float> {
        val pts = z.optJSONArray("points")
        if (z.optString("kind") == "polygon" && pts != null && pts.length() >= 3) {
            var la = 0.0; var lo = 0.0
            for (i in 0 until pts.length()) { la += pts.getJSONArray(i).getDouble(0); lo += pts.getJSONArray(i).getDouble(1) }
            la /= pts.length(); lo /= pts.length()
            var r = 0f
            val d = FloatArray(1)
            for (i in 0 until pts.length()) {
                Location.distanceBetween(la, lo, pts.getJSONArray(i).getDouble(0), pts.getJSONArray(i).getDouble(1), d)
                r = maxOf(r, d[0])
            }
            return Triple(la, lo, r + 30f)
        }
        return Triple(z.optDouble("lat"), z.optDouble("lon"), z.optDouble("radius", 100.0).toFloat())
    }

    @SuppressLint("MissingPermission")
    fun register(ctx: Context) {
        if (!Tracker.fine(ctx) || !Tracker.background(ctx)) return
        val list = ArrayList<Geofence>()
        val zs = try { JSONArray(Info.prefs(ctx).getString("zones", "[]")) } catch (e: Exception) { JSONArray() }
        for (i in 0 until minOf(zs.length(), 99)) {
            val z = zs.optJSONObject(i) ?: continue
            val (la, lo, r) = circle(z)
            if (la.isNaN() || lo.isNaN()) continue
            list.add(fence(z.optString("id", "z$i"), la, lo, maxOf(r, 80f)))
        }
        Info.prefs(ctx).getString("here", null)?.let {
            try { val h = JSONObject(it); list.add(fence(Tracker.hereId(), h.getDouble("lat"), h.getDouble("lon"), 250f, exitOnly = true)) } catch (e: Exception) { }
        }
        val g = LocationServices.getGeofencingClient(ctx)
        g.removeGeofences(Tracker.geoPi(ctx)).addOnCompleteListener {
            if (list.isEmpty()) return@addOnCompleteListener
            val req = GeofencingRequest.Builder().setInitialTrigger(0).addGeofences(list).build()
            try {
                g.addGeofences(req, Tracker.geoPi(ctx)).addOnFailureListener { e -> Info.log(ctx, "Zonen nicht angemeldet: ${e.message}") }
            } catch (e: SecurityException) { }
        }
    }

    private fun fence(id: String, lat: Double, lon: Double, r: Float, exitOnly: Boolean = false): Geofence = Geofence.Builder()
        .setRequestId(id)
        .setCircularRegion(lat, lon, r)
        .setExpirationDuration(Geofence.NEVER_EXPIRE)
        .setTransitionTypes(if (exitOnly) Geofence.GEOFENCE_TRANSITION_EXIT else Geofence.GEOFENCE_TRANSITION_ENTER or Geofence.GEOFENCE_TRANSITION_EXIT)
        .setNotificationResponsiveness(60_000)
        .build()
}

private fun actName(type: Int) = when (type) {
    DetectedActivity.IN_VEHICLE -> "IN_VEHICLE"
    DetectedActivity.ON_BICYCLE -> "ON_BICYCLE"
    DetectedActivity.RUNNING -> "RUNNING"
    DetectedActivity.WALKING, DetectedActivity.ON_FOOT -> "WALKING"
    DetectedActivity.STILL -> "STILL"
    else -> "UNKNOWN"
}

/** Kurz im Hintergrund weiterarbeiten (Receiver dürfen nicht lange blockieren). */
private fun BroadcastReceiver.later(ctx: Context, work: (Context) -> Unit) {
    val r = goAsync()
    val c = ctx.applicationContext
    Info.io.execute { try { work(c) } catch (e: Exception) { Info.log(c, "Fehler: ${e.message}") } finally { r.finish() } }
}

class ActivityReceiver : BroadcastReceiver() {
    override fun onReceive(ctx: Context, intent: Intent) {
        if (!ActivityTransitionResult.hasResult(intent)) return
        val ev = ActivityTransitionResult.extractResult(intent)?.transitionEvents?.lastOrNull() ?: return
        val act = actName(ev.activityType)
        if (act == "UNKNOWN" || act == Tracker.activity(ctx)) return
        // Android meldet den Wechsel oft erst Minuten später – zählen soll der Zeitpunkt, an dem er passiert ist
        val ago = ((SystemClock.elapsedRealtimeNanos() - ev.elapsedRealTimeNanos) / 1_000_000L).coerceIn(0L, 30 * 60_000L)
        val at = System.currentTimeMillis() - ago
        later(ctx) { c ->
            Info.prefs(c).edit().putString("activity", act).remove("guess_until").apply()
            Info.queueState(c, "activity", act, at)
            if (act == "STILL") Tracker.still(c) else {
                Tracker.last(c)?.let { Info.queuePoint(c, it, "activity") }
                Tracker.moving(c, act)
            }
            Info.flush(c, 0)   // Wechsel sofort melden (Auslöser für Routinen)
        }
    }
}

class LocReceiver : BroadcastReceiver() {
    override fun onReceive(ctx: Context, intent: Intent) {
        if (!LocationResult.hasResult(intent)) return
        val locs = LocationResult.extractResult(intent)?.locations ?: return
        later(ctx) { c ->
            for (l in locs) Info.queuePoint(c, l, "move")
            // Nur „hier“ verlassen, aber die Aktivität meldet keine Bewegung (z. B. GPS-Sprung): nach 15 Minuten wieder still
            val guess = Info.prefs(c).getLong("guess_until", 0L)
            if (guess > 0 && System.currentTimeMillis() > guess && Tracker.activity(c).let { it == null || it == "STILL" }) {
                Info.prefs(c).edit().remove("guess_until").apply()
                Tracker.still(c)
            }
            Info.flush(c, 4 * 60L)   // gebündelt: höchstens alle paar Minuten senden
        }
    }
}

class GeoReceiver : BroadcastReceiver() {
    override fun onReceive(ctx: Context, intent: Intent) {
        val ev = GeofencingEvent.fromIntent(intent) ?: return
        if (ev.hasError()) return
        val loc = ev.triggeringLocation
        val leftHere = ev.triggeringGeofences?.any { it.requestId == Tracker.hereId() } == true
        later(ctx) { c ->
            val l = loc ?: Tracker.current(c, Priority.PRIORITY_BALANCED_POWER_ACCURACY, 8)
            if (l != null) Info.queuePoint(c, l, "zone")
            if (leftHere) {
                Info.prefs(c).edit().remove("here").apply()
                // losgegangen/-gefahren, bevor die Aktivität es gemerkt hat: schon mal Positionen sammeln
                if (Tracker.activity(c).let { it == null || it == "STILL" }) {
                    Info.prefs(c).edit().putLong("guess_until", System.currentTimeMillis() + 15 * 60_000L).apply()
                    Tracker.moving(c, "WALKING")
                }
                Zones.register(c)
            }
            Info.flush(c, 0)
        }
    }
}

/** Nach Neustart oder App-Update meldet Android alle Zonen und Anfragen ab – hier wieder an. */
class BootReceiver : BroadcastReceiver() {
    override fun onReceive(ctx: Context, intent: Intent) {
        later(ctx) { c ->
            Push.init(c)
            Tracker.setup(c)
            Info.heartbeat(c)
            Info.flush(c, 60)
        }
    }
}
