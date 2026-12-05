//! Wörterbücher für den Vorab-Check der Korrektur (`api._dicts`): die Wortlisten von pyspellchecker 0.9.1 (Deutsch, Englisch),
//! unverändert eingebettet (`resources/spell/*.json.gz`), damit das Ergebnis gleich ist wie in Python. Geladen beim ersten Gebrauch.
use std::collections::HashSet;
use std::io::Read;
use std::sync::OnceLock;

use serde_json::Value;

static DE: &[u8] = include_bytes!("../resources/spell/de.json.gz");
static EN: &[u8] = include_bytes!("../resources/spell/en.json.gz");

/// Ein Wörterbuch wie `SpellChecker(language=…)`: alle Wörter klein (`load_json` macht die Schlüssel klein) und die Länge des längsten.
pub struct Dict {
    words: HashSet<String>,
    longest: usize,
}

impl Dict {
    fn load(gz: &[u8]) -> Result<Self, String> {
        let mut raw = String::new();
        flate2::read::GzDecoder::new(gz).read_to_string(&mut raw).map_err(|e| e.to_string())?;
        let v: Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
        let obj = v.as_object().ok_or("keine Wortliste")?;
        let words: HashSet<String> = obj.keys().map(|k| k.to_lowercase()).collect();
        let longest = words.iter().map(|w| w.chars().count()).max().unwrap_or(0);
        Ok(Self { words, longest })
    }

    /// `word in d` (`SpellChecker.__contains__`: klein, dann nachsehen)
    pub fn contains(&self, w: &str) -> bool {
        self.words.contains(&w.to_lowercase())
    }

    /// `d.known([w])` ist nicht leer: wie `contains`, aber nur, wenn das Wort geprüft würde (`_check_if_should_check`: nicht länger als
    /// das längste Wort + 3; Zahlen kommen hier nie an, die Wörter bestehen nur aus Buchstaben).
    pub fn known(&self, w: &str) -> bool {
        let lw = w.to_lowercase();
        let n = lw.chars().count();
        if n == 1 && lw.chars().all(|c| c.is_ascii_punctuation()) {
            return false;
        }
        n <= self.longest + 3 && self.words.contains(&lw)
    }
}

/// `_dicts()`: [Deutsch, Englisch], einmal geladen. `Err`, wenn die Listen kaputt sind (Python: Ausnahme → ohne Vorab-Check weiter).
pub fn dicts() -> Result<&'static [Dict; 2], String> {
    static D: OnceLock<Result<[Dict; 2], String>> = OnceLock::new();
    D.get_or_init(|| Ok([Dict::load(DE)?, Dict::load(EN)?])).as_ref().map_err(Clone::clone)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn woerter_da() {
        let [de, en] = dicts().expect("Wörterbücher");
        assert!(de.contains("Haus") && de.known("haus") && en.contains("house"));
        assert!(!de.contains("xqzt"));
        assert!(de.longest > 10);
    }
}
