//! Zusammengeführte Chats (nur in IDA Chats; Beeper bleibt unberührt) – store.py: merges, merge_meta, Ersetzen toter Chats.
use std::collections::{BTreeMap, BTreeSet, HashMap};

use rusqlite::types::Value as Sql;
use rusqlite::{params, params_from_iter, Connection, OptionalExtension};
use serde::Serialize;
use serde_json::Value;

use super::ui::migrate_ui_chat;
use super::{placeholders, Store, StoreError, StoreResult};
use crate::util::{get_truthy, head_chars, py_strip, str_or_empty};

/// Ein Chat in einer Gruppe: {id, title, network}
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct MergeChat {
    pub id: String,
    pub title: String,
    pub network: String,
}

/// Einstellungen einer Gruppe, die `set_meta` ändern darf; `None` = unverändert.
#[derive(Debug, Clone, Default)]
pub struct MetaPatch {
    pub name: Option<String>,
    pub avatar: Option<String>,
    pub send: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Meta {
    pub name: String,
    pub avatar: String,
    pub send: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ReplaceDead {
    pub touched: Vec<String>,
    pub ui: bool,
}

/// Bleibt in einer Gruppe kein Chat zum Antworten übrig (nach Herausnehmen/Ersetzen), wird wieder über alle geantwortet.
const NOREPLY_FIX: &str = "UPDATE merges SET noreply=0 WHERE grp IN (SELECT grp FROM merges GROUP BY grp HAVING MIN(COALESCE(noreply, 0))=1)";

fn opt_text(r: &rusqlite::Row<'_>, i: usize) -> rusqlite::Result<String> {
    Ok(r.get::<_, Option<String>>(i)?.unwrap_or_default())
}

/// `_migrate_chat`: Einstellungen eines Chats (Startseite, Auto-Read, Stumm, Eigener Name, Listen) auf seinen Nachfolger übertragen.
fn migrate_chat(d: &Connection, old: &str, new: &str) -> StoreResult<()> {
    if old.is_empty() || new.is_empty() || old == new {
        return Ok(());
    }
    let tables: BTreeSet<String> = {
        let mut st = d.prepare("SELECT name FROM sqlite_master WHERE type='table'")?;
        let it = st.query_map([], |r| r.get::<_, String>(0))?;
        it.collect::<Result<_, _>>()?
    };
    for (tbl, col) in [("chat_vis", "mode"), ("autoread", "mode"), ("mutes", "until"), ("chat_names", "name")] {
        if tables.contains(tbl) {
            let row: Option<Sql> = d.query_row(&format!("SELECT {col} FROM {tbl} WHERE chat=?"), [old], |r| r.get(0)).optional()?;
            if let Some(v) = row {
                d.execute(&format!("INSERT OR IGNORE INTO {tbl} (chat, {col}) VALUES (?,?)"), params![new, v])?;
                d.execute(&format!("DELETE FROM {tbl} WHERE chat=?"), [old])?;
            }
        }
    }
    if tables.contains("label_chats") {
        d.execute(
            "INSERT OR IGNORE INTO label_chats (label, chat, title, network) SELECT label, ?, title, network FROM label_chats WHERE chat=?",
            params![new, old],
        )?;
        d.execute("DELETE FROM label_chats WHERE chat=?", [old])?;
    }
    if tables.contains("chat_flags") {
        d.execute(
            "INSERT OR IGNORE INTO chat_flags (chat, kind, at, title, network, text, read_msg, read_at) \
SELECT ?, kind, at, title, network, text, read_msg, read_at FROM chat_flags WHERE chat=?",
            params![new, old],
        )?;
        d.execute("DELETE FROM chat_flags WHERE chat=?", [old])?;
    }
    Ok(())
}

impl Store {
    /// `metas`: Einstellungen aller Gruppen: eigener Name, Chat fürs Profilbild, Chat, über den standardmäßig gesendet wird.
    pub fn metas(&self) -> StoreResult<HashMap<String, Meta>> {
        let g = self.db.lock();
        let mut st = g.prepare("SELECT grp, name, avatar, send FROM merge_meta")?;
        let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, Meta { name: opt_text(r, 1)?, avatar: opt_text(r, 2)?, send: opt_text(r, 3)? })))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn set_meta(&self, grp: &str, patch: &MetaPatch) -> StoreResult<()> {
        let cols = [("name", &patch.name), ("avatar", &patch.avatar), ("send", &patch.send)];
        let sets: Vec<(&str, &String)> = cols.iter().filter_map(|(k, v)| v.as_ref().map(|v| (*k, v))).collect();
        if sets.is_empty() {
            return Ok(());
        }
        let g = self.db.lock();
        g.execute("INSERT INTO merge_meta (grp) VALUES (?) ON CONFLICT (grp) DO NOTHING", [grp])?;
        let sql = format!("UPDATE merge_meta SET {} WHERE grp=?", sets.iter().map(|(k, _)| format!("{k}=?")).collect::<Vec<_>>().join(", "));
        let mut args: Vec<&str> = sets.iter().map(|(_, v)| v.as_str()).collect();
        args.push(grp);
        g.execute(&sql, params_from_iter(args))?;
        Ok(())
    }

