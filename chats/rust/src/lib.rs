use std::collections::HashMap;
use std::fmt::Write as _;
use std::slice;

const CONVO_GAP_S: f64 = 6.0 * 3600.0;
const FAST_TURN_MAX_S: f64 = 12.0 * 3600.0;
const MAX_REPLY_S: f64 = 48.0 * 3600.0;

#[derive(Clone, Debug)]
struct Msg {
    chat: String,
    id: String,
    ts: f64,
    at: String,
    mine: bool,
    reply_to: String,
}

#[derive(Default, Clone)]
struct Summary {
    avg_s: i64,
    median_s: i64,
    n: usize,
    slow: bool,
}

struct ChatRaw {
    total: usize,
    mine: usize,
    other: usize,
    starters_mine: usize,
    starters_other: usize,
    first_at: String,
    last_at: String,
    deltas_mine: Vec<f64>,
    deltas_other: Vec<f64>,
    slow_mine: Vec<f64>,
    slow_other: Vec<f64>,
    counts: HashMap<String, (usize, usize)>,
    c_deltas_mine: HashMap<String, Vec<f64>>,
    c_deltas_other: HashMap<String, Vec<f64>>,
    c_slow_mine: HashMap<String, Vec<f64>>,
    c_slow_other: HashMap<String, Vec<f64>>,
}

// ---------------- Math / Rounding (matches Python round()) ----------------

fn round_py(x: f64) -> i64 {
    let f = x.floor();
    let frac = x - f;
    if frac < 0.5 - 1e-12 {
        f as i64
    } else if frac > 0.5 + 1e-12 {
        (f + 1.0) as i64
    } else {
        let fi = f as i64;
        if fi % 2 == 0 { fi } else { fi + 1 }
    }
}

fn round_1(x: f64) -> f64 {
    let v = (x * 10.0).round();
    // Match Python round(x, 1) banker's rounding closely
    let f = (x * 10.0).floor();
    let frac = (x * 10.0) - f;
    let r = if frac < 0.5 - 1e-9 {
        f as i64
    } else if frac > 0.5 + 1e-9 {
        (f + 1.0) as i64
    } else {
        let _ = v;
        let fi = f as i64;
        if fi % 2 == 0 { fi } else { fi + 1 }
    };
    (r as f64) / 10.0
}

fn median_f64(vals: &mut [f64]) -> f64 {
    let n = vals.len();
    if n == 0 {
        return 0.0;
    }
    let mid = n / 2;
    vals.select_nth_unstable_by(mid, |a, b| a.total_cmp(b));
    let upper = vals[mid];
    if n % 2 == 1 {
        upper
    } else {
        let lower = vals[..mid]
            .iter()
            .copied()
            .fold(f64::NEG_INFINITY, f64::max);
        (lower + upper) * 0.5
    }
}

fn summarize(vals: &[f64], slow: bool) -> Option<Summary> {
    if vals.is_empty() {
        return None;
    }
    let sum: f64 = vals.iter().sum();
    let avg = round_py(sum / (vals.len() as f64));
    let mut copy = vals.to_vec();
    let med = round_py(median_f64(&mut copy));
    Some(Summary {
        avg_s: avg,
        median_s: med,
        n: vals.len(),
        slow,
    })
}

// ---------------- Fast ISO-8601 Timestamp Parser ----------------

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = y - if m <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn parse_digits(b: &[u8]) -> Option<i64> {
    if b.is_empty() {
        return None;
    }
    let mut v: i64 = 0;
    for &c in b {
        if !c.is_ascii_digit() {
            return None;
        }
        v = v * 10 + (c - b'0') as i64;
    }
    Some(v)
}

pub fn parse_iso_ts(s: &str) -> f64 {
    let b = s.trim().as_bytes();
    if b.len() < 10 {
        return 0.0;
    }
    if b[4] != b'-' || b[7] != b'-' {
        return 0.0;
    }
    let Some(year) = parse_digits(&b[0..4]) else { return 0.0; };
    let Some(month) = parse_digits(&b[5..7]) else { return 0.0; };
    let Some(day) = parse_digits(&b[8..10]) else { return 0.0; };
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return 0.0;
    }

    let mut hour = 0i64;
    let mut min = 0i64;
    let mut sec = 0i64;
    let mut frac = 0.0f64;
    let mut tz_off_s = 0i64;

    if b.len() > 10 {
        if b[10] != b'T' && b[10] != b't' && b[10] != b' ' {
            return 0.0;
        }
        let rest = &b[11..];
        if rest.len() < 5 || rest[2] != b':' {
            return 0.0;
        }
        let Some(h) = parse_digits(&rest[0..2]) else { return 0.0; };
        let Some(m) = parse_digits(&rest[3..5]) else { return 0.0; };
        hour = h;
        min = m;
        let mut pos = 5;
        if pos < rest.len() && rest[pos] == b':' {
            if pos + 3 > rest.len() {
                return 0.0;
            }
            let Some(sc) = parse_digits(&rest[pos + 1..pos + 3]) else { return 0.0; };
            sec = sc;
            pos += 3;
            if pos < rest.len() && (rest[pos] == b'.' || rest[pos] == b',') {
                pos += 1;
                let start = pos;
                while pos < rest.len() && rest[pos].is_ascii_digit() {
                    pos += 1;
                }
                if pos > start {
                    let mut denom = 1.0f64;
                    let mut num = 0.0f64;
                    for &c in &rest[start..pos.min(start + 9)] {
                        num = num * 10.0 + ((c - b'0') as f64);
                        denom *= 10.0;
                    }
                    frac = num / denom;
                }
            }
        }
        if pos < rest.len() {
            let tz = &rest[pos..];
            if tz == b"Z" || tz == b"z" {
                tz_off_s = 0;
            } else if (tz[0] == b'+' || tz[0] == b'-') && tz.len() >= 3 {
                let sign = if tz[0] == b'+' { 1 } else { -1 };
                let Some(th) = parse_digits(&tz[1..3]) else { return 0.0; };
                let tm = if tz.len() >= 6 && tz[3] == b':' {
                    parse_digits(&tz[4..6]).unwrap_or(0)
                } else if tz.len() >= 5 && tz[3].is_ascii_digit() {
                    parse_digits(&tz[3..5]).unwrap_or(0)
                } else {
                    0
                };
                tz_off_s = sign * (th * 3600 + tm * 60);
            } else {
                return 0.0;
            }
        }
    }
    if !(0..=23).contains(&hour) || !(0..=59).contains(&min) || !(0..=60).contains(&sec) {
        return 0.0;
    }
    let days = days_from_civil(year, month, day);
    let secs = days * 86400 + hour * 3600 + min * 60 + sec - tz_off_s;
    (secs as f64) + frac
}

