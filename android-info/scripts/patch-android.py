#!/usr/bin/env python3
"""Passt das von „tauri android init“ erzeugte Projekt an (src-tauri/gen/android liegt nicht im Repo):
Rechte, Empfänger für Bereiche/Aktivität/Positionen/Neustart, Firebase Messaging (ohne google-services.json), Play-Dienste
für Standort, WorkManager, Deep-Link idainfo://pair und die Brücke zur Bedienseite. Siehe docs/INFO.md → „Handy-App“."""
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


if "@" in PKG:
    fail("Paketname fehlt – erst scripts/configure.py laufen lassen")

# ---- Manifest ----
mf = APP / "src/main/AndroidManifest.xml"
m = mf.read_text()
perms = ["INTERNET", "ACCESS_NETWORK_STATE", "ACCESS_FINE_LOCATION", "ACCESS_COARSE_LOCATION", "ACCESS_BACKGROUND_LOCATION",
         "ACTIVITY_RECOGNITION", "RECEIVE_BOOT_COMPLETED", "REQUEST_IGNORE_BATTERY_OPTIMIZATIONS"]
for perm in perms:
    if f'android.permission.{perm}"' not in m:
        m = m.replace("<application", f'<uses-permission android:name="android.permission.{perm}" />\n    <application', 1)
if "gms.permission.ACTIVITY_RECOGNITION" not in m:   # Android 9 und älter
    m = m.replace("<application", '<uses-permission android:name="com.google.android.gms.permission.ACTIVITY_RECOGNITION" />\n    <application', 1)
if "</application>" not in m or "</activity>" not in m:
    fail("Manifest hat kein </application> oder </activity>")
if "InfoPushService" not in m:
    m = m.replace("</application>", f'''    <service android:name="{PKG}.InfoPushService" android:exported="false">
            <intent-filter><action android:name="com.google.firebase.MESSAGING_EVENT" /></intent-filter>
        </service>
        <provider android:name="{PKG}.PushInit" android:authorities="${{applicationId}}.pushinit" android:exported="false" android:initOrder="50" />
        <receiver android:name="{PKG}.ActivityReceiver" android:exported="false" />
        <receiver android:name="{PKG}.LocReceiver" android:exported="false" />
        <receiver android:name="{PKG}.GeoReceiver" android:exported="false" />
        <receiver android:name="{PKG}.BootReceiver" android:exported="true">
            <intent-filter>
                <action android:name="android.intent.action.BOOT_COMPLETED" />
                <action android:name="android.intent.action.MY_PACKAGE_REPLACED" />
            </intent-filter>
        </receiver>
    </application>''', 1)
if 'android:scheme="idainfo"' not in m:   # QR-Code von der Info-Seite mit der Kamera scannen → App öffnet sich mit Adresse und Code
    m = m.replace("</activity>", '''    <intent-filter>
                <action android:name="android.intent.action.VIEW" />
                <category android:name="android.intent.category.DEFAULT" />
                <category android:name="android.intent.category.BROWSABLE" />
                <data android:scheme="idainfo" android:host="pair" />
            </intent-filter>
        </activity>''', 1)
mf.write_text(m)

# ---- Gradle: Firebase Messaging, Play-Dienste (Standort, Zonen, Aktivität), WorkManager ----
g = APP / "build.gradle.kts"
t = g.read_text()
if "play-services-location" not in t:
    if not re.search(r"^dependencies\s*\{", t, re.M):
        fail("kein dependencies-Block in app/build.gradle.kts")
    t = re.sub(r"^dependencies\s*\{", '''dependencies {
    implementation(platform("com.google.firebase:firebase-bom:33.7.0"))
    implementation("com.google.firebase:firebase-messaging")
    implementation("com.google.android.gms:play-services-location:21.3.0")
    implementation("androidx.work:work-runtime:2.10.1")''', t, count=1, flags=re.M)
    g.write_text(t)