    /// Chats in Gruppen, über die nicht geantwortet wird (nur mitlesen).
    pub fn noreply(&self) -> StoreResult<BTreeSet<String>> {
        let g = self.db.lock();
        let mut st = g.prepare("SELECT chat FROM merges WHERE noreply=1")?;
        let it = st.query_map([], |r| r.get::<_, String>(0))?;
        Ok(it.collect::<Result<_, _>>()?)
    }

    /// Wird über diesen Chat nicht geantwortet? (nur mitlesen in einer Gruppe)
    pub fn is_noreply(&self, chat: &str) -> StoreResult<bool> {
        let g = self.db.lock();
        let v: Option<i64> = g.query_row("SELECT noreply FROM merges WHERE chat=?", [chat], |r| r.get(0)).optional()?.flatten();
        Ok(v == Some(1))
    }

    /// Welche Chats einer Gruppe nur mitgelesen werden; die übrigen der Gruppe werden wieder zum Antworten frei.
    /// War der Standard zum Senden darunter, geht Senden zurück auf automatisch.
    pub fn set_noreply(&self, grp: &str, chats: &[String]) -> StoreResult<()> {
        let mut g = self.db.lock();
        let d = g.transaction()?;
        d.execute("UPDATE merges SET noreply=0 WHERE grp=?", [grp])?;
        for c in chats {
            d.execute("UPDATE merges SET noreply=1 WHERE grp=? AND chat=?", params![grp, c])?;
        }
        d.execute("UPDATE merge_meta SET send='' WHERE grp=? AND send IN (SELECT chat FROM merges WHERE grp=? AND noreply=1)", params![grp, grp])?;
        d.execute(NOREPLY_FIX, [])?;
        d.commit()?;
        Ok(())
    }

    /// `groups`: {Gruppen-ID (= erster Chat): [{id, title, network}, …]}, nur Gruppen mit mindestens zwei Chats.
    pub fn groups(&self) -> StoreResult<BTreeMap<String, Vec<MergeChat>>> {
        let g = self.db.lock();
        let mut st = g.prepare("SELECT grp, chat, title, network FROM merges ORDER BY grp, pos")?;
        let rows = st.query_map([], |r| Ok((opt_text(r, 0)?, MergeChat { id: opt_text(r, 1)?, title: opt_text(r, 2)?, network: opt_text(r, 3)? })))?;
        let mut out: BTreeMap<String, Vec<MergeChat>> = BTreeMap::new();
        for x in rows {
            let (grp, c) = x?;
            out.entry(grp).or_default().push(c);
        }
        out.retain(|_, m| m.len() > 1);
        Ok(out)
    }

    pub fn group_of(&self, chat: &str) -> StoreResult<Option<String>> {
        let r: Option<Option<String>> = self.db.lock().query_row("SELECT grp FROM merges WHERE chat=?", [chat], |r| r.get(0)).optional()?;
        Ok(r.flatten())
    }