// ---------------- Minimal Fast JSON Parser & Writer ----------------

struct JsonScanner<'a> {
    b: &'a [u8],
    pos: usize,
}

impl<'a> JsonScanner<'a> {
    fn new(b: &'a [u8]) -> Self {
        Self { b, pos: 0 }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.b.len() && matches!(self.b[self.pos], b' ' | b'\t' | b'\r' | b'\n') {
            self.pos += 1;
        }
    }

    fn parse_str(&mut self) -> Option<String> {
        self.skip_ws();
        if self.pos >= self.b.len() || self.b[self.pos] != b'"' {
            return None;
        }
        self.pos += 1;
        let start = self.pos;
        // Fast path: no escapes
        while self.pos < self.b.len() {
            let c = self.b[self.pos];
            if c == b'"' {
                let s = std::str::from_utf8(&self.b[start..self.pos]).ok()?.to_string();
                self.pos += 1;
                return Some(s);
            }
            if c == b'\\' {
                break;
            }
            self.pos += 1;
        }
        // Slow path: escapes present
        let mut out = String::from(std::str::from_utf8(&self.b[start..self.pos]).ok()?);
        while self.pos < self.b.len() {
            let c = self.b[self.pos];
            if c == b'"' {
                self.pos += 1;
                return Some(out);
            }
            if c == b'\\' {
                self.pos += 1;
                if self.pos >= self.b.len() {
                    return None;
                }
                let esc = self.b[self.pos];
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\x08'),
                    b'f' => out.push('\x0c'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        if self.pos + 4 > self.b.len() {
                            return None;
                        }
                        let hex = std::str::from_utf8(&self.b[self.pos..self.pos + 4]).ok()?;
                        let code = u16::from_str_radix(hex, 16).ok()?;
                        self.pos += 4;
                        if (0xD800..=0xDBFF).contains(&code)
                            && self.pos + 6 <= self.b.len()
                            && self.b[self.pos] == b'\\'
                            && self.b[self.pos + 1] == b'u'
                        {
                            let hex2 = std::str::from_utf8(&self.b[self.pos + 2..self.pos + 6]).ok()?;
                            let low = u16::from_str_radix(hex2, 16).ok()?;
                            if (0xDC00..=0xDFFF).contains(&low) {
                                self.pos += 6;
                                let cp = 0x10000 + (((code as u32 - 0xD800) << 10) | (low as u32 - 0xDC00));
                                if let Some(ch) = char::from_u32(cp) {
                                    out.push(ch);
                                }
                                continue;
                            }
                        }
                        if let Some(ch) = char::from_u32(code as u32) {
                            out.push(ch);
                        }
                    }
                    _ => out.push(esc as char),
                }
            } else {
                let ch_start = self.pos;
                self.pos += 1;
                while self.pos < self.b.len() && self.b[self.pos] != b'"' && self.b[self.pos] != b'\\' {
                    self.pos += 1;
                }
                out.push_str(std::str::from_utf8(&self.b[ch_start..self.pos]).ok()?);
            }
        }
        None
    }

    fn parse_bool(&mut self) -> Option<bool> {
        self.skip_ws();
        if self.b[self.pos..].starts_with(b"true") {
            self.pos += 4;
            Some(true)
        } else if self.b[self.pos..].starts_with(b"false") {
            self.pos += 5;
            Some(false)
        } else {
            None
        }
    }

    fn skip_value(&mut self) -> bool {
        self.skip_ws();
        if self.pos >= self.b.len() {
            return false;
        }
        match self.b[self.pos] {
            b'"' => self.parse_str().is_some(),
            b'{' => {
                self.pos += 1;
                self.skip_ws();
                if self.pos < self.b.len() && self.b[self.pos] == b'}' {
                    self.pos += 1;
                    return true;
                }
                loop {
                    if self.parse_str().is_none() {
                        return false;
                    }
                    self.skip_ws();
                    if self.pos >= self.b.len() || self.b[self.pos] != b':' {
                        return false;
                    }
                    self.pos += 1;
                    if !self.skip_value() {
                        return false;
                    }
                    self.skip_ws();
                    if self.pos >= self.b.len() {
                        return false;
                    }
                    if self.b[self.pos] == b'}' {
                        self.pos += 1;
                        return true;
                    }
                    if self.b[self.pos] != b',' {
                        return false;
                    }
                    self.pos += 1;
                }
            }
            b'[' => {
                self.pos += 1;
                self.skip_ws();
                if self.pos < self.b.len() && self.b[self.pos] == b']' {
                    self.pos += 1;
                    return true;
                }
                loop {
                    if !self.skip_value() {
                        return false;
                    }
                    self.skip_ws();
                    if self.pos >= self.b.len() {
                        return false;
                    }
                    if self.b[self.pos] == b']' {
                        self.pos += 1;
                        return true;
                    }
                    if self.b[self.pos] != b',' {
                        return false;
                    }
                    self.pos += 1;
                }
            }
            b't' => {
                if self.b[self.pos..].starts_with(b"true") {
                    self.pos += 4;
                    true
                } else {
                    false
                }
            }
            b'f' => {
                if self.b[self.pos..].starts_with(b"false") {
                    self.pos += 5;
                    true
                } else {
                    false
                }
            }
            b'n' => {
                if self.b[self.pos..].starts_with(b"null") {
                    self.pos += 4;
                    true
                } else {
                    false
                }
            }
            b'-' | b'0'..=b'9' => {
                while self.pos < self.b.len()
                    && matches!(self.b[self.pos], b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9')
                {
                    self.pos += 1;
                }
                true
            }
            _ => false,
        }
    }

    fn parse_files_all_snap(&mut self) -> Option<bool> {
        self.skip_ws();
        if self.pos >= self.b.len() || self.b[self.pos] != b'[' {
            return None;
        }
        self.pos += 1;
        self.skip_ws();
        if self.pos < self.b.len() && self.b[self.pos] == b']' {
            self.pos += 1;
            return Some(true);
        }
        let mut all_snap = true;
        loop {
            self.skip_ws();
            if self.pos < self.b.len() && self.b[self.pos] == b'{' {
                self.pos += 1;
                self.skip_ws();
                let mut fname = String::new();
                if self.pos < self.b.len() && self.b[self.pos] == b'}' {
                    self.pos += 1;
                } else {
                    loop {
                        let k = self.parse_str()?;
                        self.skip_ws();
                        if self.pos >= self.b.len() || self.b[self.pos] != b':' {
                            return None;
                        }
                        self.pos += 1;
                        if k == "name" || k == "fileName" {
                            self.skip_ws();
                            if self.pos < self.b.len() && self.b[self.pos] == b'"' {
                                fname = self.parse_str()?;
                            } else if !self.skip_value() {
                                return None;
                            }
                        } else if !self.skip_value() {
                            return None;
                        }
                        self.skip_ws();
                        if self.pos >= self.b.len() {
                            return None;
                        }
                        if self.b[self.pos] == b'}' {
                            self.pos += 1;
                            break;
                        }
                        if self.b[self.pos] != b',' {
                            return None;
                        }
                        self.pos += 1;
                    }
                }
                if !fname.to_ascii_uppercase().starts_with("SNAP-") {
                    all_snap = false;
                }
            } else if !self.skip_value() {
                return None;
            }
            self.skip_ws();
            if self.pos >= self.b.len() {
                return None;
            }
            if self.b[self.pos] == b']' {
                self.pos += 1;
                return Some(all_snap);
            }
            if self.b[self.pos] != b',' {
                return None;
            }
            self.pos += 1;
        }
    }
}

