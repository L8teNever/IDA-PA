//! Gruppenbild für Gruppen ohne eigenes Bild: die Mitglieder als runde Bilder bzw. Buchstaben, dicht in einen großen Kreis gepackt
//! (wie der Kreis-Collage-Generator). Die Anordnung passt sich der Anzahl an und ist je Gruppe fest (gleicher Seed = gleiches Bild).
//! Rechnet Schritt für Schritt wie groupav.py – auch den Zufall (`random.Random`, Mersenne-Twister), damit das SVG Byte für Byte gleich ist.
use base64::Engine;
use sha1::{Digest, Sha1};

use crate::util::{py_cos, py_hypot, py_sin, py_sum};

pub const SIZE: i64 = 100; // viewBox 100×100, großer Kreis r=50
pub const MAX_PEOPLE: usize = 8; // mehr wird im kleinen Profilbild unlesbar
const BG: &str = "#242629";
const GAP: f64 = 0.97; // kleiner Abstand zwischen den Kreisen, damit sie sich auf dem dunklen Grund abheben
const WEIGHTS: [f64; 3] = [0.8, 1.1, 1.45]; // S / M / L
const COLORS: [&str; 12] = ["#6366f1", "#8b5cf6", "#ec4899", "#f43f5e", "#f97316", "#f59e0b", "#10b981", "#14b8a6", "#06b6d4", "#3b82f6", "#84cc16", "#a855f7"];
const TAU: f64 = std::f64::consts::TAU;

/// Pythons `random.Random(int)`: MT19937, mit `init_by_array` aus den 32-Bit-Wörtern der Zahl.
struct Rng {
    mt: [u32; 624],
    idx: usize,
}

impl Rng {
    fn from_int(n: u64) -> Self {
        let mut key = vec![(n & 0xffff_ffff) as u32];
        if n >> 32 != 0 {
            key.push((n >> 32) as u32);
        }
        let mut r = Self { mt: [0; 624], idx: 624 };
        r.init_genrand(19_650_218);
        let (mut i, mut j) = (1usize, 0usize);
        for _ in 0..624.max(key.len()) {
            let prev = r.mt[i - 1] ^ (r.mt[i - 1] >> 30);
            r.mt[i] = (r.mt[i] ^ prev.wrapping_mul(1_664_525)).wrapping_add(key[j]).wrapping_add(j as u32);
            i += 1;
            j += 1;
            if i >= 624 {
                r.mt[0] = r.mt[623];
                i = 1;
            }
            if j >= key.len() {
                j = 0;
            }
        }
        for _ in 0..623 {
            let prev = r.mt[i - 1] ^ (r.mt[i - 1] >> 30);
            r.mt[i] = (r.mt[i] ^ prev.wrapping_mul(1_566_083_941)).wrapping_sub(i as u32);
            i += 1;
            if i >= 624 {
                r.mt[0] = r.mt[623];
                i = 1;
            }
        }
        r.mt[0] = 0x8000_0000;
        r.idx = 624;
        r
    }

    fn init_genrand(&mut self, s: u32) {
        self.mt[0] = s;
        for i in 1..624 {
            self.mt[i] = 1_812_433_253u32.wrapping_mul(self.mt[i - 1] ^ (self.mt[i - 1] >> 30)).wrapping_add(i as u32);
        }
    }

    fn next_u32(&mut self) -> u32 {
        if self.idx >= 624 {
            for k in 0..624 {
                let y = (self.mt[k] & 0x8000_0000) | (self.mt[(k + 1) % 624] & 0x7fff_ffff);
                let mut v = self.mt[(k + 397) % 624] ^ (y >> 1);
                if y & 1 != 0 {
                    v ^= 0x9908_b0df;
                }
                self.mt[k] = v;
            }
            self.idx = 0;
        }
        let mut y = self.mt[self.idx];
        self.idx += 1;
        y ^= y >> 11;
        y ^= (y << 7) & 0x9d2c_5680;
        y ^= (y << 15) & 0xefc6_0000;
        y ^= y >> 18;
        y
    }

    /// `random()`: 53 Bit
    fn random(&mut self) -> f64 {
        let a = f64::from(self.next_u32() >> 5);
        let b = f64::from(self.next_u32() >> 6);
        (a * 67_108_864.0 + b) * (1.0 / 9_007_199_254_740_992.0)
    }

    /// `_randbelow(n)` für kleine n
    fn below(&mut self, n: u32) -> u32 {
        let k = 32 - n.leading_zeros();
        loop {
            let r = self.next_u32() >> (32 - k);
            if r < n {
                return r;
            }
        }
    }
}

