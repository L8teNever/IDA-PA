//! Kleine Zwischenspeicher wie Pythons `dict`: Einfügereihenfolge bleibt, „ältesten rauswerfen“ (`pop(next(iter(d)))`) geht.
use std::collections::HashMap;
use std::hash::Hash;

pub struct OMap<K, V> {
    map: HashMap<K, (u64, V)>,
    seq: u64,
}

impl<K, V> Default for OMap<K, V> {
    fn default() -> Self {
        Self { map: HashMap::new(), seq: 0 }
    }
}

impl<K: Hash + Eq + Clone, V> OMap<K, V> {
    pub fn get(&self, k: &K) -> Option<&V> {
        self.map.get(k).map(|x| &x.1)
    }

    pub fn contains(&self, k: &K) -> bool {
        self.map.contains_key(k)
    }

    /// `d[k] = v`: ein vorhandener Schlüssel behält seinen Platz (wie bei Python).
    pub fn set(&mut self, k: K, v: V) {
        match self.map.get_mut(&k) {
            Some(e) => e.1 = v,
            None => {
                self.seq += 1;
                self.map.insert(k, (self.seq, v));
            }
        }
    }

    pub fn remove(&mut self, k: &K) -> Option<V> {
        self.map.remove(k).map(|x| x.1)
    }

    /// `d[k] = d.pop(k)`: ans Ende (zuletzt benutzt).
    pub fn touch(&mut self, k: &K) {
        if let Some(e) = self.map.get_mut(k) {
            self.seq += 1;
            e.0 = self.seq;
        }
    }

    /// `d.pop(next(iter(d)))`
    pub fn pop_first(&mut self) -> Option<(K, V)> {
        let k = self.map.iter().min_by_key(|(_, e)| e.0).map(|(k, _)| k.clone())?;
        self.map.remove(&k).map(|e| (k, e.1))
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    pub fn clear(&mut self) {
        self.map.clear();
    }

    pub fn values(&self) -> impl Iterator<Item = &V> {
        self.map.values().map(|x| &x.1)
    }

    pub fn retain(&mut self, f: impl FnMut(&K, &mut V) -> bool) {
        let mut f = f;
        self.map.retain(|k, e| f(k, &mut e.1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reihenfolge() {
        let mut m: OMap<String, i32> = OMap::default();
        m.set("a".into(), 1);
        m.set("b".into(), 2);
        m.set("a".into(), 3);
        assert_eq!(m.pop_first(), Some(("a".into(), 3)));
        m.set("c".into(), 4);
        m.touch(&"b".to_string());
        assert_eq!(m.pop_first(), Some(("c".into(), 4)));
        assert_eq!(m.len(), 1);
    }
}
