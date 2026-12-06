//! Datenschutz beim Senden: Tracking-Parameter aus Links schneiden und Metadaten (GPS, Kamera, …) aus Fotos nehmen.
//!
//! Links: immer (Text, Bildunterschrift, „Später senden“, Bearbeiten). Die Oberfläche (`frontend/chats/app.js`, `cleanLinks`)
//! nutzt dieselben Regeln, damit die wartende Blase denselben Text hat wie die gesendete Nachricht.
//! Fotos: beim Hochladen, außer die App schickt `keep_meta` (Knopf über dem Senden-Knopf). Die Bilddaten selbst bleiben
//! unverändert (kein neues Kodieren); es fallen nur die Metadaten-Blöcke weg. Die Drehung (EXIF-Orientation) bleibt erhalten.

use regex::Regex;
use std::sync::OnceLock;

// ---------------- Links ----------------

fn url_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?i)\bhttps?://[^\s<>"'`]+"#).unwrap())
}

/// Parameter, die überall nur zum Verfolgen da sind.
const TRACK_ALL: &[&str] = &[
    "fbclid", "gclid", "dclid", "gbraid", "wbraid", "msclkid", "yclid", "igsh", "igshid", "mc_cid", "mc_eid", "_hsenc", "_hsmi", "mkt_tok",
    "ttclid", "twclid", "srsltid",
];

fn host_is(host: &str, domain: &str) -> bool {
    host == domain || host.strip_suffix(domain).is_some_and(|h| h.ends_with('.'))
}

fn host_of(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let auth = rest.split(['/', '?', '#']).next().unwrap_or("");
    let auth = auth.rsplit_once('@').map_or(auth, |(_, h)| h);
    let host = auth.split(':').next().unwrap_or("");
    host.to_ascii_lowercase()
}

/// Gehört der Parameter `key` bei diesem Host zum Tracking?
fn tracking(host: &str, key: &str) -> bool {
    let k = key.to_ascii_lowercase();
    if k.starts_with("utm_") || TRACK_ALL.contains(&k.as_str()) {
        return true;
    }
    let yt = ["youtube.com", "youtu.be"].iter().any(|d| host_is(host, d));
    let spotify = host_is(host, "spotify.com");
    match k.as_str() {
        // YouTube/Spotify: „si“ verknüpft den Link mit deinem Konto; „t“ (Zeitmarke) bleibt
        "si" => yt || spotify,
        "pp" => yt,
        // X/Twitter: s = Herkunft, t = Kennung des Teilenden
        "s" | "t" => host_is(host, "x.com") || host_is(host, "twitter.com"),
        "is_from_webapp" | "sender_device" | "_r" | "_t" => host_is(host, "tiktok.com"),
        _ => false,
    }
}

/// Eine einzelne URL bereinigen. Nichts wird neu kodiert: die übrigen Parameter bleiben Byte für Byte, wie sie waren.
pub fn clean_url(url: &str) -> String {
    let (pre, frag) = match url.split_once('#') {
        Some((p, f)) => (p, Some(f)),
        None => (url, None),
    };
    let Some((base, query)) = pre.split_once('?') else { return url.to_string() };
    let host = host_of(base);
    let parts: Vec<&str> = query.split('&').collect();
    let keep: Vec<&str> = parts.iter().copied().filter(|p| !p.is_empty() && !tracking(&host, p.split('=').next().unwrap_or(""))).collect();
    if keep.len() == parts.iter().filter(|p| !p.is_empty()).count() {
        return url.to_string(); // nichts zu tun: genau so lassen, wie es war
    }
    let mut out = base.to_string();
    if !keep.is_empty() {
        out.push('?');
        out.push_str(&keep.join("&"));
    }
    if let Some(f) = frag {
        out.push('#');
        out.push_str(f);
    }
    out
}