fn parse_kept_msg(sub_fallback: &str, json_bytes: &[u8]) -> Option<Msg> {
    let mut sc = JsonScanner::new(json_bytes);
    sc.skip_ws();
    if sc.pos >= sc.b.len() || sc.b[sc.pos] != b'{' {
        return None;
    }
    sc.pos += 1;
    sc.skip_ws();
    if sc.pos < sc.b.len() && sc.b[sc.pos] == b'}' {
        return None;
    }

    let mut id = String::new();
    let mut at = String::new();
    let mut chat = String::new();
    let mut reply_to = String::new();
    let mut mtype = String::new();
    let mut text = String::new();
    let mut mine = false;
    let mut sys = false;
    let mut deleted = false;
    let mut snap = false;
    let mut files_all_snap = true;

    loop {
        let k = sc.parse_str()?;
        sc.skip_ws();
        if sc.pos >= sc.b.len() || sc.b[sc.pos] != b':' {
            return None;
        }
        sc.pos += 1;
        sc.skip_ws();
        match k.as_str() {
            "id" => {
                if sc.pos < sc.b.len() && sc.b[sc.pos] == b'"' {
                    id = sc.parse_str()?;
                } else if !sc.skip_value() {
                    return None;
                }
            }
            "at" => {
                if sc.pos < sc.b.len() && sc.b[sc.pos] == b'"' {
                    at = sc.parse_str()?;
                } else if !sc.skip_value() {
                    return None;
                }
            }
            "chat" => {
                if sc.pos < sc.b.len() && sc.b[sc.pos] == b'"' {
                    chat = sc.parse_str()?;
                } else if !sc.skip_value() {
                    return None;
                }
            }
            "reply_to" => {
                if sc.pos < sc.b.len() && sc.b[sc.pos] == b'"' {
                    reply_to = sc.parse_str()?;
                } else if !sc.skip_value() {
                    return None;
                }
            }
            "type" => {
                if sc.pos < sc.b.len() && sc.b[sc.pos] == b'"' {
                    mtype = sc.parse_str()?;
                } else if !sc.skip_value() {
                    return None;
                }
            }
            "text" => {
                if sc.pos < sc.b.len() && sc.b[sc.pos] == b'"' {
                    text = sc.parse_str()?;
                } else if !sc.skip_value() {
                    return None;
                }
            }
            "mine" => {
                if let Some(b) = sc.parse_bool() {
                    mine = b;
                } else if !sc.skip_value() {
                    return None;
                }
            }
            "sys" => {
                if let Some(b) = sc.parse_bool() {
                    sys = b;
                } else if !sc.skip_value() {
                    return None;
                }
            }
            "deleted" => {
                if let Some(b) = sc.parse_bool() {
                    deleted = b;
                } else if !sc.skip_value() {
                    return None;
                }
            }
            "snap" => {
                if let Some(b) = sc.parse_bool() {
                    snap = b;
                } else if !sc.skip_value() {
                    return None;
                }
            }
            "files" => {
                if sc.pos < sc.b.len() && sc.b[sc.pos] == b'[' {
                    files_all_snap = sc.parse_files_all_snap()?;
                } else if !sc.skip_value() {
                    return None;
                }
            }
            _ => {
                if !sc.skip_value() {
                    return None;
                }
            }
        }
        sc.skip_ws();
        if sc.pos >= sc.b.len() {
            return None;
        }
        if sc.b[sc.pos] == b'}' {
            break;
        }
        if sc.b[sc.pos] != b',' {
            return None;
        }
        sc.pos += 1;
    }

    if sys || deleted || snap {
        return None;
    }
    let up = mtype.to_ascii_uppercase();
    if up == "NOTICE" {
        return None;
    }
    if (up == "IMAGE" || up == "VIDEO") && text.trim().is_empty() && files_all_snap {
        return None;
    }
    let sub = if chat.is_empty() {
        sub_fallback.to_string()
    } else {
        chat
    };
    if sub.is_empty() || id.is_empty() {
        return None;
    }
    let ts = parse_iso_ts(&at);
    if ts <= 0.0 {
        return None;
    }
    Some(Msg {
        chat: sub,
        id,
        ts,
        at,
        mine,
        reply_to,
    })
}

