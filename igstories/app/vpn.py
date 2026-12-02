"""VPN nach Hause für Instagram: ein WireGuard-Profil (z. B. aus der FRITZ!Box) läuft über wireproxy – WireGuard ganz ohne Root
und ohne Netzwerk-Rechte im Container, nach innen ein SOCKS5-Proxy auf 127.0.0.1. Alle Anfragen an Instagram (auch die Downloads)
gehen dann über diesen Proxy und kommen für Instagram aus deinem Heimnetz statt aus dem Rechenzentrum.

Grundsätze:
- Ist ein Profil gesetzt, geht nie etwas direkt raus (Kill-Switch): steht der Tunnel nicht, pausiert der Dienst. Ein Wechsel
  zwischen Server- und Heim-IP sähe für Instagram auffälliger aus als jede der beiden allein.
- Ein neues Profil wird erst übernommen, wenn darüber eine Anfrage ins Internet klappt und die Adresse nicht die des Servers ist.
- Das Profil enthält einen privaten Schlüssel: liegt nur in /data/wg.conf (0600), nach außen gehen nur Endpunkt, Adresse und IP."""
import configparser
import ipaddress
import json
import logging
import os
import socket
import subprocess
import threading
import time
import urllib.request
from pathlib import Path

from .config import get_settings

log = logging.getLogger("igstories")

IP_URL = "https://api.ipify.org?format=json"


class VpnError(RuntimeError):
    pass


def _ip_direct(timeout: float = 10) -> str:
    with urllib.request.urlopen(IP_URL, timeout=timeout) as r:   # noqa: S310 – feste Adresse
        return json.loads(r.read().decode())["ip"]


def _ip_via(proxy: str, timeout: float = 20) -> str:
    import requests
    r = requests.get(IP_URL, timeout=timeout, proxies={"http": proxy, "https": proxy})
    r.raise_for_status()
    return r.json()["ip"]


def parse(text: str) -> tuple[str, dict]:
    """Profil prüfen und für wireproxy aufbereiten. Gibt (bereinigtes Profil, Angaben ohne Schlüssel) zurück.
    FRITZ!Box schreibt z. B. „DNS = 192.168.178.1, fritz.box“ – Namen statt Adressen versteht wireproxy nicht, die fliegen raus."""
    text = (text or "").replace("\r\n", "\n").strip()
    if len(text) > 20000:
        raise VpnError("Datei zu groß für ein WireGuard-Profil")
    cp = configparser.ConfigParser(strict=False, interpolation=None)
    cp.optionxform = str
    try:
        cp.read_string(text)
    except configparser.Error as e:
        raise VpnError("Kein WireGuard-Profil (.conf mit [Interface] und [Peer]; OpenVPN-Profile gehen nicht)") from e
    if not cp.has_section("Interface") or not cp.has_section("Peer"):
        raise VpnError("Kein WireGuard-Profil: [Interface] und [Peer] fehlen (OpenVPN-Profile gehen nicht)")
    itf, peer = cp["Interface"], cp["Peer"]
    for k, sec in (("PrivateKey", itf), ("Address", itf), ("PublicKey", peer), ("Endpoint", peer)):
        if not sec.get(k, "").strip():
            raise VpnError(f"Im Profil fehlt {k}")
    dns = [d.strip() for d in itf.get("DNS", "").split(",") if d.strip()]
    ips = []
    for d in dns:
        try:
            ipaddress.ip_address(d)
            ips.append(d)
        except ValueError:
            pass
    if ips:
        itf["DNS"] = ", ".join(ips)
    elif "DNS" in itf:
        del itf["DNS"]
    allowed = [a.strip() for a in peer.get("AllowedIPs", "").split(",") if a.strip()]
    warn = "" if "0.0.0.0/0" in allowed else ("AllowedIPs ohne 0.0.0.0/0: Internet läuft nicht durch den Tunnel – "
                                               "in der FRITZ!Box beim Gerät „Internet über VPN“ einschalten und neu exportieren")
    for s in [s for s in cp.sections() if s not in ("Interface", "Peer")]:
        cp.remove_section(s)   # eigene Proxy-Abschnitte setzen wir selbst
    lines = []
    for s in ("Interface", "Peer"):
        lines.append(f"[{s}]")
        lines += [f"{k} = {v}" for k, v in cp[s].items()]
        lines.append("")
    info = {"endpoint": peer["Endpoint"].strip(), "address": itf["Address"].split(",")[0].strip(), "warn": warn}
    return "\n".join(lines), info


