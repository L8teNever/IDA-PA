#!/usr/bin/env python3
"""Passt das von „tauri android init“ erzeugte Android-Projekt an (src-tauri/gen/android liegt nicht im Repo):
Rechte, Firebase Messaging (ohne google-services.json – die Daten kommen zur Laufzeit vom Server) und die Brücke zur Chats-Seite."""
import json
import pathlib
import re
import shutil
import sys

APP = pathlib.Path("src-tauri/gen/android/app")
PKG = json.loads(pathlib.Path("src-tauri/tauri.conf.json").read_text())["identifier"]   # von configure.py eingesetzt
SRC = APP / "src/main/java" / PKG.replace(".", "/")


def fail(msg):
    sys.exit(f"patch-android: {msg}")


# ---- Manifest: Rechte, Dienst für FCM, Start-Einrichtung ----
mf = APP / "src/main/AndroidManifest.xml"
m = mf.read_text()
# CALL_PHONE: Telefon-Anruf direkt (sonst nur die Telefon-App mit Nummer); READ_CONTACTS: WhatsApp-Anruf über den Kontakt-Eintrag „Sprachanruf“
# (Calls.kt). Ohne Eintrag hier fragt Android nie nach – der WhatsApp-Anruf blieb dann ohne jede Reaktion.
for perm in ("RECORD_AUDIO", "MODIFY_AUDIO_SETTINGS", "CAMERA", "POST_NOTIFICATIONS", "READ_MEDIA_IMAGES", "READ_MEDIA_VIDEO", "READ_MEDIA_VISUAL_USER_SELECTED",
             "CALL_PHONE", "READ_CONTACTS"):
    if f'android.permission.{perm}"' not in m:
        m = m.replace("<application", f'<uses-permission android:name="android.permission.{perm}" />\n    <application', 1)
if "READ_EXTERNAL_STORAGE" not in m:   # Fotos für das Plus-Menü: ab Android 13 gelten die READ_MEDIA_*-Rechte, davor dieses
    m = m.replace("<application", '<uses-permission android:name="android.permission.READ_EXTERNAL_STORAGE" android:maxSdkVersion="32" />\n    <application', 1)
if "<queries>" not in m:   # Android 11+: WhatsApp muss für die App sichtbar sein (Anruf über Calls.kt, Links „In App öffnen“)
    m = m.replace("<application", '''<queries>
        <package android:name="com.whatsapp" />
        <package android:name="com.whatsapp.w4b" />
    </queries>
    <application''', 1)
if "PushService" not in m:
    if "</application>" not in m:
        fail("kein </application> im Manifest")
    m = m.replace("</application>", f'''    <service android:name="{PKG}.PushService" android:exported="false">
            <intent-filter><action android:name="com.google.firebase.MESSAGING_EVENT" /></intent-filter>
        </service>
        <provider android:name="{PKG}.PushInit" android:authorities="${{applicationId}}.pushinit" android:exported="false" android:initOrder="50" />
    </application>''', 1)
if "ReplyReceiver" not in m:   # „Antworten“ in der Benachrichtigung (Share.kt)
    m = m.replace("</application>", f'    <receiver android:name="{PKG}.ReplyReceiver" android:exported="false" />\n    </application>', 1)
if "MarkReadReceiver" not in m:   # „Gelesen“ in der Benachrichtigung (Share.kt)
    m = m.replace("</application>", f'    <receiver android:name="{PKG}.MarkReadReceiver" android:exported="false" />\n    </application>', 1)
if "com.google.android.gms.car.application" not in m:   # Android Auto: Meldungen vorlesen, per Sprache antworten (docs/CHATS-ANDROID-AUTO.md)
    m = m.replace("</application>", '    <meta-data android:name="com.google.android.gms.car.application" android:resource="@xml/automotive_app_desc" />\n    </application>', 1)
    (APP / "src/main/res/xml").mkdir(parents=True, exist_ok=True)
    (APP / "src/main/res/xml/automotive_app_desc.xml").write_text('<?xml version="1.0" encoding="utf-8"?>\n<automotiveApp>\n    <uses name="notification" />\n</automotiveApp>\n')