fn push_json_str(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn push_summary(out: &mut String, s: Option<&Summary>) {
    match s {
        None => out.push_str("null"),
        Some(v) => {
            let _ = write!(
                out,
                "{{\"avg_s\":{},\"median_s\":{},\"n\":{},\"slow\":{}}}",
                v.avg_s,
                v.median_s,
                v.n,
                if v.slow { "true" } else { "false" }
            );
        }
    }
}

// ---------------- Core Computation Engine ----------------

fn compute_raw(rows: &[Msg], members: &[String]) -> ChatRaw {
    let total = rows.len();
    let mut mine_count = 0usize;
    let mut by_id: HashMap<(&str, &str), (bool, f64)> = HashMap::with_capacity(total);
    for r in rows {
        if r.mine {
            mine_count += 1;
        }
        by_id.insert((r.chat.as_str(), r.id.as_str()), (r.mine, r.ts));
    }
    let other_count = total - mine_count;

    let mut starters_mine = 0usize;
    let mut starters_other = 0usize;
    let mut prev_ts: Option<f64> = None;

    // Antwortzeiten pro Netzwerk-Chat: im zusammengeführten Chat zählt eine Instagram-Nachricht nicht als Antwort auf einen Snap.
    // chat → (Seite, Beginn des Zugs, letzte Nachricht des Zugs)
    let mut turns: HashMap<&str, (bool, f64, f64)> = HashMap::with_capacity(members.len().max(1));

    let mut deltas_mine = Vec::new();
    let mut deltas_other = Vec::new();
    let mut slow_mine = Vec::new();
    let mut slow_other = Vec::new();

    let mut counts: HashMap<String, (usize, usize)> = HashMap::with_capacity(members.len().max(1));
    for m in members {
        counts.insert(m.clone(), (0, 0));
    }
    let mut c_deltas_mine: HashMap<String, Vec<f64>> = HashMap::new();
    let mut c_deltas_other: HashMap<String, Vec<f64>> = HashMap::new();
    let mut c_slow_mine: HashMap<String, Vec<f64>> = HashMap::new();
    let mut c_slow_other: HashMap<String, Vec<f64>> = HashMap::new();

    for r in rows {
        let pair = counts.entry(r.chat.clone()).or_insert((0, 0));
        if r.mine {
            pair.0 += 1;
        } else {
            pair.1 += 1;
        }

        if prev_ts.map_or(true, |p| (r.ts - p) >= CONVO_GAP_S) {
            if r.mine {
                starters_mine += 1;
            } else {
                starters_other += 1;
            }
        }
        prev_ts = Some(r.ts);

        let mut explicit_dt: Option<f64> = None;
        if !r.reply_to.is_empty() {
            if let Some(&(q_mine, q_ts)) = by_id.get(&(r.chat.as_str(), r.reply_to.as_str())) {
                let d = r.ts - q_ts;
                if q_mine != r.mine && (0.0..=MAX_REPLY_S).contains(&d) {
                    explicit_dt = Some(d);
                }
            }
        }

        match turns.get_mut(r.chat.as_str()) {
            None => {
                turns.insert(r.chat.as_str(), (r.mine, r.ts, r.ts));
            }
            Some(t) if t.0 == r.mine => {
                if r.ts - t.2 >= CONVO_GAP_S {
                    t.1 = r.ts;
                }
                t.2 = r.ts;
            }
            Some(t) => {
                let (turn_start, turn_last) = (t.1, t.2);
                *t = (r.mine, r.ts, r.ts);
                let dt = r.ts - turn_start;
                let gap_since_last = r.ts - turn_last;
                if gap_since_last < CONVO_GAP_S && (0.0..=FAST_TURN_MAX_S).contains(&dt) {
                    if r.mine {
                        deltas_mine.push(dt);
                        c_deltas_mine.entry(r.chat.clone()).or_default().push(dt);
                    } else {
                        deltas_other.push(dt);
                        c_deltas_other.entry(r.chat.clone()).or_default().push(dt);
                    }
                } else if let Some(edt) = explicit_dt {
                    if r.mine {
                        deltas_mine.push(edt);
                        c_deltas_mine.entry(r.chat.clone()).or_default().push(edt);
                    } else {
                        deltas_other.push(edt);
                        c_deltas_other.entry(r.chat.clone()).or_default().push(edt);
                    }
                } else if (0.0..=MAX_REPLY_S).contains(&dt) {
                    if r.mine {
                        slow_mine.push(dt);
                        c_slow_mine.entry(r.chat.clone()).or_default().push(dt);
                    } else {
                        slow_other.push(dt);
                        c_slow_other.entry(r.chat.clone()).or_default().push(dt);
                    }
                }
            }
        }
    }

    ChatRaw {
        total,
        mine: mine_count,
        other: other_count,
        starters_mine,
        starters_other,
        first_at: rows.first().map(|r| r.at.clone()).unwrap_or_default(),
        last_at: rows.last().map(|r| r.at.clone()).unwrap_or_default(),
        deltas_mine,
        deltas_other,
        slow_mine,
        slow_other,
        counts,
        c_deltas_mine,
        c_deltas_other,
        c_slow_mine,
        c_slow_other,
    }
}

fn format_chat_stats_json(raw: &ChatRaw, members: &[String]) -> String {
    let total = raw.total;
    let mine_pct = if total > 0 {
        round_1((raw.mine as f64) / (total as f64) * 100.0)
    } else {
        0.0
    };
    let other_pct = if total > 0 { round_1(100.0 - mine_pct) } else { 0.0 };

    let use_mine = if !raw.deltas_mine.is_empty() {
        &raw.deltas_mine
    } else {
        &raw.slow_mine
    };
    let use_other = if !raw.deltas_other.is_empty() {
        &raw.deltas_other
    } else {
        &raw.slow_other
    };
    let rep_mine = summarize(use_mine, raw.deltas_mine.is_empty() && !raw.slow_mine.is_empty());
    let rep_other = summarize(use_other, raw.deltas_other.is_empty() && !raw.slow_other.is_empty());

    let s_total = raw.starters_mine + raw.starters_other;
    let s_mine_pct = if s_total > 0 {
        round_1((raw.starters_mine as f64) / (s_total as f64) * 100.0)
    } else {
        0.0
    };
    let s_other_pct = if s_total > 0 { round_1(100.0 - s_mine_pct) } else { 0.0 };

    let mut out = String::with_capacity(1024);
    let _ = write!(
        out,
        "{{\"supported\":true,\"total\":{},\"mine\":{},\"other\":{},\"mine_pct\":{:.1},\"other_pct\":{:.1},\"reply_mine\":",
        total, raw.mine, raw.other, mine_pct, other_pct
    );
    push_summary(&mut out, rep_mine.as_ref());
    out.push_str(",\"reply_other\":");
    push_summary(&mut out, rep_other.as_ref());
    let _ = write!(
        out,
        ",\"starters\":{{\"mine\":{},\"other\":{},\"total\":{},\"mine_pct\":{:.1},\"other_pct\":{:.1},\"gap_hours\":{}}},\"first_at\":",
        raw.starters_mine,
        raw.starters_other,
        s_total,
        s_mine_pct,
        s_other_pct,
        (CONVO_GAP_S as i64) / 3600
    );
    push_json_str(&mut out, &raw.first_at);
    out.push_str(",\"last_at\":");
    push_json_str(&mut out, &raw.last_at);
    out.push_str(",\"by_chat\":[");

    for (idx, c) in members.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        let (mn, on) = raw.counts.get(c).copied().unwrap_or((0, 0));
        let ct = mn + on;
        let cmp = if ct > 0 {
            round_1((mn as f64) / (ct as f64) * 100.0)
        } else {
            0.0
        };
        let cop = if ct > 0 { round_1(100.0 - cmp) } else { 0.0 };
        let sp = if total > 0 {
            round_1((ct as f64) / (total as f64) * 100.0)
        } else {
            0.0
        };
        let dm = raw.c_deltas_mine.get(c).map(Vec::as_slice).unwrap_or(&[]);
        let sm = raw.c_slow_mine.get(c).map(Vec::as_slice).unwrap_or(&[]);
        let d_o = raw.c_deltas_other.get(c).map(Vec::as_slice).unwrap_or(&[]);
        let s_o = raw.c_slow_other.get(c).map(Vec::as_slice).unwrap_or(&[]);
        let rm = summarize(if !dm.is_empty() { dm } else { sm }, dm.is_empty() && !sm.is_empty());
        let ro = summarize(if !d_o.is_empty() { d_o } else { s_o }, d_o.is_empty() && !s_o.is_empty());

        out.push_str("{\"chat\":");
        push_json_str(&mut out, c);
        let _ = write!(
            out,
            ",\"total\":{},\"mine\":{},\"other\":{},\"mine_pct\":{:.1},\"other_pct\":{:.1},\"share_pct\":{:.1},\"reply_mine\":",
            ct, mn, on, cmp, cop, sp
        );
        push_summary(&mut out, rm.as_ref());
        out.push_str(",\"reply_other\":");
        push_summary(&mut out, ro.as_ref());
        out.push('}');
    }
    out.push_str("]}");
    out
}