    /// `merge`: Chats (und ihre bisherigen Gruppen) zu einer Gruppe zusammenlegen. Die Gruppe heißt nach dem ersten Chat.
    pub fn merge(&self, chats: &[MergeChat]) -> StoreResult<String> {
        let mut g = self.db.lock();
        let d = g.transaction()?;
        let mut members: Vec<MergeChat> = vec![];
        for c in chats {
            let grp: Option<Option<String>> = d.query_row("SELECT grp FROM merges WHERE chat=?", [&c.id], |r| r.get(0)).optional()?;
            let olds: Vec<MergeChat> = match grp.flatten() {
                Some(grp) => {
                    let mut st = d.prepare("SELECT chat, title, network FROM merges WHERE grp=? ORDER BY pos")?;
                    let it = st.query_map([grp], |r| Ok(MergeChat { id: opt_text(r, 0)?, title: opt_text(r, 1)?, network: opt_text(r, 2)? }))?;
                    it.collect::<Result<_, _>>()?
                }
                None => vec![c.clone()],
            };
            for mut o in olds {
                if o.id == c.id {
                    // {**o, **{k: v for k, v in c.items() if v}}: Angaben aus der Anfrage gehen vor, wenn sie nicht leer sind
                    if !c.title.is_empty() {
                        o.title = c.title.clone();
                    }
                    if !c.network.is_empty() {
                        o.network = c.network.clone();
                    }
                }
                if !members.iter().any(|m| m.id == o.id) {
                    members.push(o);
                }
            }
        }
        let Some(first) = members.first() else { return Err(StoreError::Invalid("merge: keine Chats".into())) };
        let grp = first.id.clone();
        let ids: Vec<&str> = members.iter().map(|m| m.id.as_str()).collect();
        let olds: BTreeSet<String> = {
            let mut st = d.prepare(&format!("SELECT DISTINCT grp FROM merges WHERE chat IN ({})", placeholders(ids.len())))?;
            let it = st.query_map(params_from_iter(ids.iter()), |r| r.get::<_, Option<String>>(0))?;
            it.collect::<Result<Vec<_>, _>>()?.into_iter().flatten().collect()
        };
        if !olds.contains(&grp) && !olds.is_empty() {
            // Einstellungen einer bisherigen Gruppe mitnehmen
            let old = olds.iter().next().cloned().unwrap_or_default();
            d.execute(
                "INSERT OR REPLACE INTO merge_meta (grp, name, avatar, send) SELECT ?, name, avatar, send FROM merge_meta WHERE grp=?",
                params![grp, old],
            )?;
        }
        let cur_name: Option<Option<String>> = d.query_row("SELECT name FROM merge_meta WHERE grp=?", [&grp], |r| r.get(0)).optional()?;
        if !cur_name.flatten().is_some_and(|n| !n.is_empty()) {
            let cnames: HashMap<String, String> = {
                let mut st = d.prepare(&format!("SELECT chat, name FROM chat_names WHERE chat IN ({})", placeholders(ids.len())))?;
                let it = st.query_map(params_from_iter(ids.iter()), |r| Ok((r.get::<_, String>(0)?, opt_text(r, 1)?)))?;
                it.collect::<Result<_, _>>()?
            };
            let inherited = members.iter().find_map(|m| cnames.get(&m.id).filter(|n| !n.is_empty())).cloned().unwrap_or_default();
            if !inherited.is_empty() {
                d.execute(
                    "INSERT INTO merge_meta (grp, name) VALUES (?, ?) ON CONFLICT (grp) DO UPDATE SET name=excluded.name WHERE merge_meta.name=''",
                    params![grp, inherited],
                )?;
            }
        }
        {
            let mut st = d.prepare(
                "INSERT INTO merges (chat, grp, title, network, pos) VALUES (?,?,?,?,?) ON CONFLICT (chat) DO UPDATE SET \
grp=excluded.grp, title=excluded.title, network=excluded.network, pos=excluded.pos",
            )?;
            for (i, m) in members.iter().enumerate() {
                st.execute(params![m.id, grp, m.title, m.network, i as i64])?;
            }
        }
        d.execute(NOREPLY_FIX, [])?;
        d.commit()?;
        Ok(grp)
    }