pg = APP / "proguard-rules.pro"
keep = f"-keepclassmembers class {PKG}.Bridge {{ @android.webkit.JavascriptInterface <methods>; }}\n-keep class {PKG}.** {{ *; }}\n" + (
    # WorkManager findet seine Room-Datenbank per Name (…WorkDatabase_Impl); R8 darf sie nicht umbenennen, sonst Absturz beim Start
    "-keep class * extends androidx.room.RoomDatabase { <init>(); }\n-keep class androidx.work.impl.WorkDatabase_Impl { *; }\n")
if pg.exists() and keep not in pg.read_text():
    pg.write_text(pg.read_text() + "\n" + keep)

# ---- App-Symbol: eigenes Symbol aus android-info/icons (scripts/make-icons.py), dunkelblauer Hintergrund ----
RES = APP / "src/main/res"
icons = sorted(pathlib.Path("icons").glob("mipmap-*/ic_launcher_foreground.png"))
if len(icons) != 5:
    fail("android-info/icons unvollständig")
for src in icons:
    (RES / src.parent.name).mkdir(parents=True, exist_ok=True)
    shutil.copy(src, RES / src.parent.name / src.name)
(RES / "values").mkdir(parents=True, exist_ok=True)
(RES / "values/ida_icon.xml").write_text('<?xml version="1.0" encoding="utf-8"?>\n<resources>\n    <color name="ida_icon_bg">#16304a</color>\n</resources>\n')
adaptive = ('<?xml version="1.0" encoding="utf-8"?>\n<adaptive-icon xmlns:android="http://schemas.android.com/apk/res/android">\n'
            '    <background android:drawable="@color/ida_icon_bg" />\n    <foreground android:drawable="@mipmap/ic_launcher_foreground" />\n</adaptive-icon>\n')
(RES / "mipmap-anydpi-v26").mkdir(parents=True, exist_ok=True)
(RES / "mipmap-anydpi-v26/ic_launcher.xml").write_text(adaptive)
if (RES / "mipmap-hdpi/ic_launcher_round.png").exists() or (RES / "mipmap-anydpi-v26/ic_launcher_round.xml").exists():
    (RES / "mipmap-anydpi-v26/ic_launcher_round.xml").write_text(adaptive)

# ---- Kotlin dazulegen, MainActivity erweitern ----
if not SRC.is_dir():
    fail(f"{SRC} fehlt – anderer Paketname?")
for k in pathlib.Path("kotlin").glob("*.kt"):
    if "@PKG@" in k.read_text():
        fail(f"{k}: Paketname nicht eingesetzt")
    shutil.copy(k, SRC / k.name)
ma = SRC / "MainActivity.kt"
a = ma.read_text()
if "IDAInfoNative" not in a:
    extra = '''
  // --- IDA Info: Brücke zur Bedienseite, Deep-Link vom QR-Code (siehe Bridge.kt) ---
  private var bridge: Bridge? = null

  override fun onWebViewCreate(webView: android.webkit.WebView) {
    super.onWebViewCreate(webView)
    bridge = Bridge(this, webView).also { webView.addJavascriptInterface(it, "IDAInfoNative"); it.deepLink(intent) }
  }

  override fun onNewIntent(intent: android.content.Intent) {
    super.onNewIntent(intent)
    bridge?.deepLink(intent)
  }

  override fun onResume() { super.onResume(); bridge?.resumed() }
'''
    if re.search(r"class MainActivity[^{\n]*\{", a):
        i = a.rstrip().rfind("}")
        a = a[:i] + extra + "}\n"
    else:
        a = re.sub(r"(class MainActivity[^\n]*)", lambda x: x.group(1) + " {" + extra + "}", a, count=1)
    ma.write_text(a)

print(m)
print(a)
print(re.search(r"dependencies\s*\{.*", g.read_text(), re.S).group(0)[:700])
