//! Kleine Nachbauten von Python-Verhalten (strip, truthy, int(), JSON-Ausgabe, ISO-Zeit), damit gespeicherte Werte byte-gleich bleiben.
use std::sync::OnceLock;

use serde::Serialize;
use serde_json::Value;

/// Python `str.isspace()` für ein Zeichen (Unicode-Leerraum plus die Trennzeichen 0x1c–0x1f).
pub fn py_isspace(c: char) -> bool {
    c.is_whitespace() || ('\x1c'..='\x1f').contains(&c)
}

/// Python `str.strip()`.
pub fn py_strip(s: &str) -> &str {
    s.trim_matches(py_isspace)
}

/// `re.sub(r"\s+", " ", s)` – aufeinanderfolgender Leerraum wird zu einem Leerzeichen.
pub fn squash_ws(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_ws = false;
    for c in s.chars() {
        if py_isspace(c) {
            if !in_ws {
                out.push(' ');
            }
            in_ws = true;
        } else {
            out.push(c);
            in_ws = false;
        }
    }
    out
}

/// Python `s[:n]` (zählt Zeichen, nicht Bytes).
pub fn head_chars(s: &str, n: usize) -> &str {
    match s.char_indices().nth(n) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}

/// Python-Wahrheitswert eines JSON-Werts.
pub fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// `v.get(key)` als Wahrheitswert (fehlend = falsch).
pub fn get_truthy(m: &Value, key: &str) -> bool {
    m.get(key).is_some_and(truthy)
}

/// Python `str(v)` für Skalare (bei Containern die JSON-Schreibweise).
pub fn py_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Number(n) => n.to_string(),
        other => dumps(other),
    }
}

/// `str(m.get(key) or "")`.
pub fn str_or_empty(m: &Value, key: &str) -> String {
    match m.get(key) {
        Some(v) if truthy(v) => py_str(v),
        _ => String::new(),
    }
}

/// Python `int(v)`; `None` wo Python ValueError/TypeError wirft.
pub fn py_int(v: &Value) -> Option<i128> {
    match v {
        Value::Bool(b) => Some(i128::from(*b)),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Some(i128::from(i))
            } else if let Some(u) = n.as_u64() {
                Some(i128::from(u))
            } else {
                let f = n.as_f64()?;
                if f.is_finite() {
                    Some(f.trunc() as i128)
                } else {
                    None
                }
            }
        }
        Value::String(s) => {
            let t = py_strip(s);
            let (neg, digits) = match t.strip_prefix('-') {
                Some(r) => (true, r),
                None => (false, t.strip_prefix('+').unwrap_or(t)),
            };
            if digits.is_empty() || digits.starts_with('_') || digits.ends_with('_') || digits.contains("__") {
                return None;
            }
            let clean: String = digits.chars().filter(|c| *c != '_').collect();
            if !clean.chars().all(|c| c.is_ascii_digit()) {
                return None;
            }
            let n: i128 = clean.parse().ok()?;
            Some(if neg { -n } else { n })
        }
        _ => None,
    }
}

/// Python `float(v)`; `None` bei Fehler.
pub fn py_float(v: &Value) -> Option<f64> {
    match v {
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        Value::Number(n) => n.as_f64(),
        Value::String(s) => py_strip(s).replace('_', "").parse::<f64>().ok(),
        _ => None,
    }
}

/// Zahl, wie Python sie zurückgibt: `int` oder `float` (wichtig für die JSON-Form: `0` gegenüber `0.0`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(untagged)]
pub enum PyNum {
    Int(i64),
    Float(f64),
}

impl PyNum {
    pub fn as_f64(self) -> f64 {
        match self {
            PyNum::Int(i) => i as f64,
            PyNum::Float(f) => f,
        }
    }
}

/// Python `sum(xs)` über Gleitkommazahlen (3.12: Neumaier-Summe, die Rundungsfehler werden mitgeführt und am Ende addiert).
/// Ausnahme: `sum([])` ist in Python die ganze Zahl 0 – hier 0.0.
pub fn py_sum(xs: impl IntoIterator<Item = f64>) -> f64 {
    let (mut f, mut c) = (0.0f64, 0.0f64);
    for x in xs {
        let t = f + x;
        if f.abs() >= x.abs() {
            c += (f - t) + x;
        } else {
            c += (x - t) + f;
        }
        f = t;
    }
    if c != 0.0 && c.is_finite() {
        f += c;
    }
    f
}

/// `ldexp(1.0, k)`: genau 2^k (auch im subnormalen Bereich).
fn pow2(k: i32) -> f64 {
    if k > 1023 {
        f64::INFINITY
    } else if k >= -1022 {
        f64::from_bits(((k + 1023) as u64) << 52)
    } else if k >= -1074 {
        f64::from_bits(1u64 << (k + 1074))
    } else {
        0.0
    }
}