    /// `replace_member`: einen Chat einer Gruppe durch andere ersetzen, an seiner Stelle (Beeper-Sammelchat → die Chats dahinter).
    /// Die Gruppe behält ihre ID. Chats, die schon in einer anderen Gruppe sind, bleiben dort.
    pub fn replace_member(&self, old: &str, new: &[MergeChat]) -> StoreResult<()> {
        let mut g = self.db.lock();
        let d = g.transaction()?;
        let r: Option<(String, i64)> =
            d.query_row("SELECT grp, pos FROM merges WHERE chat=?", [old], |r| Ok((opt_text(r, 0)?, r.get::<_, Option<i64>>(1)?.unwrap_or(0)))).optional()?;
        let Some((grp, _pos)) = r else { return Ok(()) };
        let taken: Vec<String> = if new.is_empty() {
            vec![]
        } else {
            let mut st = d.prepare(&format!("SELECT chat FROM merges WHERE chat IN ({})", placeholders(new.len())))?;
            let it = st.query_map(params_from_iter(new.iter().map(|n| n.id.as_str())), |r| r.get::<_, String>(0))?;
            it.collect::<Result<_, _>>()?
        };
        let new: Vec<&MergeChat> = new.iter().filter(|n| !taken.contains(&n.id)).collect();
        let rows: Vec<String> = {
            let mut st = d.prepare("SELECT chat FROM merges WHERE grp=? ORDER BY pos")?;
            let it = st.query_map([&grp], |r| r.get::<_, String>(0))?;
            it.collect::<Result<_, _>>()?
        };
        d.execute("DELETE FROM merges WHERE chat=?", [old])?;
        for n in &new {
            d.execute("INSERT INTO merges (chat, grp, title, network, pos) VALUES (?,?,?,?,?)", params![n.id, grp, n.title, n.network, 0])?;
        }
        let mut order: Vec<String> = rows.iter().filter(|c| c.as_str() != old).cloned().collect();
        let i = rows.iter().position(|c| c == old).unwrap_or(order.len());
        order.splice(i..i, new.iter().map(|n| n.id.clone()));
        for (k, c) in order.iter().enumerate() {
            d.execute("UPDATE merges SET pos=? WHERE chat=?", params![k as i64, c])?;
        }
        // war der alte Chat Profilbild oder Standard zum Senden: Profilbild vom ersten neuen, Senden zurück auf automatisch
        d.execute(
            "UPDATE merge_meta SET avatar=CASE WHEN avatar=? THEN ? ELSE avatar END, send=CASE WHEN send=? THEN '' ELSE send END WHERE grp=?",
            params![old, new.first().map(|n| n.id.as_str()).unwrap_or(""), old, grp],
        )?;
        let left: i64 = d.query_row("SELECT COUNT(*) FROM merges WHERE grp=?", [&grp], |r| r.get(0))?;
        if left < 2 {
            d.execute("DELETE FROM merges WHERE grp=?", [&grp])?;
            d.execute("DELETE FROM merge_meta WHERE grp=?", [&grp])?;
        }
        d.execute(NOREPLY_FIX, [])?;
        d.commit()?;
        Ok(())
    }