class Vpn:
    def __init__(self) -> None:
        self.proc: subprocess.Popen | None = None
        self.ok = False
        self.exit_ip = ""
        self.error = ""
        self.checked = 0.0
        self.info: dict = {}
        self._lock = threading.Lock()

    # ---------------- Dateien ----------------
    @property
    def data(self) -> Path:
        return Path(get_settings().ig_data)

    @property
    def conf(self) -> Path:
        return self.data / "wg.conf"

    def configured(self) -> bool:
        return self.conf.is_file()

    @property
    def port(self) -> int:
        return get_settings().ig_vpn_port

    def proxy(self) -> str | None:
        return f"socks5h://127.0.0.1:{self.port}" if self.configured() else None

    def view(self) -> dict:
        if not self.configured():
            return {"configured": False}
        if not self.info:
            try:
                self.info = parse(self.conf.read_text())[1]
            except (OSError, VpnError):
                self.info = {}
        return {"configured": True, "ok": self.ok, "exit_ip": self.exit_ip, "error": self.error, "checked": self.checked,
                "endpoint": self.info.get("endpoint", ""), "address": self.info.get("address", ""), "warn": self.info.get("warn", "")}

    # ---------------- wireproxy ----------------
    def _stop(self) -> None:
        p, self.proc = self.proc, None
        if p and p.poll() is None:
            p.terminate()
            try:
                p.wait(5)
            except subprocess.TimeoutExpired:
                p.kill()

    def _start(self, wg: str) -> None:
        self._stop()
        run = self.data / "wireproxy.conf"
        run.write_text(f"{wg}\n[Socks5]\nBindAddress = 127.0.0.1:{self.port}\n")
        os.chmod(run, 0o600)
        self.proc = subprocess.Popen([get_settings().ig_wireproxy, "-s", "-c", str(run)],   # noqa: S603 – feste Datei
                                     stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
        for _ in range(50):   # höchstens 5 s, bis der Proxy lauscht
            if self.proc.poll() is not None:
                err = (self.proc.stderr.read() or b"").decode(errors="replace").strip().splitlines()
                raise VpnError(f"WireGuard startet nicht: {(err[-1] if err else 'unbekannter Fehler')[:200]}")
            try:
                with socket.create_connection(("127.0.0.1", self.port), timeout=0.2):
                    return
            except OSError:
                time.sleep(0.1)
        raise VpnError("WireGuard startet nicht (Proxy antwortet nicht)")

    def _check(self) -> str:
        try:
            ip = _ip_via(self.proxy() or f"socks5h://127.0.0.1:{self.port}")
        except Exception as e:  # noqa: BLE001
            raise VpnError("Kein Internet über den Tunnel – Endpunkt erreichbar? „Internet über VPN“ an?") from e
        return ip

    def ensure(self, max_age: float = 600) -> str:
        """Vor Anfragen an Instagram: läuft der Tunnel (sonst starten) und kam die letzte Prüfung durch? Wirft VpnError, wenn nicht –
        dann darf nichts raus. Ohne Profil: nichts zu tun."""
        if not self.configured():
            return ""
        with self._lock:
            try:
                if not self.proc or self.proc.poll() is not None:
                    self.ok = False
                    self._start(parse(self.conf.read_text())[0])
                if not self.ok or time.time() - self.checked > max_age:
                    self.exit_ip = self._check()
                    self.ok, self.error, self.checked = True, "", time.time()
            except (VpnError, OSError) as e:
                self.ok, self.error, self.checked = False, str(e)[:300], time.time()
                raise VpnError(self.error) from e
            return self.exit_ip

    def set(self, text: str) -> dict:
        """Neues Profil: erst testen, nur bei Erfolg übernehmen; sonst bleibt das alte (falls es eins gab)."""
        wg, info = parse(text)
        with self._lock:
            try:
                self._start(wg)
                ip = self._check()
                try:
                    if ip == _ip_direct():
                        raise VpnError("Über das Profil kommt dieselbe IP wie vom Server – der Tunnel führt nicht nach Hause")
                except VpnError:
                    raise
                except Exception:  # noqa: BLE001 – direkter Vergleich ist nur eine Zusatzprüfung
                    pass
            except Exception:
                self._stop()
                self.ok = False
                if not self.configured():
                    (self.data / "wireproxy.conf").unlink(missing_ok=True)   # enthält den Schlüssel – ohne Profil nicht liegen lassen
                raise
            self.data.mkdir(parents=True, exist_ok=True)
            tmp = self.conf.with_suffix(".tmp")
            tmp.write_text(text.strip() + "\n")
            os.chmod(tmp, 0o600)
            tmp.replace(self.conf)
            self.info, self.exit_ip, self.ok, self.error, self.checked = info, ip, True, "", time.time()
        log.info("VPN-Profil übernommen (Endpunkt %s, IP %s)", info["endpoint"], ip)
        return self.view()

    def remove(self) -> None:
        with self._lock:
            self._stop()
            for p in (self.conf, self.data / "wireproxy.conf"):
                p.unlink(missing_ok=True)
            self.ok, self.exit_ip, self.error, self.info = False, "", "", {}
        log.info("VPN-Profil entfernt – Anfragen gehen wieder direkt raus")

    def shutdown(self) -> None:
        self._stop()


vpn = Vpn()