/// C `frexp(x)`: Exponent e mit x = m·2^e, 0.5 ≤ |m| < 1 (x endlich, ≠ 0).
fn frexp_exp(x: f64) -> i32 {
    let e = ((x.to_bits() >> 52) & 0x7ff) as i32;
    if e == 0 {
        // subnormal: erst in den normalen Bereich schieben
        return frexp_exp(x * pow2(54)) - 54;
    }
    e - 1022
}

/// `a·b` genau als Summe hi + lo (CPython `dl_mul`, über fma).
fn dl_mul(a: f64, b: f64) -> (f64, f64) {
    let hi = a * b;
    (hi, a.mul_add(b, -hi))
}

/// `a + b` genau als hi + lo, wenn |a| ≥ |b| (CPython `dl_fast_sum`).
fn dl_fast_sum(a: f64, b: f64) -> (f64, f64) {
    let hi = a + b;
    (hi, (a - hi) + b)
}

/// Python `math.hypot(*xs)` (3.12, `vector_norm` in mathmodule.c). Nicht libm-`hypot`: CPython rechnet genauer und weicht dort um
/// eine Stelle ab – über viele Runden (groupav.pack) wird daraus ein anderes Ergebnis.
pub fn py_hypot(xs: &[f64]) -> f64 {
    let v: Vec<f64> = xs.iter().map(|x| x.abs()).collect();
    if v.iter().any(|x| x.is_infinite()) {
        return f64::INFINITY;
    }
    if v.iter().any(|x| x.is_nan()) {
        return f64::NAN;
    }
    let max = v.iter().copied().fold(0.0f64, f64::max);
    vector_norm(v, max)
}

fn vector_norm(mut v: Vec<f64>, max: f64) -> f64 {
    if max == 0.0 || v.len() <= 1 {
        return max;
    }
    let max_e = frexp_exp(max);
    if max_e < -1023 {
        // subnormale Werte erst normal machen
        let m = f64::MIN_POSITIVE;
        for x in &mut v {
            *x /= m;
        }
        return m * vector_norm(v, max / m);
    }
    let scale = pow2(-max_e);
    let (mut csum, mut frac1, mut frac2) = (1.0f64, 0.0f64, 0.0f64);
    for x in &v {
        let x = x * scale; // verlustfrei skaliert
        let pr = dl_mul(x, x); // verlustfrei quadriert
        let sm = dl_fast_sum(csum, pr.0); // verlustfrei addiert
        csum = sm.0;
        frac1 += pr.1;
        frac2 += sm.1;
    }
    let mut h = (csum - 1.0 + (frac1 + frac2)).sqrt();
    let pr = dl_mul(-h, h);
    let sm = dl_fast_sum(csum, pr.0);
    csum = sm.0;
    frac1 += pr.1;
    frac2 += sm.1;
    let x = csum - 1.0 + (frac1 + frac2);
    h += x / (2.0 * h); // Korrektur
    h / scale
}

type MathFn = extern "C" fn(f64) -> f64;