    /// `split`: ganze Gruppe auflösen oder nur einen Chat herausnehmen. Gibt die ID der Gruppe danach zurück (`None` = aufgelöst).
    /// Die Gruppe heißt nach ihrem ersten Chat: wird genau der herausgenommen, heißt sie danach nach dem nächsten –
    /// sonst hätten der wieder einzelne Chat und die Gruppe dieselbe ID.
    pub fn split(&self, grp: &str, chat: Option<&str>) -> StoreResult<Option<String>> {
        let mut g = self.db.lock();
        let d = g.transaction()?;
        let rows: Vec<String> = {
            let mut st = d.prepare("SELECT chat FROM merges WHERE grp=? ORDER BY pos")?;
            let it = st.query_map([grp], |r| r.get::<_, String>(0))?;
            it.collect::<Result<_, _>>()?
        };
        let chat = chat.filter(|c| !c.is_empty());
        let mut grp = grp.to_string();
        if let Some(chat) = chat {
            if rows.iter().any(|c| c == chat) && rows.len() > 2 {
                d.execute("DELETE FROM merges WHERE grp=? AND chat=?", params![grp, chat])?;
                d.execute(
                    "UPDATE merge_meta SET avatar=CASE WHEN avatar=? THEN '' ELSE avatar END, send=CASE WHEN send=? THEN '' ELSE send END WHERE grp=?",
                    params![chat, chat, grp],
                )?;
                if chat == grp {
                    let new = rows.iter().find(|c| c.as_str() != chat).cloned().unwrap_or_default();
                    d.execute("UPDATE merges SET grp=? WHERE grp=?", params![new, grp])?;
                    d.execute("DELETE FROM merge_meta WHERE grp=?", [&new])?;
                    d.execute("UPDATE merge_meta SET grp=? WHERE grp=?", params![new, grp])?;
                    grp = new;
                }
                d.execute(NOREPLY_FIX, [])?;
                d.commit()?;
                return Ok(Some(grp));
            }
            if !rows.iter().any(|c| c == chat) {
                return Ok(if rows.len() > 1 { Some(grp) } else { None });
            }
        }
        d.execute("DELETE FROM merges WHERE grp=?", [&grp])?; // alles aufheben – oder es bliebe nur ein Chat übrig
        d.execute("DELETE FROM merge_meta WHERE grp=?", [&grp])?;
        d.execute(NOREPLY_FIX, [])?;
        d.commit()?;
        Ok(None)
    }