/// Satzzeichen am Ende gehören nicht zur URL („schau mal: https://…/x?si=1.“); eine schließende Klammer nur, wenn sie keine öffnende in der URL hat.
fn url_end(m: &str) -> usize {
    let mut end = m.len();
    while let Some(c) = m[..end].chars().last() {
        let cut = match c {
            '.' | ',' | ';' | ':' | '!' | '?' | '*' | '_' | '~' => true,
            ')' => m[..end].matches('(').count() < m[..end].matches(')').count(),
            ']' => m[..end].matches('[').count() < m[..end].matches(']').count(),
            '}' => m[..end].matches('{').count() < m[..end].matches('}').count(),
            _ => false,
        };
        if !cut {
            break;
        }
        end -= c.len_utf8();
    }
    end
}

/// Alle Links im Text bereinigen; ein Text ohne Tracking-Parameter kommt unverändert zurück.
pub fn clean_links(text: &str) -> String {
    if !text.contains("://") {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for m in url_re().find_iter(text) {
        let end = m.start() + url_end(m.as_str());
        out.push_str(&text[last..m.start()]);
        out.push_str(&clean_url(&text[m.start()..end]));
        last = end;
    }
    out.push_str(&text[last..]);
    out
}

// ---------------- Foto-Metadaten ----------------

/// Ergebnis von [`strip_image`].
#[derive(Debug, PartialEq, Eq)]
pub enum Strip {
    /// Metadaten entfernt (neue Bytes)
    Done(Vec<u8>),
    /// nichts drin, was weg müsste
    Clean,
    /// Format, das wir nicht anfassen (HEIC, GIF, …)
    Unsupported,
    /// Datei sieht kaputt aus: lieber das Original schicken
    Broken,
}

/// GPS, Kamera, Zeitpunkt, Vorschaubilder usw. aus JPEG, PNG und WebP entfernen. Erkannt wird am Inhalt, nicht am MIME-Typ.
pub fn strip_image(data: &[u8]) -> Strip {
    let r = if data.starts_with(&[0xFF, 0xD8]) {
        jpeg(data)
    } else if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        png(data)
    } else if data.len() >= 12 && &data[..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        webp(data)
    } else {
        return Strip::Unsupported;
    };
    match r {
        Some(v) if v.as_slice() == data => Strip::Clean,
        Some(v) => Strip::Done(v),
        None => Strip::Broken,
    }
}

fn be16(b: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*b.get(i)?, *b.get(i + 1)?]))
}

