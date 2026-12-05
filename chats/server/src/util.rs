//! Kleine Nachbauten von Python-Verhalten (strip, truthy, int(), JSON-Ausgabe, ISO-Zeit), damit gespeicherte Werte byte-gleich bleiben.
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