/// `cos`/`sin` aus der libm des Systems (glibc), wie Python sie nimmt. Nötig, weil Debug-Builds über `zig cc` (Toolchain hier) Zigs
/// `compiler_rt` mitlinken: dessen schwache `cos`/`sin` gewinnen dann gegen glibc und liegen manchmal eine Stelle daneben (z. B.
/// cos(8.919021807246143)). Ohne `libm.so.6` (anderes System): `f64::cos`/`f64::sin`.
fn libm_trig() -> Option<(MathFn, MathFn)> {
    static F: OnceLock<Option<(MathFn, MathFn)>> = OnceLock::new();
    *F.get_or_init(|| {
        // SAFETY: dlopen/dlsym mit festen, nullterminierten Namen; die Handles bleiben bis zum Prozessende offen. `cos`/`sin` aus libm
        // haben genau die Signatur `double f(double)`, die Umwandlung des Zeigers ist deshalb gültig.
        unsafe {
            let h = libc::dlopen(c"libm.so.6".as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
            if h.is_null() {
                return None;
            }
            let (c, s) = (libc::dlsym(h, c"cos".as_ptr()), libc::dlsym(h, c"sin".as_ptr()));
            if c.is_null() || s.is_null() {
                return None;
            }
            Some((std::mem::transmute::<*mut libc::c_void, MathFn>(c), std::mem::transmute::<*mut libc::c_void, MathFn>(s)))
        }
    })
}

/// Python `math.cos` (siehe `libm_trig`).
pub fn py_cos(x: f64) -> f64 {
    libm_trig().map_or_else(|| x.cos(), |(c, _)| c(x))
}

/// Python `math.sin` (siehe `libm_trig`).
pub fn py_sin(x: f64) -> f64 {
    libm_trig().map_or_else(|| x.sin(), |(_, s)| s(x))
}

/// Python `round(x, 2)` (korrekt gerundet auf den genauen Wert, gleich wie CPython).
pub fn round2(x: f64) -> f64 {
    format!("{x:.2}").parse().unwrap_or(x)
}

/// Schreibweise von `json.dumps(…, ensure_ascii=False)` mit den Python-Standardtrennern „, “ und „: “.
struct PyFormatter;

impl serde_json::ser::Formatter for PyFormatter {
    fn begin_array_value<W: ?Sized + std::io::Write>(&mut self, w: &mut W, first: bool) -> std::io::Result<()> {
        if first {
            Ok(())
        } else {
            w.write_all(b", ")
        }
    }
    fn begin_object_key<W: ?Sized + std::io::Write>(&mut self, w: &mut W, first: bool) -> std::io::Result<()> {
        if first {
            Ok(())
        } else {
            w.write_all(b", ")
        }
    }
    fn begin_object_value<W: ?Sized + std::io::Write>(&mut self, w: &mut W) -> std::io::Result<()> {
        w.write_all(b": ")
    }
}

/// `json.dumps(v, ensure_ascii=False)` (so stehen JSON-Werte in Spalten wie `msgs.files`, `kv.ui_settings`, `bookmarks.msg`).
pub fn dumps<T: Serialize>(v: &T) -> String {
    let mut buf = Vec::new();
    let mut ser = serde_json::Serializer::with_formatter(&mut buf, PyFormatter);
    if v.serialize(&mut ser).is_err() {
        return "null".into();
    }
    String::from_utf8(buf).unwrap_or_default()
}

/// `json.dumps(v, ensure_ascii=False, separators=(",", ":"))` – serde-Standard.
pub fn dumps_compact<T: Serialize>(v: &T) -> String {
    serde_json::to_string(v).unwrap_or_else(|_| "null".into())
}

/// Python `datetime.fromisoformat(s).timestamp()` (3.12, nackte Zeiten gelten als UTC – der Dienst läuft in UTC).
/// `None` bei Formatfehler. Das „Z“ muss der Aufrufer wie in Python vorher durch „+00:00“ ersetzen oder es hier belassen: beides geht.
pub fn iso_to_ts(s: &str) -> Option<f64> {
    use chrono::{NaiveDate, TimeZone, Utc};
    let s = s.replace('Z', "+00:00");
    let b = s.as_bytes();
    if !s.is_ascii() || b.len() < 8 {
        return None;
    }
    let num = |x: &[u8]| -> Option<i64> {
        if x.is_empty() || !x.iter().all(u8::is_ascii_digit) {
            return None;
        }
        std::str::from_utf8(x).ok()?.parse().ok()
    };
    // Datum: YYYY-MM-DD, YYYYMMDD oder Wochendatum (YYYY-Www[-D], YYYYWww[D])
    let week_dash = b.len() >= 8 && b[4] == b'-' && b[5] == b'W';
    let week_compact = b.len() >= 7 && b[4] == b'W';
    let (date, mut i) = if week_dash || week_compact {
        let w0 = if week_dash { 6 } else { 5 };
        let wk = num(&b[w0..w0 + 2])?;
        let (day, end) = if week_dash {
            if b.len() >= 10 && b[8] == b'-' {
                (num(&b[9..10])?, 10)
            } else {
                (1, 8)
            }
        } else if b.len() >= 8 && b[7].is_ascii_digit() {
            (num(&b[7..8])?, 8)
        } else {
            (1, 7)
        };
        if !(1..=7).contains(&day) {
            return None;
        }
        let wd = chrono::Weekday::try_from(u8::try_from(day - 1).ok()?).ok()?;
        (NaiveDate::from_isoywd_opt(i32::try_from(num(&b[0..4])?).ok()?, u32::try_from(wk).ok()?, wd)?, end)
    } else {
        let (y, mo, d, i) = if b.len() >= 10 && b[4] == b'-' && b[7] == b'-' {
            (num(&b[0..4])?, num(&b[5..7])?, num(&b[8..10])?, 10)
        } else {
            (num(&b[0..4])?, num(&b[4..6])?, num(&b[6..8])?, 8)
        };
        (NaiveDate::from_ymd_opt(i32::try_from(y).ok()?, u32::try_from(mo).ok()?, u32::try_from(d).ok()?)?, i)
    };
    let (mut h, mut mi, mut se, mut frac) = (0i64, 0i64, 0i64, 0f64);
    let mut off = 0i64;
    if i < b.len() {
        i += 1; // beliebiges Trennzeichen (T oder Leerzeichen)
        let rest = &b[i.min(b.len())..];
        let end_time = rest.iter().position(|c| matches!(c, b'+' | b'-')).unwrap_or(rest.len());
        let (mut tpart, opart) = rest.split_at(end_time);
        // Pythons Zeitleser überspringt vor der Zeitzone blind ein Zeichen hinter der letzten vollständigen Angabe
        // („10:38:00 +00:00“, „10:38:00.+00:00“ gelten); eine Fraktion mit Ziffern oder zwei Zeichen davor nicht
        if let (false, Some(&last)) = (opart.is_empty(), tpart.last()) {
            let n = tpart.len() - 1;
            let fits = if tpart[..n].contains(&b':') { matches!(n, 2 | 5 | 8) } else { matches!(n, 2 | 4 | 6) };
            if !last.is_ascii_digit() && fits {
                tpart = &tpart[..n];
            }
        }
        let colon = tpart.contains(&b':');
        if tpart.len() < 2 {
            return None;
        }
        let (hh, tail) = (&tpart[0..2], &tpart[2..]);
        h = num(hh)?;
        let mut tail = tail;
        if !tail.is_empty() {
            if colon {
                if tail[0] != b':' || tail.len() < 3 {
                    return None;
                }
                mi = num(&tail[1..3])?;
                tail = &tail[3..];
                if !tail.is_empty() {
                    if tail[0] != b':' || tail.len() < 3 {
                        return None;
                    }
                    se = num(&tail[1..3])?;
                    tail = &tail[3..];
                }
            } else {
                if tail.len() < 2 {
                    return None;
                }
                mi = num(&tail[0..2])?;
                tail = &tail[2..];
                if tail.len() >= 2 && tail[0] != b'.' && tail[0] != b',' {
                    se = num(&tail[0..2])?;
                    tail = &tail[2..];
                }
            }
            if !tail.is_empty() {
                if tail[0] != b'.' && tail[0] != b',' {
                    return None;
                }
                let digits = &tail[1..];
                if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
                    return None;
                }
                let txt = format!("0.{}", std::str::from_utf8(digits).ok()?);
                // Python rechnet nur Mikrosekunden (6 Stellen)
                let micro: f64 = txt.parse().ok()?;
                frac = (micro * 1e6).floor() / 1e6;
            }
        }
        if !opart.is_empty() {
            let sign = if opart[0] == b'-' { -1 } else { 1 };
            let o = &opart[1..];
            let (oh, om, os) = if o.contains(&b':') {
                let p: Vec<&[u8]> = o.split(|c| *c == b':').collect();
                (num(p.first()?)?, num(p.get(1)?)?, p.get(2).map_or(Some(0), |x| num(&x[..x.len().min(2)]))?)
            } else if o.len() == 2 {
                (num(o)?, 0, 0)
            } else if o.len() == 4 {
                (num(&o[0..2])?, num(&o[2..4])?, 0)
            } else if o.len() == 6 {
                (num(&o[0..2])?, num(&o[2..4])?, num(&o[4..6])?)
            } else {
                return None;
            };
            off = sign * (oh * 3600 + om * 60 + os);
            if off.abs() >= 86400 {
                return None; // Python: Abstand muss echt zwischen -24 und 24 Stunden liegen
            }
        }
    }
    if !(0..=24).contains(&h) || h == 24 || !(0..60).contains(&mi) || !(0..60).contains(&se) {
        return None;
    }
    let dt = date.and_hms_opt(u32::try_from(h).ok()?, u32::try_from(mi).ok()?, u32::try_from(se).ok()?)?;
    let base = Utc.from_utc_datetime(&dt).timestamp() - off;
    Some(base as f64 + frac)
}

