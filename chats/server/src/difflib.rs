//! `difflib.SequenceMatcher(None, a, b)` (ohne `isjunk`; `autojunk` wählbar: die automatische Häufigkeitsregel ab 200 Elementen):
//! `ratio()` und `get_opcodes()`, für Zeichenketten und für Listen (z. B. Wörter). Gleiche Rechnung wie Python (längster gemeinsamer
//! Block, dann links und rechts davon weiter), damit Ähnlichkeitswerte und Markierungen Zeichen für Zeichen gleich sind.
use std::collections::{HashMap, HashSet};
use std::hash::Hash;

struct Matcher<'a, T: Eq + Hash + Clone> {
    a: &'a [T],
    b: &'a [T],
    b2j: HashMap<T, Vec<usize>>,
}

impl<'a, T: Eq + Hash + Clone> Matcher<'a, T> {
    fn new(a: &'a [T], b: &'a [T], autojunk: bool) -> Self {
        let mut b2j: HashMap<T, Vec<usize>> = HashMap::new();
        for (i, c) in b.iter().enumerate() {
            b2j.entry(c.clone()).or_default().push(i);
        }
        let n = b.len();
        if autojunk && n >= 200 {
            let ntest = n / 100 + 1;
            let popular: HashSet<T> = b2j.iter().filter(|(_, v)| v.len() > ntest).map(|(k, _)| k.clone()).collect();
            for p in popular {
                b2j.remove(&p);
            }
        }
        Self { a, b, b2j }
    }

    /// `find_longest_match(alo, ahi, blo, bhi)` → (i, j, k)
    fn longest(&self, alo: usize, ahi: usize, blo: usize, bhi: usize) -> (usize, usize, usize) {
        let (mut besti, mut bestj, mut bestsize) = (alo, blo, 0usize);
        let mut j2len: HashMap<usize, usize> = HashMap::new();
        for i in alo..ahi {
            let mut newj2len: HashMap<usize, usize> = HashMap::new();
            if let Some(js) = self.b2j.get(&self.a[i]) {
                for &j in js {
                    if j < blo {
                        continue;
                    }
                    if j >= bhi {
                        break;
                    }
                    let k = if j > 0 { j2len.get(&(j - 1)).copied().unwrap_or(0) } else { 0 } + 1;
                    newj2len.insert(j, k);
                    if k > bestsize {
                        besti = i + 1 - k;
                        bestj = j + 1 - k;
                        bestsize = k;
                    }
                }
            }
            j2len = newj2len;
        }
        while besti > alo && bestj > blo && self.a[besti - 1] == self.b[bestj - 1] {
            besti -= 1;
            bestj -= 1;
            bestsize += 1;
        }
        while besti + bestsize < ahi && bestj + bestsize < bhi && self.a[besti + bestsize] == self.b[bestj + bestsize] {
            bestsize += 1;
        }
        (besti, bestj, bestsize)
    }

    /// `get_matching_blocks()`: sortiert, benachbarte Blöcke zusammengelegt, mit dem Schlussblock (len(a), len(b), 0).
    fn matching_blocks(&self) -> Vec<(usize, usize, usize)> {
        let mut queue = vec![(0, self.a.len(), 0, self.b.len())];
        let mut blocks = vec![];
        while let Some((alo, ahi, blo, bhi)) = queue.pop() {
            let (i, j, k) = self.longest(alo, ahi, blo, bhi);
            if k > 0 {
                blocks.push((i, j, k));
                if alo < i && blo < j {
                    queue.push((alo, i, blo, j));
                }
                if i + k < ahi && j + k < bhi {
                    queue.push((i + k, ahi, j + k, bhi));
                }
            }
        }
        blocks.sort_unstable();
        let mut out = vec![];
        let (mut i1, mut j1, mut k1) = (0, 0, 0);
        for (i2, j2, k2) in blocks {
            if i1 + k1 == i2 && j1 + k1 == j2 {
                k1 += k2;
            } else {
                if k1 > 0 {
                    out.push((i1, j1, k1));
                }
                (i1, j1, k1) = (i2, j2, k2);
            }
        }
        if k1 > 0 {
            out.push((i1, j1, k1));
        }
        out.push((self.a.len(), self.b.len(), 0));
        out
    }

    fn matches(&self) -> usize {
        self.matching_blocks().iter().map(|b| b.2).sum()
    }
}

/// Ein Schritt von `get_opcodes()`: was mit a[i1..i2] geschieht, damit b[j1..j2] daraus wird.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tag {
    Equal,
    Replace,
    Delete,
    Insert,
}

/// `SequenceMatcher(None, a, b).ratio()`
pub fn ratio(a: &str, b: &str) -> f64 {
    ratio_with(a, b, true)
}

/// `SequenceMatcher(None, a, b, autojunk=…).ratio()`
pub fn ratio_with(a: &str, b: &str, autojunk: bool) -> f64 {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let length = a.len() + b.len();
    if length == 0 {
        return 1.0;
    }
    2.0 * Matcher::new(&a, &b, autojunk).matches() as f64 / length as f64
}

/// `SequenceMatcher(None, a, b, autojunk=…).get_opcodes()` → (Tag, i1, i2, j1, j2)
pub fn opcodes<T: Eq + Hash + Clone>(a: &[T], b: &[T], autojunk: bool) -> Vec<(Tag, usize, usize, usize, usize)> {
    let (mut i, mut j) = (0, 0);
    let mut out = vec![];
    for (ai, bj, size) in Matcher::new(a, b, autojunk).matching_blocks() {
        let tag = match (i < ai, j < bj) {
            (true, true) => Some(Tag::Replace),
            (true, false) => Some(Tag::Delete),
            (false, true) => Some(Tag::Insert),
            (false, false) => None,
        };
        if let Some(t) = tag {
            out.push((t, i, ai, j, bj));
        }
        (i, j) = (ai + size, bj + size);
        if size > 0 {
            out.push((Tag::Equal, ai, i, bj, j));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wie_python() {
        // Werte aus Python: SequenceMatcher(None, a, b).ratio()
        assert!((ratio("abcd", "bcde") - 0.75).abs() < 1e-12);
        assert_eq!(ratio("", ""), 1.0);
        assert_eq!(ratio("luka", "luka"), 1.0);
        assert!((ratio("luka meier", "luka") - 8.0 / 14.0).abs() < 1e-12);
        // get_opcodes("qabxcd", "abycdf") aus der Python-Doku
        let (a, b): (Vec<char>, Vec<char>) = ("qabxcd".chars().collect(), "abycdf".chars().collect());
        let ops: Vec<_> = opcodes(&a, &b, false).into_iter().map(|o| (o.0, o.1, o.2, o.3, o.4)).collect();
        assert_eq!(
            ops,
            vec![(Tag::Delete, 0, 1, 0, 0), (Tag::Equal, 1, 3, 0, 2), (Tag::Replace, 3, 4, 2, 3), (Tag::Equal, 4, 6, 3, 5), (Tag::Insert, 6, 6, 5, 6)]
        );
    }
}