if "android.intent.action.SEND" not in m:   # „Teilen“ → IDA Chats (Share.kt): Text/Links, Fotos, Videos, Dateien
    if "</activity>" not in m:
        fail("kein </activity> im Manifest")
    m = m.replace("</activity>", '''    <intent-filter>
                <action android:name="android.intent.action.SEND" />
                <category android:name="android.intent.category.DEFAULT" />
                <data android:mimeType="text/*" />
                <data android:mimeType="image/*" />
                <data android:mimeType="video/*" />
                <data android:mimeType="audio/*" />
                <data android:mimeType="application/*" />
            </intent-filter>
            <intent-filter>
                <action android:name="android.intent.action.SEND_MULTIPLE" />
                <category android:name="android.intent.category.DEFAULT" />
                <data android:mimeType="image/*" />
                <data android:mimeType="video/*" />
                <data android:mimeType="*/*" />
            </intent-filter>
        </activity>''', 1)
mf.write_text(m)

# ---- Gradle: Firebase Messaging ----
g = APP / "build.gradle.kts"
t = g.read_text()
if "firebase-messaging" not in t:
    if not re.search(r"^dependencies\s*\{", t, re.M):
        fail("kein dependencies-Block in app/build.gradle.kts")
    t = re.sub(r"^dependencies\s*\{", 'dependencies {\n    implementation(platform("com.google.firebase:firebase-bom:33.7.0"))\n    implementation("com.google.firebase:firebase-messaging")', t, count=1, flags=re.M)
    g.write_text(t)
pg = APP / "proguard-rules.pro"
keep = f"-keep class {PKG}.Push** {{ *; }}\n-keep class {PKG}.Bridge {{ *; }}\n"
if pg.exists() and keep not in pg.read_text():
    pg.write_text(pg.read_text() + "\n" + keep)

# ---- App-Symbol: „tauri icon“ nimmt das ganze Bild als Vordergrund, der Launcher schneidet es dann an (nur die Mitte ist sichtbar).
# Deshalb eigene Vordergründe mit Rand (android/icons, aus frontend/chats/icons/maskable-512.png auf 85 % verkleinert). ----
RES = APP / "src/main/res"
icons = sorted(pathlib.Path("icons").glob("mipmap-*/ic_launcher_foreground.png"))
if len(icons) != 5:
    fail("android/icons unvollständig")
for src in icons:
    (RES / src.parent.name).mkdir(parents=True, exist_ok=True)
    shutil.copy(src, RES / src.parent.name / src.name)
(RES / "values").mkdir(parents=True, exist_ok=True)
(RES / "values/ida_icon.xml").write_text('<?xml version="1.0" encoding="utf-8"?>\n<resources>\n    <color name="ida_icon_bg">#153321</color>\n</resources>\n')
adaptive = ('<?xml version="1.0" encoding="utf-8"?>\n<adaptive-icon xmlns:android="http://schemas.android.com/apk/res/android">\n'
            '    <background android:drawable="@color/ida_icon_bg" />\n    <foreground android:drawable="@mipmap/ic_launcher_foreground" />\n</adaptive-icon>\n')
(RES / "mipmap-anydpi-v26").mkdir(parents=True, exist_ok=True)
(RES / "mipmap-anydpi-v26/ic_launcher.xml").write_text(adaptive)
if (RES / "mipmap-hdpi/ic_launcher_round.png").exists() or (RES / "mipmap-anydpi-v26/ic_launcher_round.xml").exists():
    (RES / "mipmap-anydpi-v26/ic_launcher_round.xml").write_text(adaptive)

# ---- Kotlin: Push/Brücke dazulegen, MainActivity erweitern ----
if not SRC.is_dir():
    fail(f"{SRC} fehlt – anderer Paketname?")
