# IDA Chats (snapdb.py): liest in Beeper Desktops eigener Datenbank (index.db, nur lesend) die Anhänge einzelner Nachrichten.
# Beeper gibt Snaps zum einmal Ansehen („viewLimitedMedia“) über seine API ohne Anhang heraus, obwohl das Bild da ist.
# Aufruf: powershell -File ida-snapdb.ps1 -ids 89752,89754 → je Zeile „ID<TAB>Anhänge als JSON“. Braucht nur Windows (winsqlite3.dll).
param([string]$ids)
$ErrorActionPreference = "Stop"
$clean = ($ids -split ",") | Where-Object { $_ -match '^\d{1,12}$' } | Select-Object -First 200
if (-not $clean) { exit 0 }
Add-Type -TypeDefinition @"
using System; using System.Runtime.InteropServices; using System.Text;
public static class IdaSq {
  [DllImport("winsqlite3.dll")] static extern int sqlite3_open_v2(byte[] f, out IntPtr db, int flags, IntPtr vfs);
  [DllImport("winsqlite3.dll")] static extern int sqlite3_prepare_v2(IntPtr db, byte[] sql, int n, out IntPtr st, IntPtr tail);
  [DllImport("winsqlite3.dll")] static extern int sqlite3_step(IntPtr st);
  [DllImport("winsqlite3.dll")] static extern IntPtr sqlite3_column_text(IntPtr st, int i);
  [DllImport("winsqlite3.dll")] static extern int sqlite3_column_bytes(IntPtr st, int i);
  [DllImport("winsqlite3.dll")] static extern int sqlite3_finalize(IntPtr st);
  [DllImport("winsqlite3.dll")] static extern int sqlite3_close(IntPtr db);
  [DllImport("winsqlite3.dll")] static extern int sqlite3_busy_timeout(IntPtr db, int ms);
  static string Col(IntPtr st, int i) { int n = sqlite3_column_bytes(st, i); if (n <= 0) return ""; var b = new byte[n]; Marshal.Copy(sqlite3_column_text(st, i), b, 0, n); return Encoding.UTF8.GetString(b); }
  public static string Q(string path, string sql) {
    IntPtr db; if (sqlite3_open_v2(Encoding.UTF8.GetBytes(path + "\0"), out db, 1, IntPtr.Zero) != 0) return "";   // 1 = nur lesen
    sqlite3_busy_timeout(db, 3000);
    IntPtr st; if (sqlite3_prepare_v2(db, Encoding.UTF8.GetBytes(sql + "\0"), -1, out st, IntPtr.Zero) != 0) { sqlite3_close(db); return ""; }
    var sb = new StringBuilder();
    while (sqlite3_step(st) == 100) sb.Append(Col(st, 0)).Append("\t").Append(Col(st, 1)).Append("\n");
    sqlite3_finalize(st); sqlite3_close(db); return sb.ToString();
  }
}
"@
$sql = "SELECT id, json_extract(message,'$.attachments') FROM mx_room_messages WHERE id IN (" + ($clean -join ",") + ")"
[Console]::OutputEncoding = [Text.Encoding]::UTF8
[Console]::Out.Write([IdaSq]::Q("$env:APPDATA\BeeperTexts\index.db", $sql))