/// `urllib.parse.quote(s, safe="")`: nur Buchstaben, Ziffern und `_.-~` bleiben, alles andere wird `%XX` (UTF-8).
pub fn quote(s: &str) -> String {
    const SET: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC.remove(b'_').remove(b'.').remove(b'-').remove(b'~');
    percent_encoding::utf8_percent_encode(s, SET).to_string()
}

/// Python `str.splitlines()` (trennt auch bei \r, \x0b, \x0c, \x1c–\x1e, \x85, \u2028, \u2029; \r\n zählt einmal).
pub fn py_splitlines(s: &str) -> Vec<&str> {
    let mut out = vec![];
    let mut start = 0;
    let mut it = s.char_indices().peekable();
    while let Some((i, c)) = it.next() {
        if matches!(c, '\n' | '\r' | '\x0b' | '\x0c' | '\x1c' | '\x1d' | '\x1e' | '\u{85}' | '\u{2028}' | '\u{2029}') {
            out.push(&s[start..i]);
            let mut next = i + c.len_utf8();
            if c == '\r' && matches!(it.peek(), Some((_, '\n'))) {
                it.next();
                next += 1;
            }
            start = next;
        }
    }
    if start < s.len() {
        out.push(&s[start..]);
    }
    out
}

/// Python `str.isalnum()` für ein Zeichen (Buchstaben- und Zahlenkategorien L*, N*).
pub fn py_isalnum(c: char) -> bool {
    use unicode_general_category::{get_general_category as g, GeneralCategory as C};
    matches!(
        g(c),
        C::UppercaseLetter | C::LowercaseLetter | C::TitlecaseLetter | C::ModifierLetter | C::OtherLetter | C::DecimalNumber | C::LetterNumber | C::OtherNumber
    )
}