shutil.copy("kotlin/Push.kt", SRC / "Push.kt")
shutil.copy("kotlin/Links.kt", SRC / "Links.kt")
shutil.copy("kotlin/Media.kt", SRC / "Media.kt")
shutil.copy("kotlin/Calls.kt", SRC / "Calls.kt")
shutil.copy("kotlin/Share.kt", SRC / "Share.kt")

# ---- Links: fremde Seiten nicht in der App laden, sondern in der passenden App/im Browser öffnen (Links.kt) ----
# RustWebViewClient.kt gibt es hier noch nicht: wry erzeugt sie erst beim Rust-Build innerhalb von Gradle (rustBuild…). Deshalb
# ändert ein eigener Gradle-Schritt sie danach und vor dem Kompilieren (idaPatchLinks); ohne Treffer bricht der Build ab.
LINKS_TASK = r'''
// --- IDA Chats: Links nach außen öffnen (scripts/patch-android.py, Links.kt) ---
val idaJavaDir = layout.projectDirectory.dir("src/main/java").asFile   // vorher auslesen: im Schritt kein Project (Konfigurations-Cache)
val idaPatchLinks = tasks.register("idaPatchLinks") {
    mustRunAfter(tasks.matching { it.name.startsWith("rustBuild") })
    val javaDir = idaJavaDir
    doLast {
        val files = javaDir.walkTopDown().filter { it.name == "RustWebViewClient.kt" }.toList()
        if (files.isEmpty()) throw GradleException("RustWebViewClient.kt nicht gefunden (vom Rust-Build erzeugt?)")
        for (f in files) {
            val t = f.readText()
            if (t.contains("Links.external")) continue
            val m = Regex("""\n(\s*)return Rust\.shouldOverride\(""").find(t)
                ?: throw GradleException("shouldOverrideUrlLoading in RustWebViewClient.kt hat sich geändert")
            f.writeText(t.replaceRange(m.range, "\n" + m.groupValues[1] + "if (@PKG@.Links.external(view, request)) return true" + m.value))
        }
    }
}
tasks.matching { it.name.startsWith("compile") && it.name.endsWith("Kotlin") }.configureEach { dependsOn(idaPatchLinks) }
'''
LINKS_TASK = LINKS_TASK.replace("@PKG@", PKG)
t = g.read_text()
if "idaPatchLinks" not in t:
    g.write_text(t.rstrip() + "\n" + LINKS_TASK)
ma = SRC / "MainActivity.kt"
a = ma.read_text()
if "IDAChatsNative" not in a:
    extra = '''
  // --- IDA Chats: Brücke zur Seite und Meldungen (siehe Push.kt) ---
  private var bridge: Bridge? = null

  override fun onWebViewCreate(webView: android.webkit.WebView) {
    super.onWebViewCreate(webView)
    webView.settings.mediaPlaybackRequiresUserGesture = false   // GIFs im Chat laufen stumm von selbst (wie in WhatsApp)
    Push.pending = intent?.getStringExtra("chat")?.takeIf { it.isNotEmpty() }
    Share.take(intent)   // per „Teilen“ gestartet: die Seite fragt beim Start nach (shareInfo)
    bridge = Bridge(this, webView).also { webView.addJavascriptInterface(it, "IDAChatsNative") }
  }

  override fun onNewIntent(intent: android.content.Intent) {
    super.onNewIntent(intent)
    intent.getStringExtra("chat")?.takeIf { it.isNotEmpty() }?.let { bridge?.open(it) }
    if (Share.take(intent)) bridge?.shared()
  }

  override fun onResume() { super.onResume(); Push.visible = true }
  override fun onPause() { super.onPause(); Push.visible = false }
'''
    if re.search(r"class MainActivity[^{\n]*\{", a):
        i = a.rstrip().rfind("}")
        a = a[:i] + extra + "}\n"
    else:
        a = re.sub(r"(class MainActivity[^\n]*)", lambda x: x.group(1) + " {" + extra + "}", a, count=1)
    ma.write_text(a)

print(m)
print(a)
print(re.search(r"dependencies\s*\{.*", t, re.S).group(0)[:600])
