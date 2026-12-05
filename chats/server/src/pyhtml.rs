//! Nachbau von Pythons `html.unescape` (HTML5-Zeichencodes, auch ohne Semikolon, Zahlencodes mit den Sonderregeln) und `html.escape`.
//! Die Tabelle steht in `entities.rs` (aus Python erzeugt), damit „&quot;frei&quot;“ und seltene Namen genauso aufgelöst werden.
use crate::entities::{HTML5, INVALID_CHARREFS, INVALID_CODEPOINTS};
use std::sync::OnceLock;

fn charref() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    // `&(#[0-9]+;?|#[xX][0-9a-fA-F]+;?|[^\t\n\f <&#;]{1,32};?)`
    RE.get_or_init(|| regex::Regex::new(r"&(#[0-9]+;?|#[xX][0-9a-fA-F]+;?|[^\t\n\x0c <&#;]{1,32};?)").expect("charref ist gültig"))
}

fn named(name: &str) -> Option<&'static str> {
    HTML5.binary_search_by(|(k, _)| (*k).cmp(name)).ok().map(|i| HTML5[i].1)
}

fn replace_charref(s: &str) -> String {
    if let Some(rest) = s.strip_prefix('#') {
        let rest = rest.trim_end_matches(';');
        let (digits, radix) = match rest.strip_prefix(['x', 'X']) {
            Some(h) => (h, 16),
            None => (rest, 10),
        };
        // Python rechnet beliebig groß; alles über 0x10FFFF wird zu U+FFFD
        let num = u32::from_str_radix(digits, radix).unwrap_or(u32::MAX);
        if let Ok(i) = INVALID_CHARREFS.binary_search_by(|(k, _)| k.cmp(&num)) {
            return INVALID_CHARREFS[i].1.to_string();
        }
        if (0xD800..=0xDFFF).contains(&num) || num > 0x10FFFF {
            return '\u{FFFD}'.to_string();
        }
        if INVALID_CODEPOINTS.binary_search(&num).is_ok() {
            return String::new();
        }
        return char::from_u32(num).map(String::from).unwrap_or_default();
    }
    if let Some(v) = named(s) {
        return v.to_string();
    }
    // längster passender Name (wie der Standard es verlangt): s[:x] für x von len-1 bis 2
    let chars: Vec<(usize, char)> = s.char_indices().collect();
    for x in (2..chars.len()).rev() {
        let cut = chars[x].0;
        if let Some(v) = named(&s[..cut]) {
            return format!("{v}{}", &s[cut..]);
        }
    }
    format!("&{s}")
}

/// `html.unescape(s)`
pub fn unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    charref().replace_all(s, |c: &regex::Captures| replace_charref(&c[1])).into_owned()
}

/// `html.escape(s, quote=True)`
pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wie_python() {
        assert_eq!(
            unescape("&quot;frei&quot; &amp; &lt;b&gt; &#65;&#x42; &copy &notit; &unknown; &#0; &#128; &#xD800; &#x110000;"),
            "\"frei\" & <b> AB \u{a9} \u{ac}it; &unknown; \u{fffd} \u{20ac} \u{fffd} \u{fffd}"
        );
        assert_eq!(unescape("kein Code"), "kein Code");
        assert_eq!(escape("<a href=\"x\">'&"), "&lt;a href=&quot;x&quot;&gt;&#x27;&amp;");
    }
}