fn rng(seed: &str) -> Rng {
    let h = hex::encode(Sha1::digest(seed.as_bytes()));
    Rng::from_int(u64::from_str_radix(&h[..12], 16).unwrap_or(0))
}

/// Kreise (x, y, r) im Einheitskreis, ohne Überlappung. Die Physik schiebt Überlappungen auseinander und vergrößert die Kreise,
/// solange Platz ist; am Ende wird so skaliert, dass garantiert nichts überlappt oder über den Rand ragt.
pub fn pack(weights: &[f64], seed: &str) -> Vec<(f64, f64, f64)> {
    let n = weights.len();
    if n == 0 {
        return vec![];
    }
    if n == 1 {
        return vec![(0.0, 0.0, 1.0)];
    }
    let mut rnd = rng(seed);
    let mut order: Vec<usize> = (0..n).collect(); // große Kreise innen anfangen
    order.sort_by(|a, b| (-weights[*a]).partial_cmp(&(-weights[*b])).unwrap_or(std::cmp::Ordering::Equal));
    let ang0 = rnd.random() * TAU;
    let mut pos = vec![[0.0f64; 2]; n];
    for (k, &i) in order.iter().enumerate() {
        let (a, d) = (ang0 + k as f64 * 2.39996, 0.6 * ((k as f64 + 0.5) / n as f64).sqrt()); // Sonnenblumen-Spirale
        pos[i] = [d * py_cos(a), d * py_sin(a)];
    }
    let sumsq = py_sum(weights.iter().map(|w| w * w));
    let mut s = (0.75 / sumsq).sqrt();
    for _ in 0..600 {
        let mut worst = 0.0f64;
        for i in 0..n {
            for j in i + 1..n {
                let (dx, dy) = (pos[j][0] - pos[i][0], pos[j][1] - pos[i][1]);
                let mut d = py_hypot(&[dx, dy]);
                if d == 0.0 {
                    d = 1e-6;
                }
                let m = (weights[i] + weights[j]) * s - d;
                if m > 0.0 {
                    worst = worst.max(m);
                    let (ux, uy) = (dx / d, dy / d);
                    let wi = weights[j] / (weights[i] + weights[j]); // der kleinere Kreis weicht mehr aus
                    pos[i][0] -= ux * m * wi;
                    pos[i][1] -= uy * m * wi;
                    pos[j][0] += ux * m * (1.0 - wi);
                    pos[j][1] += uy * m * (1.0 - wi);
                }
            }
        }
        for i in 0..n {
            let d = py_hypot(&[pos[i][0], pos[i][1]]);
            let m = d + weights[i] * s - 1.0;
            if m > 0.0 {
                worst = worst.max(m);
                let f = if d > 1e-9 { (d - m) / d } else { 0.0 };
                pos[i][0] *= f;
                pos[i][1] *= f;
            } else {
                // leicht zur Mitte ziehen, damit der Haufen kompakt bleibt
                pos[i][0] *= 0.995;
                pos[i][1] *= 0.995;
            }
        }
        s *= if worst > 1e-4 { 0.997 } else { 1.004 };
    }
    // sicherer Maßstab aus den Endpositionen
    let mut best = (0..n).map(|i| (1.0 - py_hypot(&[pos[i][0], pos[i][1]])) / weights[i]).fold(f64::INFINITY, f64::min);
    for i in 0..n {
        for j in i + 1..n {
            best = best.min(py_hypot(&[pos[j][0] - pos[i][0], pos[j][1] - pos[i][1]]) / (weights[i] + weights[j]));
        }
    }
    best = best.max(0.01);
    // Haufen in die Mitte rücken und so weit vergrößern, wie der große Kreis es erlaubt
    let cx = py_sum(pos.iter().map(|p| p[0])) / n as f64;
    let cy = py_sum(pos.iter().map(|p| p[1])) / n as f64;
    let reach = (0..n).map(|i| py_hypot(&[pos[i][0] - cx, pos[i][1] - cy]) + weights[i] * best).fold(f64::NEG_INFINITY, f64::max);
    let mut k = if reach > 0.0 { 1.0 / reach } else { 1.0 };
    let (mut cx, mut cy) = (cx, cy);
    if (0..n).any(|i| py_hypot(&[pos[i][0] - cx, pos[i][1] - cy]) * k + weights[i] * best * k > 1.0 + 1e-9) {
        cx = 0.0;
        cy = 0.0;
        k = 1.0;
    }
    (0..n).map(|i| ((pos[i][0] - cx) * k, (pos[i][1] - cy) * k, weights[i] * best * k)).collect()
}