// ---------------- Binary Reader / Writer Helpers ----------------

struct Reader<'a> {
    b: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(b: &'a [u8]) -> Self {
        Self { b, pos: 0 }
    }

    fn u8(&mut self) -> Option<u8> {
        if self.pos >= self.b.len() {
            return None;
        }
        let v = self.b[self.pos];
        self.pos += 1;
        Some(v)
    }

    fn u32(&mut self) -> Option<u32> {
        if self.pos + 4 > self.b.len() {
            return None;
        }
        let v = u32::from_le_bytes(self.b[self.pos..self.pos + 4].try_into().ok()?);
        self.pos += 4;
        Some(v)
    }

    fn u64(&mut self) -> Option<u64> {
        if self.pos + 8 > self.b.len() {
            return None;
        }
        let v = u64::from_le_bytes(self.b[self.pos..self.pos + 8].try_into().ok()?);
        self.pos += 8;
        Some(v)
    }

    fn f64(&mut self) -> Option<f64> {
        if self.pos + 8 > self.b.len() {
            return None;
        }
        let v = f64::from_le_bytes(self.b[self.pos..self.pos + 8].try_into().ok()?);
        self.pos += 8;
        Some(v)
    }

    fn bytes(&mut self) -> Option<&'a [u8]> {
        let len = self.u32()? as usize;
        if self.pos + len > self.b.len() {
            return None;
        }
        let s = &self.b[self.pos..self.pos + len];
        self.pos += len;
        Some(s)
    }

    fn str(&mut self) -> Option<String> {
        let b = self.bytes()?;
        Some(String::from_utf8_lossy(b).into_owned())
    }

    fn f64_vec(&mut self) -> Option<Vec<f64>> {
        let len = self.u32()? as usize;
        if self.pos + len * 8 > self.b.len() {
            return None;
        }
        let mut out = Vec::with_capacity(len);
        for _ in 0..len {
            out.push(self.f64()?);
        }
        Some(out)
    }
}

fn write_str(buf: &mut Vec<u8>, s: &str) {
    let b = s.as_bytes();
    buf.extend_from_slice(&(b.len() as u32).to_le_bytes());
    buf.extend_from_slice(b);
}

fn write_f64_slice(buf: &mut Vec<u8>, v: &[f64]) {
    buf.extend_from_slice(&(v.len() as u32).to_le_bytes());
    for &x in v {
        buf.extend_from_slice(&x.to_le_bytes());
    }
}