/// `s[a:b]` in Zeichen (Python-Schnitt, Enden werden begrenzt).
pub fn slice_chars(s: &str, a: usize, b: usize) -> String {
    s.chars().skip(a).take(b.saturating_sub(a)).collect()
}

/// `json.dumps(v, separators=(",", ":"))` mit `ensure_ascii=True`: alles außerhalb von ASCII als `\uXXXX` (Python-Standard).
pub fn dumps_compact_ascii<T: Serialize>(v: &T) -> String {
    let s = dumps_compact(v);
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_ascii() {
            out.push(c);
        } else {
            let mut b = [0u16; 2];
            for u in c.encode_utf16(&mut b) {
                out.push_str(&format!("\\u{u:04x}"));
            }
        }
    }
    out
}

/// `s.split()`: an beliebigem Leerraum trennen, Leeres fällt weg.
pub fn py_split(s: &str) -> Vec<&str> {
    s.split(py_isspace).filter(|x| !x.is_empty()).collect()
}

/// Python `\w` für ein Zeichen: Buchstabe, Ziffer oder Unterstrich.
pub fn is_word(c: char) -> bool {
    py_isalnum(c) || c == '_'
}

/// `re.match(r"^[\w<extra>]{min,max}$", s)`: die Muster mit großen Wiederholungen (Unicode-`\w` mal 4000) sprengen die Regex-Größe,
/// darum von Hand. Python-Eigenheit: `$` passt auch vor einem einzelnen abschließenden Zeilenumbruch.
pub fn word_run(s: &str, extra: &str, min: usize, max: usize) -> bool {
    let s = s.strip_suffix('\n').unwrap_or(s);
    let n = s.chars().count();
    n >= min && n <= max && s.chars().all(|c| is_word(c) || extra.contains(c))
}

/// Python `\d` für ein Zeichen (Unicode-Dezimalziffer, Kategorie Nd).
pub fn is_decimal(c: char) -> bool {
    use unicode_general_category::{get_general_category as g, GeneralCategory as C};
    g(c) == C::DecimalNumber
}

fn is_titlecase(c: char) -> bool {
    use unicode_general_category::{get_general_category as g, GeneralCategory as C};
    g(c) == C::TitlecaseLetter
}

/// Python `str.isupper()`: alle Zeichen mit Groß-/Kleinschreibung sind groß, und es gibt mindestens eins.
pub fn py_isupper(s: &str) -> bool {
    let mut cased = false;
    for c in s.chars() {
        if c.is_lowercase() || is_titlecase(c) {
            return false;
        }
        cased |= c.is_uppercase();
    }
    cased
}

/// Python `str.islower()`: alle Zeichen mit Groß-/Kleinschreibung sind klein, und es gibt mindestens eins.
pub fn py_islower(s: &str) -> bool {
    let mut cased = false;
    for c in s.chars() {
        if c.is_uppercase() || is_titlecase(c) {
            return false;
        }
        cased |= c.is_lowercase();
    }
    cased
}

/// Python `str.isprintable()` für ein Zeichen (für `repr`): alles außer Steuer-, Format-, Ersatz-, privaten, nicht vergebenen und
/// Trennzeichen (Leerzeichen selbst ist druckbar).
fn py_printable(c: char) -> bool {
    use unicode_general_category::{get_general_category as g, GeneralCategory as C};
    if c == ' ' {
        return true;
    }
    !matches!(g(c), C::Control | C::Format | C::Surrogate | C::PrivateUse | C::Unassigned | C::LineSeparator | C::ParagraphSeparator | C::SpaceSeparator)
}

/// Python `repr(str)`: einfache Anführungszeichen (doppelte, wenn nur ' vorkommt), Escapes wie CPython.
pub fn py_repr_str(s: &str) -> String {
    let q = if s.contains('\'') && !s.contains('"') { '"' } else { '\'' };
    let mut out = String::with_capacity(s.len() + 2);
    out.push(q);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == q => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 || c as u32 == 0x7f => out.push_str(&format!("\\x{:02x}", c as u32)),
            c if c.is_ascii() || py_printable(c) => out.push(c),
            c if (c as u32) <= 0xff => out.push_str(&format!("\\x{:02x}", c as u32)),
            c if (c as u32) <= 0xffff => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push_str(&format!("\\U{:08x}", c as u32)),
        }
    }
    out.push(q);
    out
}