/// Erster Buchstabe oder erste Ziffer, groß; sonst „?“.
fn initial(name: &str) -> String {
    for ch in crate::util::py_strip(name).chars() {
        if crate::util::py_isalnum(ch) {
            return ch.to_uppercase().collect();
        }
    }
    "?".into()
}

fn color(key: &str) -> &'static str {
    let h = hex::encode(Sha1::digest(key.as_bytes()));
    COLORS[(u64::from_str_radix(&h[..8], 16).unwrap_or(0) % COLORS.len() as u64) as usize]
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

pub struct Member {
    pub key: String,
    pub name: String,
    pub img: Option<(Vec<u8>, String)>,
}

/// Mitglieder → SVG. Mitglieder ohne Bild bekommen ihren Buchstaben auf Farbe.
pub fn render(members: &[Member], seed: &str) -> Vec<u8> {
    let members = &members[..members.len().min(MAX_PEOPLE)];
    let weights: Vec<f64> = if members.len() > 1 {
        let mut rnd = rng(&format!("{seed}|w"));
        members.iter().map(|_| WEIGHTS[rnd.below(3) as usize]).collect()
    } else {
        vec![1.0; members.len()]
    };
    let circles = pack(&weights, seed);
    let (mut defs, mut body) = (String::new(), String::new());
    let half = SIZE as f64 / 2.0;
    for (k, ((x, y, r), m)) in circles.iter().zip(members).enumerate() {
        let (cx, cy, rr) = (half + x * half, half + y * half, r * half * if members.len() > 1 { GAP } else { 1.0 });
        defs += &format!("<clipPath id=\"c{k}\"><circle cx=\"{cx:.2}\" cy=\"{cy:.2}\" r=\"{rr:.2}\"/></clipPath>");
        if let Some((data, mime)) = &m.img {
            let href = format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(data));
            body += &format!(
                "<image x=\"{:.2}\" y=\"{:.2}\" width=\"{:.2}\" height=\"{:.2}\" preserveAspectRatio=\"xMidYMid slice\" clip-path=\"url(#c{k})\" href=\"{href}\"/>",
                cx - rr,
                cy - rr,
                2.0 * rr,
                2.0 * rr
            );
        } else {
            let key = if !m.key.is_empty() {
                m.key.clone()
            } else if !m.name.is_empty() {
                m.name.clone()
            } else {
                k.to_string()
            };
            body += &format!(
                "<circle cx=\"{cx:.2}\" cy=\"{cy:.2}\" r=\"{rr:.2}\" fill=\"{}\"/><text x=\"{cx:.2}\" y=\"{cy:.2}\" font-size=\"{:.2}\" text-anchor=\"middle\" dominant-baseline=\"central\" fill=\"#fff\" font-weight=\"700\" font-family=\"Fredoka, Nunito, 'Arial Rounded MT Bold', system-ui, sans-serif\">{}</text>",
                color(&key),
                rr * 1.05,
                xml_escape(&initial(&m.name))
            );
        }
    }
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {SIZE} {SIZE}\" width=\"{SIZE}\" height=\"{SIZE}\"><defs><clipPath id=\"o\"><circle cx=\"{half:?}\" cy=\"{half:?}\" r=\"{half:?}\"/></clipPath>{defs}</defs><g clip-path=\"url(#o)\"><rect width=\"{SIZE}\" height=\"{SIZE}\" fill=\"{BG}\"/>{body}</g></svg>"
    )
    .into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zufall_wie_python() {
        // random.Random(42).random() == 0.6394267984578837, random.Random(42).random() zweiter Wert 0.025010755222666936
        let mut r = Rng::from_int(42);
        assert_eq!(r.random(), 0.639_426_798_457_883_7);
        assert_eq!(r.random(), 0.025_010_755_222_666_936);
    }

    #[test]
    fn kreise_ohne_ueberlappung() {
        for n in 2..=8 {
            let w: Vec<f64> = (0..n).map(|i| WEIGHTS[i % 3]).collect();
            let c = pack(&w, "g");
            for (i, a) in c.iter().enumerate() {
                assert!(a.0.hypot(a.1) + a.2 <= 1.0 + 1e-9);
                for b in &c[i + 1..] {
                    assert!(py_hypot(&[a.0 - b.0, a.1 - b.1]) >= a.2 + b.2 - 1e-9);
                }
            }
        }
    }
}