fn encode_raw_blob(raw: &ChatRaw, members: &[String]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(256);
    buf.push(1u8); // version 1
    buf.extend_from_slice(&(raw.total as u64).to_le_bytes());
    buf.extend_from_slice(&(raw.mine as u64).to_le_bytes());
    buf.extend_from_slice(&(raw.other as u64).to_le_bytes());
    buf.extend_from_slice(&(raw.starters_mine as u64).to_le_bytes());
    buf.extend_from_slice(&(raw.starters_other as u64).to_le_bytes());
    write_str(&mut buf, &raw.first_at);
    write_str(&mut buf, &raw.last_at);
    write_f64_slice(&mut buf, &raw.deltas_mine);
    write_f64_slice(&mut buf, &raw.deltas_other);
    write_f64_slice(&mut buf, &raw.slow_mine);
    write_f64_slice(&mut buf, &raw.slow_other);

    let mut subs: Vec<String> = members.to_vec();
    for k in raw.counts.keys() {
        if !subs.contains(k) {
            subs.push(k.clone());
        }
    }
    buf.extend_from_slice(&(subs.len() as u32).to_le_bytes());
    for sub in subs {
        write_str(&mut buf, &sub);
        let (mn, on) = raw.counts.get(&sub).copied().unwrap_or((0, 0));
        buf.extend_from_slice(&(mn as u64).to_le_bytes());
        buf.extend_from_slice(&(on as u64).to_le_bytes());
        write_f64_slice(&mut buf, raw.c_deltas_mine.get(&sub).map(Vec::as_slice).unwrap_or(&[]));
        write_f64_slice(&mut buf, raw.c_deltas_other.get(&sub).map(Vec::as_slice).unwrap_or(&[]));
        write_f64_slice(&mut buf, raw.c_slow_mine.get(&sub).map(Vec::as_slice).unwrap_or(&[]));
        write_f64_slice(&mut buf, raw.c_slow_other.get(&sub).map(Vec::as_slice).unwrap_or(&[]));
    }
    buf
}

pub fn compute_from_wire(input: &[u8]) -> Option<Vec<u8>> {
    let mut rd = Reader::new(input);
    let m_count = rd.u32()? as usize;
    let mut members = Vec::with_capacity(m_count);
    for _ in 0..m_count {
        members.push(rd.str()?);
    }

    let kept_count = rd.u32()? as usize;
    let msg_count = rd.u32()? as usize;
    let mut map: HashMap<(String, String), Msg> = HashMap::with_capacity(kept_count.max(msg_count));

    for _ in 0..kept_count {
        let sub = rd.str()?;
        let js = rd.bytes()?;
        if let Some(m) = parse_kept_msg(&sub, js) {
            map.insert((m.chat.clone(), m.id.clone()), m);
        }
    }

    for _ in 0..msg_count {
        let chat = rd.str()?;
        let id = rd.str()?;
        let ts = rd.f64()?;
        let at = rd.str()?;
        let mine = rd.u8()? != 0;
        let reply_to = rd.str()?;
        if ts <= 0.0 || chat.is_empty() || id.is_empty() {
            continue;
        }
        map.entry((chat.clone(), id.clone())).or_insert(Msg {
            chat,
            id,
            ts,
            at,
            mine,
            reply_to,
        });
    }

    let mut rows: Vec<Msg> = map.into_values().collect();
    rows.sort_by(|a, b| {
        a.ts.total_cmp(&b.ts)
            .then_with(|| a.chat.cmp(&b.chat))
            .then_with(|| a.id.cmp(&b.id))
    });

    let raw = compute_raw(&rows, &members);
    let json = format_chat_stats_json(&raw, &members);
    let blob = encode_raw_blob(&raw, &members);

    let jb = json.as_bytes();
    let mut out = Vec::with_capacity(4 + jb.len() + blob.len());
    out.extend_from_slice(&(jb.len() as u32).to_le_bytes());
    out.extend_from_slice(jb);
    out.extend_from_slice(&blob);
    Some(out)
}

#[derive(Default)]
struct NetBucket {
    mine: usize,
    other: usize,
    dm: Vec<f64>,
    sm: Vec<f64>,
    d_o: Vec<f64>,
    s_o: Vec<f64>,
}

struct OverviewChat {
    id: String,
    title: String,
    network: String,
    total: usize,
    mine: usize,
    other: usize,
    reply_mine: Option<Summary>,
    reply_other: Option<Summary>,
}