/// Python `repr(float)`: kürzeste Darstellung; Exponent ab 1e16 bzw. unter 1e-4 (`1e+16`, `1e-05`), sonst mit `.0`.
pub fn py_repr_float(f: f64) -> String {
    if f.is_nan() {
        return "nan".into();
    }
    if f.is_infinite() {
        return if f > 0.0 { "inf".into() } else { "-inf".into() };
    }
    if f == 0.0 {
        return if f.is_sign_negative() { "-0.0".into() } else { "0.0".into() };
    }
    // kürzeste Ziffernfolge und Exponent aus Rusts `{:e}` (ebenfalls kürzeste, rundungsgenaue Darstellung)
    let e = format!("{:e}", f.abs());
    let (mant, exp) = e.split_once('e').unwrap_or((&e, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let digits: String = mant.chars().filter(char::is_ascii_digit).collect();
    let sign = if f < 0.0 { "-" } else { "" };
    if !(-4..16).contains(&exp) {
        let m = if digits.len() > 1 { format!("{}.{}", &digits[..1], &digits[1..]) } else { digits.clone() };
        return format!("{sign}{m}e{}{:02}", if exp < 0 { '-' } else { '+' }, exp.abs());
    }
    let n = digits.len() as i32;
    let body = if exp < 0 {
        format!("0.{}{}", "0".repeat((-exp - 1) as usize), digits)
    } else if exp + 1 >= n {
        format!("{}{}.0", digits, "0".repeat((exp + 1 - n) as usize))
    } else {
        format!("{}.{}", &digits[..(exp + 1) as usize], &digits[(exp + 1) as usize..])
    };
    format!("{sign}{body}")
}

/// Python `str(x)` für einen JSON-Wert aus `json.loads`: Texte unverändert, alles andere wie `repr` (`str(out)` in api.send).
pub fn py_str_any(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => py_repr(other),
    }
}

/// Python `repr(x)` für einen JSON-Wert, wie er aus `json.loads` kommt (dict/list mit `repr` der Teile).
pub fn py_repr(v: &Value) -> String {
    match v {
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Number(n) => match (n.as_i64(), n.as_u64()) {
            (Some(i), _) => i.to_string(),
            (_, Some(u)) => u.to_string(),
            _ => py_repr_float(n.as_f64().unwrap_or(0.0)),
        },
        Value::String(s) => py_repr_str(s),
        Value::Array(a) => format!("[{}]", a.iter().map(py_repr).collect::<Vec<_>>().join(", ")),
        Value::Object(o) => format!("{{{}}}", o.iter().map(|(k, v)| format!("{}: {}", py_repr_str(k), py_repr(v))).collect::<Vec<_>>().join(", ")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn strip_und_ws() {
        assert_eq!(py_strip("\u{1c} a b \n"), "a b");
        assert_eq!(squash_ws("a \t\n b"), "a b");
        assert_eq!(head_chars("äöü", 2), "äö");
        assert_eq!(head_chars("ab", 5), "ab");
    }

    #[test]
    fn python_json() {
        let v = json!({"a": [1, 2], "b": "ä"});
        assert_eq!(dumps(&v), r#"{"a": [1, 2], "b": "ä"}"#);
        assert_eq!(dumps_compact(&v), r#"{"a":[1,2],"b":"ä"}"#);
        assert_eq!(dumps(&json!([])), "[]");
        assert_eq!(dumps(&json!({})), "{}");
    }

    #[test]
    fn py_int_float() {
        assert_eq!(py_int(&json!("12")), Some(12));
        assert_eq!(py_int(&json!(" -1_0 ")), Some(-10));
        assert_eq!(py_int(&json!("5.5")), None);
        assert_eq!(py_int(&json!(5.9)), Some(5));
        assert_eq!(py_int(&json!(null)), None);
        assert_eq!(py_int(&json!(true)), Some(1));
        assert_eq!(py_float(&json!("1.5")), Some(1.5));
        assert_eq!(round2(1.005), 1.0); // wie Python: round(1.005, 2) == 1.0
        assert_eq!(round2(2.675), 2.67);
    }

    #[test]
    fn iso() {
        assert_eq!(iso_to_ts("2026-11-12T10:38:00Z"), Some(1_794_479_880.0));
        assert_eq!(iso_to_ts("2026-11-12T10:38:00.5+01:00"), Some(1_794_476_280.5));
        assert_eq!(iso_to_ts("2026-11-12"), Some(1_794_441_600.0));
        assert_eq!(iso_to_ts("müll"), None);
        assert_eq!(iso_to_ts(""), None);
        assert_eq!(iso_to_ts("2026-13-01"), None);
    }
}

/// Python `mimetypes.guess_type(name)[0]` mit der eingebauten Tabelle (das Image hat keine `/etc/mime.types`): Endungs-Aliasse
/// (`.tgz` …), Kompressions-Endungen (`.gz` …) und erst genaue, dann kleingeschriebene Endung.
pub fn guess_type(name: &str) -> Option<&'static str> {
    fn splitext(p: &str) -> (&str, &str) {
        let start = p.rfind('/').map_or(0, |i| i + 1);
        let file = &p[start..];
        let lead = file.len() - file.trim_start_matches('.').len();
        match file[lead..].rfind('.') {
            Some(i) => p.split_at(start + lead + i),
            None => (p, ""),
        }
    }
    const SUFFIX: &[(&str, &str)] =
        &[(".svgz", ".svg.gz"), (".tgz", ".tar.gz"), (".taz", ".tar.gz"), (".tz", ".tar.gz"), (".tbz2", ".tar.bz2"), (".txz", ".tar.xz")];
    const ENC: &[&str] = &[".gz", ".Z", ".bz2", ".xz", ".br"];
    let mut cur = name.to_string();
    let (mut base, mut ext) = {
        let (b, e) = splitext(&cur);
        (b.to_string(), e.to_string())
    };
    while let Some((_, rep)) = SUFFIX.iter().find(|(k, _)| *k == ext.to_lowercase()) {
        cur = format!("{base}{rep}");
        let (b, e) = splitext(&cur);
        (base, ext) = (b.to_string(), e.to_string());
    }
    if ENC.contains(&ext.as_str()) || ENC.contains(&ext.to_lowercase().as_str()) {
        let (_, e) = splitext(&base);
        ext = e.to_string();
    }
    let find = |e: &str| MIME_TYPES.binary_search_by(|(k, _)| (*k).cmp(e)).ok().map(|i| MIME_TYPES[i].1);
    find(&ext).or_else(|| find(&ext.to_lowercase()))
}

const MIME_TYPES: &[(&str, &str)] = &[
    (".3g2", "audio/3gpp2"),
    (".3gp", "audio/3gpp"),
    (".3gpp", "audio/3gpp"),
    (".3gpp2", "audio/3gpp2"),
    (".a", "application/octet-stream"),
    (".aac", "audio/aac"),
    (".adts", "audio/aac"),
    (".ai", "application/postscript"),
    (".aif", "audio/x-aiff"),
    (".aifc", "audio/x-aiff"),
    (".aiff", "audio/x-aiff"),
    (".ass", "audio/aac"),
    (".au", "audio/basic"),
    (".avi", "video/x-msvideo"),
    (".avif", "image/avif"),
    (".bat", "text/plain"),
    (".bcpio", "application/x-bcpio"),
    (".bin", "application/octet-stream"),
    (".bmp", "image/bmp"),
    (".c", "text/plain"),
    (".cdf", "application/x-netcdf"),
    (".cpio", "application/x-cpio"),
    (".csh", "application/x-csh"),
    (".css", "text/css"),
    (".csv", "text/csv"),
    (".dll", "application/octet-stream"),
    (".doc", "application/msword"),
    (".dot", "application/msword"),
    (".dvi", "application/x-dvi"),
    (".eml", "message/rfc822"),
    (".eps", "application/postscript"),
    (".etx", "text/x-setext"),
    (".exe", "application/octet-stream"),
    (".gif", "image/gif"),
    (".gtar", "application/x-gtar"),
    (".h", "text/plain"),
    (".h5", "application/x-hdf5"),
    (".hdf", "application/x-hdf"),
    (".heic", "image/heic"),
    (".heif", "image/heif"),
    (".htm", "text/html"),
    (".html", "text/html"),
    (".ico", "image/vnd.microsoft.icon"),
    (".ief", "image/ief"),
    (".jpe", "image/jpeg"),
    (".jpeg", "image/jpeg"),
    (".jpg", "image/jpeg"),
    (".js", "text/javascript"),
    (".json", "application/json"),
    (".ksh", "text/plain"),
    (".latex", "application/x-latex"),
    (".loas", "audio/aac"),
    (".m1v", "video/mpeg"),
    (".m3u", "application/vnd.apple.mpegurl"),
    (".m3u8", "application/vnd.apple.mpegurl"),
    (".man", "application/x-troff-man"),
    (".markdown", "text/markdown"),
    (".md", "text/markdown"),
    (".me", "application/x-troff-me"),
    (".mht", "message/rfc822"),
    (".mhtml", "message/rfc822"),
    (".mif", "application/x-mif"),
    (".mjs", "text/javascript"),
    (".mov", "video/quicktime"),
    (".movie", "video/x-sgi-movie"),
    (".mp2", "audio/mpeg"),
    (".mp3", "audio/mpeg"),
    (".mp4", "video/mp4"),
    (".mpa", "video/mpeg"),
    (".mpe", "video/mpeg"),
    (".mpeg", "video/mpeg"),
    (".mpg", "video/mpeg"),
    (".ms", "application/x-troff-ms"),
    (".n3", "text/n3"),
    (".nc", "application/x-netcdf"),
    (".nq", "application/n-quads"),
    (".nt", "application/n-triples"),
    (".nws", "message/rfc822"),
    (".o", "application/octet-stream"),
    (".obj", "application/octet-stream"),
    (".oda", "application/oda"),
    (".opus", "audio/opus"),
    (".p12", "application/x-pkcs12"),
    (".p7c", "application/pkcs7-mime"),
    (".pbm", "image/x-portable-bitmap"),
    (".pdf", "application/pdf"),
    (".pfx", "application/x-pkcs12"),
    (".pgm", "image/x-portable-graymap"),
    (".pl", "text/plain"),
    (".png", "image/png"),
    (".pnm", "image/x-portable-anymap"),
    (".pot", "application/vnd.ms-powerpoint"),
    (".ppa", "application/vnd.ms-powerpoint"),
    (".ppm", "image/x-portable-pixmap"),
    (".pps", "application/vnd.ms-powerpoint"),
    (".ppt", "application/vnd.ms-powerpoint"),
    (".ps", "application/postscript"),
    (".pwz", "application/vnd.ms-powerpoint"),
    (".py", "text/x-python"),
    (".pyc", "application/x-python-code"),
    (".pyo", "application/x-python-code"),
    (".qt", "video/quicktime"),
    (".ra", "audio/x-pn-realaudio"),
    (".ram", "application/x-pn-realaudio"),
    (".ras", "image/x-cmu-raster"),
    (".rdf", "application/xml"),
    (".rgb", "image/x-rgb"),
    (".roff", "application/x-troff"),
    (".rst", "text/x-rst"),
    (".rtx", "text/richtext"),
    (".sgm", "text/x-sgml"),
    (".sgml", "text/x-sgml"),
    (".sh", "application/x-sh"),
    (".shar", "application/x-shar"),
    (".snd", "audio/basic"),
    (".so", "application/octet-stream"),
    (".src", "application/x-wais-source"),
    (".srt", "text/plain"),
    (".sv4cpio", "application/x-sv4cpio"),
    (".sv4crc", "application/x-sv4crc"),
    (".svg", "image/svg+xml"),
    (".swf", "application/x-shockwave-flash"),
    (".t", "application/x-troff"),
    (".tar", "application/x-tar"),
    (".tcl", "application/x-tcl"),
    (".tex", "application/x-tex"),
    (".texi", "application/x-texinfo"),
    (".texinfo", "application/x-texinfo"),
    (".tif", "image/tiff"),
    (".tiff", "image/tiff"),
    (".tr", "application/x-troff"),
    (".trig", "application/trig"),
    (".tsv", "text/tab-separated-values"),
    (".txt", "text/plain"),
    (".ustar", "application/x-ustar"),
    (".vcf", "text/x-vcard"),
    (".vtt", "text/vtt"),
    (".wasm", "application/wasm"),
    (".wav", "audio/x-wav"),
    (".webm", "video/webm"),
    (".webmanifest", "application/manifest+json"),
    (".wiz", "application/msword"),
    (".wsdl", "application/xml"),
    (".xbm", "image/x-xbitmap"),
    (".xlb", "application/vnd.ms-excel"),
    (".xls", "application/vnd.ms-excel"),
    (".xml", "text/xml"),
    (".xpdl", "application/xml"),
    (".xpm", "image/x-xpixmap"),
    (".xsl", "application/xml"),
    (".xwd", "image/x-xwindowdump"),
    (".zip", "application/zip"),
];

#[cfg(test)]
mod guess_tests {
    use super::guess_type;

    #[test]
    fn wie_python_mimetypes() {
        for (n, t) in [
            ("a.TXT", Some("text/plain")),
            ("x.tar.gz", Some("application/x-tar")),
            ("x.svgz", Some("image/svg+xml")),
            ("b.Jpg", Some("image/jpeg")),
            ("noext", None),
            ("a.ogg", None),
            ("a.opus", Some("audio/opus")),
            (".png", None),
            ("dir.d/x", None),
            ("notiz.txt", Some("text/plain")),
        ] {
            assert_eq!(guess_type(n), t, "{n}");
        }
    }
}