/// Drehung aus einem EXIF-Block (ohne „Exif\0\0“) lesen: Tag 0x0112 im ersten IFD.
fn exif_orientation(tiff: &[u8]) -> Option<u16> {
    let le = match tiff.get(..2)? {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let u16_at = |i: usize| -> Option<u16> {
        let b = [*tiff.get(i)?, *tiff.get(i + 1)?];
        Some(if le { u16::from_le_bytes(b) } else { u16::from_be_bytes(b) })
    };
    let u32_at = |i: usize| -> Option<u32> {
        let b = [*tiff.get(i)?, *tiff.get(i + 1)?, *tiff.get(i + 2)?, *tiff.get(i + 3)?];
        Some(if le { u32::from_le_bytes(b) } else { u32::from_be_bytes(b) })
    };
    let ifd = u32_at(4)? as usize;
    let n = u16_at(ifd)? as usize;
    (0..n.min(500)).find_map(|k| {
        let e = ifd + 2 + 12 * k;
        (u16_at(e)? == 0x0112).then(|| u16_at(e + 8)).flatten()
    })
    .filter(|o| (2..=8).contains(o)) // 1 = normal: braucht keinen Block
}

/// Kleinster EXIF-Block (APP1), der nur die Drehung enthält.
fn orientation_app1(o: u16) -> Vec<u8> {
    let mut v = vec![0xFF, 0xE1, 0x00, 34];
    v.extend_from_slice(b"Exif\0\0MM\0\x2a\0\0\0\x08"); // TIFF big-endian, IFD0 bei 8
    v.extend_from_slice(&[0x00, 0x01, 0x01, 0x12, 0x00, 0x03, 0x00, 0x00, 0x00, 0x01]); // 1 Eintrag: Orientation, SHORT, 1×
    v.extend_from_slice(&o.to_be_bytes());
    v.extend_from_slice(&[0, 0, 0, 0, 0, 0]); // Rest des Werts + kein weiteres IFD
    v
}

fn jpeg(d: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(d.len());
    out.extend_from_slice(&d[..2]);
    let mut pos = 2;
    let mut orient_done = false;
    loop {
        if *d.get(pos)? != 0xFF {
            return None;
        }
        let mut p = pos;
        while *d.get(p + 1)? == 0xFF {
            p += 1; // Füllbytes
        }
        let marker = d[p + 1];
        pos = p;
        if marker == 0x01 || (0xD0..=0xD7).contains(&marker) {
            out.extend_from_slice(&[0xFF, marker]);
            pos += 2;
            continue;
        }
        if marker == 0xD9 {
            out.extend_from_slice(&[0xFF, 0xD9]);
            return Some(out);
        }
        let len = be16(d, pos + 2)? as usize;
        if len < 2 {
            return None;
        }
        let end = pos + 2 + len;
        let seg = d.get(pos..end)?;
        let body = &seg[4..];
        if marker == 0xDA {
            // Bilddaten: bis zum ersten Ende-Marker (FF D9) übernehmen. Was danach kommt (Vorschauen, Motion-Foto-Video,
            // Hersteller-Anhänge – oft mit eigenem EXIF), fällt weg.
            let rest = &d[pos..];
            let eoi = rest.windows(2).skip(len + 2).position(|w| w == [0xFF, 0xD9]).map(|i| i + len + 2);
            match eoi {
                Some(i) => out.extend_from_slice(&rest[..i + 2]),
                None => out.extend_from_slice(rest), // abgeschnittene Datei: so lassen
            }
            return Some(out);
        }
        let keep = match marker {
            0xE0 => body.starts_with(b"JFIF\0") || body.starts_with(b"JFXX\0"),
            0xE1 => {
                if !orient_done && body.starts_with(b"Exif\0\0") {
                    orient_done = true;
                    if let Some(o) = exif_orientation(&body[6..]) {
                        out.extend_from_slice(&orientation_app1(o));
                    }
                }
                false
            }
            0xE2 => body.starts_with(b"ICC_PROFILE\0"), // Farbprofil (MPF fällt weg, seine Bilder hängen hinten dran)
            0xEE => body.starts_with(b"Adobe"),         // nötig für CMYK
            0xE3..=0xEF | 0xFE => false,                // übrige APPn (IPTC, Hersteller) und Kommentare
            _ => true,                                  // DQT, SOF, DHT, DRI …: gehören zum Bild
        };
        if keep {
            out.extend_from_slice(seg);
        }
        pos = end;
    }
}

fn png(d: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(d.len());
    out.extend_from_slice(&d[..8]);
    let mut pos = 8;
    loop {
        let len = u32::from_be_bytes(d.get(pos..pos + 4)?.try_into().ok()?) as usize;
        let end = pos.checked_add(12)?.checked_add(len)?;
        let chunk = d.get(pos..end)?;
        let kind = &chunk[4..8];
        if !matches!(kind, b"eXIf" | b"tEXt" | b"iTXt" | b"zTXt" | b"tIME") {
            out.extend_from_slice(chunk);
        }
        if kind == b"IEND" {
            return Some(out);
        }
        pos = end;
    }
}

fn webp(d: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(d.len());
    out.extend_from_slice(&d[..12]);
    let total = (u32::from_le_bytes(d[4..8].try_into().ok()?) as usize).checked_add(8)?.min(d.len());
    let mut pos = 12;
    while pos + 8 <= total {
        let kind = &d[pos..pos + 4];
        let len = u32::from_le_bytes(d[pos + 4..pos + 8].try_into().ok()?) as usize;
        let end = pos.checked_add(8)?.checked_add(len)?.checked_add(len & 1)?;
        let chunk = d.get(pos..end.min(d.len()))?;
        if chunk.len() < 8 + len {
            return None;
        }
        match kind {
            b"EXIF" | b"XMP " => {}
            b"VP8X" if len >= 1 => {
                let s = out.len();
                out.extend_from_slice(chunk);
                out[s + 8] &= !0x0C; // Flags „hat EXIF“ und „hat XMP“ löschen
            }
            _ => out.extend_from_slice(chunk),
        }
        pos = end;
    }
    let size = u32::try_from(out.len() - 8).ok()?;
    out[4..8].copy_from_slice(&size.to_le_bytes());
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links() {
        assert_eq!(clean_links("https://www.instagram.com/reel/abc/?igsh=MWx1"), "https://www.instagram.com/reel/abc/");
        assert_eq!(clean_links("schau https://youtu.be/xyz?si=AbC&t=42 !"), "schau https://youtu.be/xyz?t=42 !");
        assert_eq!(clean_links("https://www.youtube.com/watch?v=1&si=x&pp=y"), "https://www.youtube.com/watch?v=1");
        assert_eq!(clean_links("https://open.spotify.com/track/1?si=abc"), "https://open.spotify.com/track/1");
        assert_eq!(clean_links("https://ex.de/a?utm_source=x&id=5&UTM_Medium=y#teil"), "https://ex.de/a?id=5#teil");
        assert_eq!(clean_links("(siehe https://ex.de/a?fbclid=1)."), "(siehe https://ex.de/a).");
        assert_eq!(clean_links("https://x.com/u/status/1?s=20&t=abc"), "https://x.com/u/status/1");
        // fremde Seiten: si/t/s bleiben
        assert_eq!(clean_links("https://shop.de/p?si=5&t=2&s=a"), "https://shop.de/p?si=5&t=2&s=a");
        // nichts zu tun: bytegleich, auch komische Kodierung
        let t = "https://ex.de/a?q=a%20b&&x=1 und https://ex.de/?";
        assert_eq!(clean_links(t), t);
        assert_eq!(clean_links("Kein Link hier: ?utm_source=x"), "Kein Link hier: ?utm_source=x");
        assert_eq!(clean_links("[Video](https://youtu.be/a?si=1)"), "[Video](https://youtu.be/a)");
    }

    fn seg(marker: u8, body: &[u8]) -> Vec<u8> {
        let mut v = vec![0xFF, marker];
        v.extend_from_slice(&((body.len() + 2) as u16).to_be_bytes());
        v.extend_from_slice(body);
        v
    }

    fn exif(orient: u16) -> Vec<u8> {
        // Exif mit Orientation + einem GPS-Zeiger (0x8825) im IFD0, little-endian
        let mut t = b"Exif\0\0II\x2a\0\x08\0\0\0".to_vec();
        t.extend_from_slice(&2u16.to_le_bytes());
        t.extend_from_slice(&[0x12, 0x01, 3, 0, 1, 0, 0, 0]);
        t.extend_from_slice(&orient.to_le_bytes());
        t.extend_from_slice(&[0, 0]);
        t.extend_from_slice(&[0x25, 0x88, 4, 0, 1, 0, 0, 0, 0x99, 0, 0, 0]);
        t.extend_from_slice(&[0, 0, 0, 0]);
        t.extend_from_slice(b"GPS 48.83N 10.09E");
        t
    }

    fn jpg(orient: u16) -> Vec<u8> {
        let mut v = vec![0xFF, 0xD8];
        v.extend(seg(0xE0, b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0"));
        v.extend(seg(0xE1, &exif(orient)));
        v.extend(seg(0xE1, b"http://ns.adobe.com/xap/1.0/\0<x:xmpmeta/>"));
        v.extend(seg(0xE2, b"ICC_PROFILE\0\x01\x01farben"));
        v.extend(seg(0xFE, b"Kommentar"));
        v.extend(seg(0xDB, &[0; 65]));
        v.extend(seg(0xDA, &[1, 1, 0, 0, 63, 0]));
        v.extend_from_slice(&[0x12, 0xFF, 0x00, 0x34, 0xFF, 0xD0, 0x56, 0xFF, 0xD9]);
        v.extend_from_slice(b"\xFF\xD8Vorschau mit GPS\xFF\xD9");
        v
    }

    #[test]
    fn jpeg_exif_weg_drehung_bleibt() {
        let Strip::Done(out) = strip_image(&jpg(6)) else { panic!("nicht bereinigt") };
        let find = |n: &[u8]| out.windows(n.len()).any(|w| w == n);
        assert!(!find(b"GPS"), "GPS noch drin");
        assert!(!find(b"xmpmeta") && !find(b"Kommentar") && !find(b"Vorschau"));
        assert!(find(b"JFIF") && find(b"ICC_PROFILE"));
        assert!(out.ends_with(&[0x56, 0xFF, 0xD9]), "Bilddaten müssen ganz bleiben");
        // Drehung: neuer Block mit Orientation 6
        let i = out.windows(6).position(|w| w == b"Exif\0\0").unwrap();
        assert_eq!(exif_orientation(&out[i + 6..]), Some(6));
        // nochmal bereinigen: nichts mehr zu tun
        assert_eq!(strip_image(&out), Strip::Clean);
    }

    #[test]
    fn jpeg_ohne_drehung_und_kaputt() {
        let Strip::Done(out) = strip_image(&jpg(1)) else { panic!() };
        assert!(!out.windows(4).any(|w| w == b"Exif"));
        let mut kaputt = jpg(1);
        kaputt.truncate(30);
        assert_eq!(strip_image(&kaputt), Strip::Broken);
        assert_eq!(strip_image(b"GIF89a...."), Strip::Unsupported);
    }

    fn chunk(kind: &[u8], data: &[u8]) -> Vec<u8> {
        let mut v = (data.len() as u32).to_be_bytes().to_vec();
        v.extend_from_slice(kind);
        v.extend_from_slice(data);
        v.extend_from_slice(&[0; 4]);
        v
    }

    #[test]
    fn png_text_weg() {
        let mut v = b"\x89PNG\r\n\x1a\n".to_vec();
        v.extend(chunk(b"IHDR", &[0; 13]));
        v.extend(chunk(b"eXIf", b"GPS"));
        v.extend(chunk(b"tEXt", b"Author\0Simon"));
        v.extend(chunk(b"IDAT", &[1, 2, 3]));
        v.extend(chunk(b"IEND", &[]));
        let Strip::Done(out) = strip_image(&v) else { panic!() };
        assert!(!out.windows(3).any(|w| w == b"GPS") && !out.windows(5).any(|w| w == b"Simon"));
        assert!(out.windows(4).any(|w| w == b"IDAT") && out.windows(4).any(|w| w == b"IEND"));
    }

    #[test]
    fn webp_exif_weg() {
        let ch = |k: &[u8], d: &[u8]| {
            let mut v = k.to_vec();
            v.extend_from_slice(&(d.len() as u32).to_le_bytes());
            v.extend_from_slice(d);
            if d.len() % 2 == 1 {
                v.push(0);
            }
            v
        };
        let mut body = b"WEBP".to_vec();
        body.extend(ch(b"VP8X", &[0x0C | 0x10, 0, 0, 0, 1, 0, 0, 1, 0, 0]));
        body.extend(ch(b"VP8 ", &[9, 9, 9]));
        body.extend(ch(b"EXIF", b"GPS!"));
        body.extend(ch(b"XMP ", b"<x/>"));
        let mut v = b"RIFF".to_vec();
        v.extend_from_slice(&(body.len() as u32).to_le_bytes());
        v.extend(body);
        let Strip::Done(out) = strip_image(&v) else { panic!() };
        assert!(!out.windows(4).any(|w| w == b"GPS!" || w == b"EXIF"));
        assert_eq!(out[20], 0x10, "VP8X-Flags");
        assert_eq!(u32::from_le_bytes(out[4..8].try_into().unwrap()) as usize, out.len() - 8);
    }
}