pub fn overview_from_wire(input: &[u8]) -> Option<Vec<u8>> {
    let mut rd = Reader::new(input);
    let unit_count = rd.u32()? as usize;

    let mut total = 0usize;
    let mut mine = 0usize;
    let mut other = 0usize;
    let mut starters_mine = 0usize;
    let mut starters_other = 0usize;
    let mut first_at = String::new();
    let mut last_at = String::new();
    let mut deltas_mine = Vec::new();
    let mut deltas_other = Vec::new();
    let mut slow_mine = Vec::new();
    let mut slow_other = Vec::new();

    let mut net_buckets: HashMap<String, NetBucket> = HashMap::new();
    let mut chat_list: Vec<OverviewChat> = Vec::with_capacity(unit_count);

    for _ in 0..unit_count {
        let uid = rd.str()?;
        let title = rd.str()?;
        let unit_net = rd.str()?;
        let sub_net_count = rd.u32()? as usize;
        let mut sub_nets: HashMap<String, String> = HashMap::with_capacity(sub_net_count);
        for _ in 0..sub_net_count {
            let sid = rd.str()?;
            let snk = rd.str()?;
            sub_nets.insert(sid, snk);
        }
        let blob = rd.bytes()?;
        let mut br = Reader::new(blob);
        let ver = br.u8()?;
        if ver != 1 {
            return None;
        }
        let u_total = br.u64()? as usize;
        let u_mine = br.u64()? as usize;
        let u_other = br.u64()? as usize;
        let u_sm = br.u64()? as usize;
        let u_so = br.u64()? as usize;
        let u_first = br.str()?;
        let u_last = br.str()?;
        let u_dm = br.f64_vec()?;
        let u_do = br.f64_vec()?;
        let u_slow_m = br.f64_vec()?;
        let u_slow_o = br.f64_vec()?;

        total += u_total;
        mine += u_mine;
        other += u_other;
        starters_mine += u_sm;
        starters_other += u_so;
        if !u_first.is_empty() && (first_at.is_empty() || u_first < first_at) {
            first_at = u_first;
        }
        if !u_last.is_empty() && (last_at.is_empty() || u_last > last_at) {
            last_at = u_last;
        }

        let r_mine = summarize(
            if !u_dm.is_empty() { &u_dm } else { &u_slow_m },
            u_dm.is_empty() && !u_slow_m.is_empty(),
        );
        let r_other = summarize(
            if !u_do.is_empty() { &u_do } else { &u_slow_o },
            u_do.is_empty() && !u_slow_o.is_empty(),
        );

        deltas_mine.extend_from_slice(&u_dm);
        deltas_other.extend_from_slice(&u_do);
        slow_mine.extend_from_slice(&u_slow_m);
        slow_other.extend_from_slice(&u_slow_o);

        chat_list.push(OverviewChat {
            id: uid,
            title: if title.is_empty() { "Chat".to_string() } else { title },
            network: unit_net,
            total: u_total,
            mine: u_mine,
            other: u_other,
            reply_mine: r_mine,
            reply_other: r_other,
        });

        let sub_n = br.u32()? as usize;
        for _ in 0..sub_n {
            let sid = br.str()?;
            let mn = br.u64()? as usize;
            let on = br.u64()? as usize;
            let s_dm = br.f64_vec()?;
            let s_do = br.f64_vec()?;
            let s_sm = br.f64_vec()?;
            let s_so = br.f64_vec()?;
            if mn + on == 0 {
                continue;
            }
            let nk = sub_nets
                .get(&sid)
                .filter(|s| !s.is_empty())
                .cloned()
                .unwrap_or_else(|| "chat".to_string());
            let b = net_buckets.entry(nk).or_default();
            b.mine += mn;
            b.other += on;
            b.dm.extend_from_slice(&s_dm);
            b.sm.extend_from_slice(&s_sm);
            b.d_o.extend_from_slice(&s_do);
            b.s_o.extend_from_slice(&s_so);
        }
    }

    let mine_pct = if total > 0 {
        round_1((mine as f64) / (total as f64) * 100.0)
    } else {
        0.0
    };
    let other_pct = if total > 0 { round_1(100.0 - mine_pct) } else { 0.0 };
    let s_total = starters_mine + starters_other;
    let s_mine_pct = if s_total > 0 {
        round_1((starters_mine as f64) / (s_total as f64) * 100.0)
    } else {
        0.0
    };
    let s_other_pct = if s_total > 0 { round_1(100.0 - s_mine_pct) } else { 0.0 };

    let mut nets: Vec<(String, NetBucket)> = net_buckets.into_iter().collect();
    nets.sort_by(|a, b| {
        let ta = a.1.mine + a.1.other;
        let tb = b.1.mine + b.1.other;
        tb.cmp(&ta).then_with(|| a.0.cmp(&b.0))
    });

    chat_list.sort_by(|a, b| b.total.cmp(&a.total).then_with(|| a.id.cmp(&b.id)));

    let rep_m = summarize(
        if !deltas_mine.is_empty() { &deltas_mine } else { &slow_mine },
        deltas_mine.is_empty() && !slow_mine.is_empty(),
    );
    let rep_o = summarize(
        if !deltas_other.is_empty() { &deltas_other } else { &slow_other },
        deltas_other.is_empty() && !slow_other.is_empty(),
    );

    let mut out = String::with_capacity(2048);
    let _ = write!(
        out,
        "{{\"chats\":{},\"total\":{},\"mine\":{},\"other\":{},\"mine_pct\":{:.1},\"other_pct\":{:.1},\"reply_mine\":",
        unit_count, total, mine, other, mine_pct, other_pct
    );
    push_summary(&mut out, rep_m.as_ref());
    out.push_str(",\"reply_other\":");
    push_summary(&mut out, rep_o.as_ref());
    let _ = write!(
        out,
        ",\"starters\":{{\"mine\":{},\"other\":{},\"total\":{},\"mine_pct\":{:.1},\"other_pct\":{:.1},\"gap_hours\":{}}},\"by_network\":[",
        starters_mine,
        starters_other,
        s_total,
        s_mine_pct,
        s_other_pct,
        (CONVO_GAP_S as i64) / 3600
    );

    for (idx, (nk, b)) in nets.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        let nt = b.mine + b.other;
        let mp = if nt > 0 {
            round_1((b.mine as f64) / (nt as f64) * 100.0)
        } else {
            0.0
        };
        let op = if nt > 0 { round_1(100.0 - mp) } else { 0.0 };
        let sp = if total > 0 {
            round_1((nt as f64) / (total as f64) * 100.0)
        } else {
            0.0
        };
        let nrm = summarize(
            if !b.dm.is_empty() { &b.dm } else { &b.sm },
            b.dm.is_empty() && !b.sm.is_empty(),
        );
        let nro = summarize(
            if !b.d_o.is_empty() { &b.d_o } else { &b.s_o },
            b.d_o.is_empty() && !b.s_o.is_empty(),
        );
        out.push_str("{\"network\":");
        push_json_str(&mut out, nk);
        let _ = write!(
            out,
            ",\"total\":{},\"mine\":{},\"other\":{},\"mine_pct\":{:.1},\"other_pct\":{:.1},\"share_pct\":{:.1},\"reply_mine\":",
            nt, b.mine, b.other, mp, op, sp
        );
        push_summary(&mut out, nrm.as_ref());
        out.push_str(",\"reply_other\":");
        push_summary(&mut out, nro.as_ref());
        out.push('}');
    }

    out.push_str("],\"chat_list\":[");
    for (idx, c) in chat_list.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        out.push_str("{\"id\":");
        push_json_str(&mut out, &c.id);
        out.push_str(",\"title\":");
        push_json_str(&mut out, &c.title);
        out.push_str(",\"network\":");
        push_json_str(&mut out, &c.network);
        let _ = write!(
            out,
            ",\"total\":{},\"mine\":{},\"other\":{},\"reply_mine\":",
            c.total, c.mine, c.other
        );
        push_summary(&mut out, c.reply_mine.as_ref());
        out.push_str(",\"reply_other\":");
        push_summary(&mut out, c.reply_other.as_ref());
        out.push('}');
    }
    out.push_str("],\"first_at\":");
    push_json_str(&mut out, &first_at);
    out.push_str(",\"last_at\":");
    push_json_str(&mut out, &last_at);
    out.push('}');

    Some(out.into_bytes())
}

// ---------------- C FFI Exports ----------------

fn to_ffi_buf(v: Vec<u8>, out_len: *mut usize) -> *mut u8 {
    // Box<[u8]> garantiert len == capacity, damit ida_stats_free(ptr, len) den Speicher sauber zurückgibt
    let b = v.into_boxed_slice();
    let len = b.len();
    let ptr = Box::into_raw(b) as *mut u8;
    if !out_len.is_null() {
        unsafe {
            *out_len = len;
        }
    }
    ptr
}