    /// `replace_dead`: tote Chats in Zusammenführungen ersetzen oder entfernen. Zieht Gruppen-ID, Metadaten, Chat- und UI-Einstellungen nach.
    /// Jede Operation: `{old, new: {id, title, network} | null, grp?}`.
    pub fn replace_dead(&self, ops: &[Value]) -> StoreResult<ReplaceDead> {
        let mut touched: Vec<String> = vec![];
        let mut ui_pairs: Vec<(String, Option<String>)> = vec![];
        let mut g = self.db.lock();
        let d = g.transaction()?;
        let mut renamed: HashMap<String, String> = HashMap::new();
        for op in ops {
            let old = py_strip(&str_or_empty(op, "old")).to_string();
            if old.is_empty() {
                continue;
            }
            let row: Option<Option<String>> = d.query_row("SELECT grp FROM merges WHERE chat=?", [&old], |r| r.get(0)).optional()?;
            let Some(grp) = row else { continue };
            let grp = grp.unwrap_or_default();
            let want_grp = py_strip(&str_or_empty(op, "grp")).to_string();
            if !want_grp.is_empty() && renamed.get(&want_grp).unwrap_or(&want_grp) != &grp {
                continue;
            }
            let new = op.get("new").filter(|n| n.is_object());
            let mut nid = match new {
                Some(n) if get_truthy(n, "id") => py_strip(&str_or_empty(n, "id")).to_string(),
                _ => String::new(),
            };
            if !nid.is_empty() {
                let taken: Option<Option<String>> = d.query_row("SELECT grp FROM merges WHERE chat=?", [&nid], |r| r.get(0)).optional()?;
                if let Some(t) = taken {
                    if t.unwrap_or_default() != grp {
                        nid.clear(); // steckt schon in einer anderen Gruppe: toten nur sauber rausnehmen
                    }
                }
            }
            touched.push(old.clone());
            if !nid.is_empty() {
                touched.push(nid.clone());
            }
            let same_grp = !nid.is_empty() && d.query_row("SELECT 1 FROM merges WHERE grp=? AND chat=?", params![grp, nid], |_| Ok(())).optional()?.is_some();
            if !nid.is_empty() && !same_grp {
                let n = new.cloned().unwrap_or_default();
                d.execute(
                    "UPDATE merges SET chat=?, title=?, network=? WHERE grp=? AND chat=?",
                    params![nid, head_chars(&str_or_empty(&n, "title"), 300), head_chars(&str_or_empty(&n, "network"), 100), grp, old],
                )?;
                d.execute(
                    "UPDATE merge_meta SET avatar=CASE WHEN avatar=? THEN ? ELSE avatar END, send=CASE WHEN send=? THEN ? ELSE send END WHERE grp=?",
                    params![old, nid, old, nid, grp],
                )?;
            } else {
                d.execute("DELETE FROM merges WHERE grp=? AND chat=?", params![grp, old])?;
                let repl = if same_grp { nid.as_str() } else { "" };
                d.execute(
                    "UPDATE merge_meta SET avatar=CASE WHEN avatar=? THEN ? ELSE avatar END, send=CASE WHEN send=? THEN ? ELSE send END WHERE grp=?",
                    params![old, repl, old, repl, grp],
                )?;
            }
            let rem: Vec<String> = {
                let mut st = d.prepare("SELECT chat FROM merges WHERE grp=? ORDER BY pos")?;
                let it = st.query_map([&grp], |r| r.get::<_, String>(0))?;
                it.collect::<Result<_, _>>()?
            };
            for (i, c) in rem.iter().enumerate() {
                d.execute("UPDATE merges SET pos=? WHERE grp=? AND chat=?", params![i as i64, grp, c])?;
            }
            let nid_opt = || (!nid.is_empty()).then(|| nid.clone());
            if rem.len() < 2 {
                if rem.len() == 1 && old == grp {
                    let surv = rem[0].clone();
                    migrate_chat(&d, &old, &surv)?;
                    ui_pairs.push((old.clone(), Some(surv.clone())));
                    touched.push(surv);
                } else {
                    ui_pairs.push((old.clone(), nid_opt()));
                }
                d.execute("DELETE FROM merges WHERE grp=?", [&grp])?;
                d.execute("DELETE FROM merge_meta WHERE grp=?", [&grp])?;
            } else if old == grp {
                let new_grp = if !nid.is_empty() && !same_grp && rem.contains(&nid) { nid.clone() } else { rem[0].clone() };
                if new_grp != grp {
                    d.execute("UPDATE merges SET grp=? WHERE grp=?", params![new_grp, grp])?;
                    d.execute("DELETE FROM merge_meta WHERE grp=?", [&new_grp])?;
                    d.execute("UPDATE merge_meta SET grp=? WHERE grp=?", params![new_grp, grp])?;
                    migrate_chat(&d, &grp, &new_grp)?;
                    ui_pairs.push((grp.clone(), Some(new_grp.clone())));
                    renamed.insert(grp.clone(), new_grp.clone());
                    touched.push(new_grp);
                } else {
                    ui_pairs.push((old.clone(), nid_opt()));
                }
            } else {
                ui_pairs.push((old.clone(), nid_opt()));
            }
        }
        let ui = migrate_ui_chat(&d, &ui_pairs)?;
        d.execute(NOREPLY_FIX, [])?;
        d.commit()?;
        let mut seen = std::collections::HashSet::new();
        touched.retain(|t| seen.insert(t.clone()));
        Ok(ReplaceDead { touched, ui })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mc(id: &str, net: &str) -> MergeChat {
        MergeChat { id: id.into(), title: "Luka".into(), network: net.into() }
    }

    #[test]
    fn nur_mitlesen_pro_chat() {
        let st = Store::memory();
        let grp = st.merge(&[mc("w1", "whatsapp"), mc("s1", "snapchat"), mc("i1", "instagram")]).unwrap();
        st.set_meta(&grp, &MetaPatch { send: Some("s1".into()), ..Default::default() }).unwrap();
        st.set_noreply(&grp, &["s1".into()]).unwrap();
        assert!(st.is_noreply("s1").unwrap() && !st.is_noreply("w1").unwrap());
        assert_eq!(st.noreply().unwrap(), BTreeSet::from(["s1".to_string()]));
        assert_eq!(st.metas().unwrap()[&grp].send, "", "Standard zum Senden war nur mitlesen → automatisch");
        // bleibt nach Herausnehmen kein Chat zum Antworten übrig, wird wieder über alle geantwortet
        st.set_noreply(&grp, &["s1".into(), "i1".into()]).unwrap();
        st.split(&grp, Some("w1")).unwrap();
        assert!(st.noreply().unwrap().is_empty());
        // wieder auf frei stellen
        let grp = st.merge(&[mc("w1", "whatsapp"), mc("s1", "snapchat")]).unwrap();
        st.set_noreply(&grp, &["w1".into()]).unwrap();
        st.set_noreply(&grp, &[]).unwrap();
        assert!(st.noreply().unwrap().is_empty());
    }
}
