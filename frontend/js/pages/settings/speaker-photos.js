// Einstellungen → Lautsprecher → Fotorahmen: Bilder für das Display der IDA Station. Sie liegen auf dem
// Lautsprecher-Server (/api/v1/speaker/photos); an oder aus schaltet man den Rahmen am Gerät selbst.
import { api } from "../../api.js";
import { $, toast } from "../../ui/dom.js";
import { subHead } from "./index.js";

// im Browser auf 800×480 bringen (ganzes Bild, Rest schwarz), damit nur kleine JPEGs ankommen
async function shrink(file) {
  const bmp = await createImageBitmap(file, { imageOrientation: "from-image" });
  const c = document.createElement("canvas");
  c.width = 800;
  c.height = 480;
  const g = c.getContext("2d");
  g.fillStyle = "#000";
  g.fillRect(0, 0, 800, 480);
  const k = Math.min(800 / bmp.width, 480 / bmp.height);
  const w = bmp.width * k, h = bmp.height * k;
  g.drawImage(bmp, (800 - w) / 2, (480 - h) / 2, w, h);
  return c.toDataURL("image/jpeg", 0.85).split(",")[1];
}

export async function render(el) {
  el.innerHTML = subHead("Fotorahmen", "/einstellungen/lautsprecher") + `
    <p class="sub-intro">Diese Bilder zeigt das Display, wenn am Gerät unter Einstellungen „Fotorahmen: An“ steht.</p>
    <div class="btn-row"><label class="es-btn primary"><span class="ms">add_photo_alternate</span>Fotos hochladen
      <input id="phFile" type="file" accept="image/*" multiple hidden></label></div>
    <p class="sub-intro" id="phMsg"></p>
    <div id="phGrid" style="display:grid;grid-template-columns:repeat(auto-fill,minmax(200px,1fr));gap:12px"></div>`;
  const grid = $("phGrid"), msg = $("phMsg");

  const load = async () => {
    let ids;
    try { ({ ids } = await api.get("/speaker/photos")); } catch (err) { msg.textContent = err.message; return; }
    grid.replaceChildren(...ids.reverse().map((id) => {
      const fig = document.createElement("figure");
      fig.style.cssText = "margin:0;display:flex;flex-direction:column;gap:6px";
      const img = document.createElement("img");
      img.src = `/api/v1/speaker/photos/${encodeURIComponent(id)}`;
      img.loading = "lazy";
      img.alt = "Foto";
      img.style.cssText = "width:100%;aspect-ratio:5/3;border-radius:12px;display:block";
      const del = document.createElement("button");
      del.className = "es-btn danger";
      del.textContent = "Löschen";
      del.onclick = async () => {
        if (!confirm("Dieses Foto löschen?")) return;
        try { await api.del(`/speaker/photos/${encodeURIComponent(id)}`); } catch (err) { toast(err.message); }
        load();
      };
      fig.append(img, del);
      return fig;
    }));
  };

  $("phFile").onchange = async (e) => {
    const files = [...e.target.files];
    let done = 0;
    for (const file of files) {
      msg.textContent = `Lade ${done + 1} von ${files.length} …`;
      try {
        await api.post("/speaker/photos", { data: await shrink(file) });
        done++;
      } catch (err) {
        msg.textContent = `${file.name}: ${err.message}`;
        break;
      }
    }
    if (done === files.length) msg.textContent = `${done} Foto(s) hochgeladen`;
    e.target.value = "";
    load();
  };

  await load();
}