/// Ein Rust-Panic darf nicht über die C-Grenze laufen (das würde den ganzen Python-Dienst beenden) – stattdessen null zurückgeben.
fn guarded(f: impl FnOnce() -> Option<Vec<u8>> + std::panic::UnwindSafe, out_len: *mut usize) -> *mut u8 {
    match std::panic::catch_unwind(f) {
        Ok(Some(out)) => to_ffi_buf(out, out_len),
        _ => std::ptr::null_mut(),
    }
}

#[no_mangle]
pub extern "C" fn ida_stats_compute(ptr: *const u8, len: usize, out_len: *mut usize) -> *mut u8 {
    if ptr.is_null() || len == 0 {
        return std::ptr::null_mut();
    }
    let input = unsafe { slice::from_raw_parts(ptr, len) };
    guarded(|| compute_from_wire(input), out_len)
}

#[no_mangle]
pub extern "C" fn ida_stats_overview(ptr: *const u8, len: usize, out_len: *mut usize) -> *mut u8 {
    if ptr.is_null() || len == 0 {
        return std::ptr::null_mut();
    }
    let input = unsafe { slice::from_raw_parts(ptr, len) };
    guarded(|| overview_from_wire(input), out_len)
}

#[no_mangle]
pub extern "C" fn ida_stats_free(ptr: *mut u8, len: usize) {
    if ptr.is_null() || len == 0 {
        return;
    }
    unsafe {
        drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(ptr, len)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_iso_parse() {
        assert_eq!(parse_iso_ts("2026-11-12T10:00:00Z") as i64, 1794477600);
        assert!((parse_iso_ts("2026-11-12T10:00:00.500Z") - 1794477600.5).abs() < 1e-6);
        assert_eq!(parse_iso_ts("2026-11-12T11:00:00+01:00") as i64, 1794477600);
        assert_eq!(parse_iso_ts("bad"), 0.0);
    }

    #[test]
    fn test_kept_json_snap_filter() {
        let j_real = br#"{"id":"1","at":"2026-11-12T10:00:00Z","mine":true,"type":"TEXT","text":"Hi"}"#;
        let j_snap_empty = br#"{"id":"2","at":"2026-11-12T10:01:00Z","mine":false,"type":"IMAGE","text":"","files":[]}"#;
        let j_snap_file = br#"{"id":"3","at":"2026-11-12T10:02:00Z","mine":true,"type":"IMAGE","text":"","files":[{"name":"SNAP-99.jpg"}]}"#;
        let j_photo = br#"{"id":"4","at":"2026-11-12T10:03:00Z","mine":false,"type":"IMAGE","text":"","files":[{"name":"foto.jpg"}]}"#;
        let j_notice = br#"{"id":"5","at":"2026-11-12T10:04:00Z","mine":false,"type":"NOTICE","text":"Snapstreak"}"#;
        let j_flag = br#"{"id":"6","at":"2026-11-12T10:05:00Z","mine":false,"type":"IMAGE","snap":true,"files":[{"name":"x.jpg"}]}"#;

        assert!(parse_kept_msg("c1", j_real).is_some());
        assert!(parse_kept_msg("c1", j_snap_empty).is_none());
        assert!(parse_kept_msg("c1", j_snap_file).is_none());
        assert!(parse_kept_msg("c1", j_photo).is_some());
        assert!(parse_kept_msg("c1", j_notice).is_none());
        assert!(parse_kept_msg("c1", j_flag).is_none());
    }

    #[test]
    fn test_compute_turns_and_median() {
        let t0 = 1_700_000_000.0;
        let rows = vec![
            Msg { chat: "cA".into(), id: "1".into(), ts: t0, at: "2026-11-12T10:00:00Z".into(), mine: false, reply_to: "".into() },
            Msg { chat: "cA".into(), id: "2".into(), ts: t0 + 120.0, at: "2026-11-12T10:02:00Z".into(), mine: true, reply_to: "".into() },
            Msg { chat: "cA".into(), id: "3".into(), ts: t0 + 180.0, at: "2026-11-12T10:03:00Z".into(), mine: true, reply_to: "".into() },
            Msg { chat: "cA".into(), id: "4".into(), ts: t0 + 480.0, at: "2026-11-12T10:08:00Z".into(), mine: false, reply_to: "".into() },
            Msg { chat: "cA".into(), id: "5".into(), ts: t0 + 8.0 * 3600.0, at: "2026-11-12T18:00:00Z".into(), mine: true, reply_to: "".into() },
            Msg { chat: "cA".into(), id: "6".into(), ts: t0 + 8.0 * 3600.0 + 600.0, at: "2026-11-12T18:10:00Z".into(), mine: false, reply_to: "".into() },
        ];
        let raw = compute_raw(&rows, &["cA".into()]);
        assert_eq!(raw.total, 6);
        assert_eq!(raw.mine, 3);
        assert_eq!(raw.other, 3);
        assert_eq!(raw.starters_mine, 1);
        assert_eq!(raw.starters_other, 1);
        assert_eq!(raw.deltas_mine, vec![120.0]);
        assert_eq!(raw.deltas_other, vec![360.0, 600.0]);
        let s_other = summarize(&raw.deltas_other, false).unwrap();
        assert_eq!(s_other.avg_s, 480);
        assert_eq!(s_other.median_s, 480);
        assert_eq!(s_other.n, 2);
    }

    #[test]
    fn test_reply_times_per_network_chat() {
        // Zusammengeführt: Snap von mir, danach Antwort von ihr nur über Instagram → keine Snapchat-Antwortzeit
        let t0 = 1_700_000_000.0;
        let m = |chat: &str, id: &str, dt: f64, mine: bool| Msg { chat: chat.into(), id: id.into(), ts: t0 + dt, at: String::new(), mine, reply_to: "".into() };
        let rows = vec![m("snap", "1", 0.0, false), m("snap", "2", 214.0, true), m("ig", "3", 7300.0, false), m("ig", "4", 7400.0, true)];
        let raw = compute_raw(&rows, &["snap".into(), "ig".into()]);
        assert_eq!(raw.deltas_mine, vec![214.0, 100.0]);   // je im eigenen Chat
        assert!(raw.deltas_other.is_empty() && raw.slow_other.is_empty());   // die Instagram-Nachricht ist keine Antwort auf den Snap
    }
}
