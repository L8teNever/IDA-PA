// Läuft in der geöffneten Seite (session.py lädt es vor jedem Aufruf, wenn es fehlt): findet bedienbare Elemente, gibt ihnen feste Nummern
// und bereitet Klicks, Eingaben und Videos vor. Die echten Maus- und Tastendrücke schickt der Browser selbst.
(() => {
  if (window.__ida) return;
  const refs = new Map(), nums = new WeakMap();
  let next = 1;
  const SEL = "a[href],button,input,select,textarea,summary,video,audio,label[for],[contenteditable=''],[contenteditable=true],[onclick],[tabindex]:not([tabindex='-1'])," +
    "[role=button],[role=link],[role=checkbox],[role=radio],[role=switch],[role=tab],[role=menuitem],[role=option],[role=combobox],[role=textbox],[role=slider]";
  const KIND = { a: "Link", button: "Knopf", select: "Auswahl", textarea: "Textfeld", summary: "Aufklappen", video: "Video", audio: "Audio", label: "Beschriftung", canvas: "Zeichenfläche", iframe: "Rahmen" };
  const INPUT = { checkbox: "Kästchen", radio: "Optionsfeld", submit: "Knopf", button: "Knopf", reset: "Knopf", image: "Knopf", file: "Dateiauswahl", range: "Regler" };
  const ROLE = { button: "Knopf", link: "Link", checkbox: "Kästchen", radio: "Optionsfeld", switch: "Schalter", tab: "Reiter", menuitem: "Menüpunkt", option: "Option", combobox: "Auswahl", textbox: "Textfeld", slider: "Regler" };
  const SET = ["date", "time", "month", "week", "datetime-local", "color", "range"];
  const cut = (s, n) => { s = String(s || "").replace(/\s+/g, " ").trim(); return s.length > n ? s.slice(0, n) + "…" : s; };

  // Rechteck im Koordinatensystem der Hauptseite (auch aus eingebetteten Rahmen derselben Herkunft)
  function box(el) {
    const r = el.getBoundingClientRect();
    let x = r.left, y = r.top, w = el.ownerDocument.defaultView;
    while (w && w !== window && w.frameElement) {
      const f = w.frameElement.getBoundingClientRect();
      x += f.left + w.frameElement.clientLeft; y += f.top + w.frameElement.clientTop;
      w = w.parent;
    }
    return { x, y, w: r.width, h: r.height };
  }
  function visible(el) {
    const r = el.getBoundingClientRect();
    if (r.width < 2 || r.height < 2) return false;
    const s = (el.ownerDocument.defaultView?.getComputedStyle ? el.ownerDocument.defaultView : window).getComputedStyle(el);
    return s.visibility !== "hidden" && s.display !== "none";
  }
  function walk(root, out) {
    for (const el of root.querySelectorAll("*")) {
      if (el.matches(SEL) || el.tagName === "CANVAS" || el.tagName === "IFRAME") out.push(el);
      if (el.shadowRoot) walk(el.shadowRoot, out);
      if (el.tagName === "IFRAME") { try { if (el.contentDocument) walk(el.contentDocument, out); } catch { /* fremde Herkunft */ } }
    }
    return out;
  }
  function label(el) {
    const by = (el.getAttribute("aria-labelledby") || "").split(/\s+/).map((i) => i && el.ownerDocument.getElementById(i)?.textContent).filter(Boolean).join(" ");
    const field = /^(INPUT|SELECT|TEXTAREA)$/.test(el.tagName);
    const btn = el.tagName === "INPUT" && INPUT[el.type] === "Knopf" ? el.value : "";
    return cut(el.getAttribute("aria-label") || by || btn || (field && el.labels?.[0]?.textContent) || (!field && (el.innerText || el.textContent)) ||
      el.getAttribute("placeholder") || el.getAttribute("title") || el.querySelector?.("img[alt]")?.alt || el.getAttribute("name") || el.id, 80);
  }
  function line(el) {
    let n = nums.get(el);
    if (!n) { n = next++; nums.set(el, n); refs.set(n, el); }
    const tag = el.tagName.toLowerCase(), type = (el.type || "").toLowerCase(), st = [];
    const kind = ROLE[el.getAttribute("role")] || (tag === "input" ? INPUT[type] || `Feld${type && type !== "text" ? " " + type : ""}` : KIND[tag] || (el.isContentEditable ? "Textfeld" : "Element"));
    if (tag === "input" && (type === "checkbox" || type === "radio")) st.push(el.checked ? "an" : "aus");
    else if (tag === "select") st.push(`gewählt: ${cut(el.selectedOptions?.[0]?.textContent, 40)}`, `Optionen: ${cut([...el.options].slice(0, 12).map((o) => o.textContent.trim()).join(" / "), 160)}`);
    else if ((tag === "input" && !INPUT[type]) || tag === "textarea" || type === "range") { if (el.value) st.push(`Inhalt: ${type === "password" ? "•••" : cut(el.value, 60)}`); }
    for (const a of ["aria-checked", "aria-expanded", "aria-selected", "aria-pressed"]) if (el.hasAttribute(a)) st.push(`${a.slice(5)}=${el.getAttribute(a)}`);
    if (el.disabled || el.getAttribute("aria-disabled") === "true") st.push("gesperrt");
    if (tag === "video" || tag === "audio") st.push(media(el));
    const b = box(el);
    if (tag === "canvas" || tag === "iframe") st.push(`x ${Math.round(b.x)}, y ${Math.round(b.y)}, ${Math.round(b.w)}×${Math.round(b.h)}`);
    return `[${n}] ${kind} "${label(el)}"${st.length ? ` (${st.join("; ")})` : ""}`;
  }
  function media(v) {
    return `${v.paused ? "pausiert" : "läuft"}, ${v.currentTime.toFixed(1)} von ${Number.isFinite(v.duration) ? v.duration.toFixed(1) : "?"} s${v.muted ? ", stumm" : ""}${v.error ? `, Fehler: ${v.error.message || v.error.code}` : ""}`;
  }
  function get(n) {
    const el = refs.get(Number(n));
    if (!el || !el.isConnected) throw new Error(`Element ${n} gibt es auf der Seite nicht (mehr). Mit browser_ansehen die aktuellen Nummern holen.`);
    return el;
  }

  const api = {
    look(start, size, max) {
      const seen = walk(document, []).filter(visible), here = [], rest = [];
      for (const el of seen) { const b = box(el); (b.y + b.h > 0 && b.y < innerHeight && b.x + b.w > 0 && b.x < innerWidth ? here : rest).push(el); }
      const text = (document.body?.innerText || "").replace(/[ \t ]+/g, " ").replace(/\n\s*\n\s*\n+/g, "\n\n").trim();
      const a = here.slice(0, max), b = rest.slice(0, max - a.length), root = document.scrollingElement || document.documentElement;
      return {
        url: location.href, titel: document.title, text: text.slice(start, start + size), text_gesamt: text.length,
        sichtbar: a.map(line).join("\n"), ausserhalb: b.map(line).join("\n"), weitere: seen.length - a.length - b.length,
        fenster: [innerWidth, innerHeight], gescrollt: Math.round(scrollY), hoehe: root ? root.scrollHeight : 0,
        videos: document.querySelectorAll("video").length,
      };
    },
    // Mittelpunkt eines Elements, vorher in den sichtbaren Bereich geholt
    point(n) {
      const el = get(n);
      let b = box(el);
      if (b.x < 0 || b.y < 0 || b.x + b.w > innerWidth || b.y + b.h > innerHeight) { el.scrollIntoView({ block: "center", inline: "center", behavior: "instant" }); b = box(el); }
      const x = b.x + b.w / 2, y = b.y + b.h / 2, r = el.getBoundingClientRect();
      const hit = el.getRootNode().elementFromPoint?.(r.left + r.width / 2, r.top + r.height / 2);
      const ok = !hit || hit === el || el.contains(hit) || hit.contains(el) || hit.closest?.("label")?.control === el || (el.tagName === "LABEL" && el.control === hit);
      return { x, y, gesperrt: !!el.disabled, verdeckt: ok ? "" : `<${hit.tagName.toLowerCase()}> ${label(hit)}` };
    },
    // Feld zum Tippen vorbereiten; Datum, Farbe, Regler usw. nehmen kein Tippen an und werden direkt gesetzt
    field(n, text, append) {
      const el = n ? get(n) : document.activeElement;
      if (!el || el === document.body) throw new Error("Kein Feld ausgewählt: element angeben oder vorher anklicken.");
      if (el.type === "file") throw new Error("Dateien hochladen geht mit diesem Browser nicht.");
      if (el.tagName === "INPUT" && SET.includes(el.type)) {
        Object.getOwnPropertyDescriptor(el.ownerDocument.defaultView.HTMLInputElement.prototype, "value").set.call(el, text);
        for (const t of ["input", "change"]) el.dispatchEvent(new Event(t, { bubbles: true }));
        if (el.value !== text) throw new Error(`Das Feld (${el.type}) nimmt „${text}“ nicht an, jetzt steht „${el.value}“ darin.`);
        return "gesetzt";
      }
      if (n) el.focus();
      if (append) return "bereit";
      if (el.select) { el.select(); return el.value ? "markiert" : "bereit"; }
      if (el.isContentEditable) { const s = el.ownerDocument.getSelection(); s.selectAllChildren(el); return el.textContent ? "markiert" : "bereit"; }
      return "bereit";
    },
    choose(n, want) {
      const el = get(n);
      if (el.tagName !== "SELECT") throw new Error("Das ist keine Auswahlliste: anklicken und dann die Option anklicken.");
      const all = [...el.options], w = String(want).trim().toLowerCase();
      const o = all.find((x) => x.value === want) || all.find((x) => x.textContent.trim().toLowerCase() === w) || all.find((x) => w && x.textContent.toLowerCase().includes(w));
      if (!o) throw new Error(`Option „${want}“ gibt es nicht. Vorhanden: ${all.slice(0, 30).map((x) => x.textContent.trim()).join(" / ")}`);
      el.value = o.value;
      if (el.selectedOptions[0] !== o) o.selected = true;
      for (const t of ["input", "change"]) el.dispatchEvent(new Event(t, { bubbles: true }));
    },
    video(n, cmd, value) {
      const el = n ? get(n) : walk(document, []).filter((e) => /^(VIDEO|AUDIO)$/.test(e.tagName)).sort((a, b) => box(b).w * box(b).h - box(a).w * box(a).h)[0];
      if (!el || !("currentTime" in el)) throw new Error("Kein Video auf der Seite gefunden. Steckt es in einem fremden Rahmen, klick mit x/y auf den Abspielknopf.");
      if (cmd === "abspielen") el.play().catch(() => { el.muted = true; el.play().catch(() => {}); });
      else if (cmd === "pause") el.pause();
      else if (cmd === "springen") el.currentTime = Number(value) || 0;
      else if (cmd === "stumm") el.muted = true;
      else if (cmd === "ton") { el.muted = false; if (value != null) el.volume = Math.min(1, Math.max(0, Number(value) / 100)); }
      else if (cmd === "tempo") el.playbackRate = Number(value) || 1;
      window.__ida.last = el;
    },
    videoState() { const v = window.__ida.last; return v ? media(v) : ""; },
    hasText(t) { return (document.body?.innerText || "").toLowerCase().includes(String(t).toLowerCase()); },
  };
  Object.defineProperty(window, "__ida", { value: api, enumerable: false, configurable: true });
})();
