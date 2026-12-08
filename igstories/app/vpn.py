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


def _split_endpoint(endpoint: str) -> tuple[str, int]:
    ep = endpoint.strip()
    if ep.startswith("["):
        host, sep, rest = ep[1:].partition("]")
        port_s = rest[1:] if sep and rest.startswith(":") else ""
    else:
        host, sep, port_s = ep.rpartition(":")
        if not sep:
            host, port_s = "", ""
    if not host or not port_s.isdigit() or not (1 <= int(port_s) <= 65535):
        raise VpnError(f"Ungültiger Endpunkt „{ep}“ – erwartet wird Adresse:Port")
    return host, int(port_s)


def _has_ipv6_route() -> bool:
    try:
        with socket.socket(socket.AF_INET6, socket.SOCK_DGRAM) as s:
            s.connect(("2606:4700:4700::1111", 53))
            return True
    except OSError:
        return False


def _check_endpoint(endpoint: str) -> None:
    """Prüft vor dem 20-Sekunden-Test, ob der Endpunkt überhaupt erreichbar sein kann (DNS & IPv4/IPv6)."""
    host, port = _split_endpoint(endpoint)
    try:
        addrs = socket.getaddrinfo(host, port, type=socket.SOCK_DGRAM)
    except OSError as e:
        raise VpnError(f"Endpunkt „{host}“ lässt sich nicht auflösen (DNS-Fehler – stimmt die Adresse?)") from e
    has_v4 = any(r[0] == socket.AF_INET for r in addrs)
    has_v6 = any(r[0] == socket.AF_INET6 for r in addrs)
    if not has_v4 and has_v6 and not _has_ipv6_route():
        raise VpnError(f"Endpunkt „{host}“ hat nur IPv6 (z. B. DS-Lite), der Server-Container hat aber nur IPv4 – Tunnel nicht erreichbar")


def _ip_ver(val: str) -> int:
    try:
        return ipaddress.ip_network(val, strict=False).version
    except ValueError:
        return 0


def parse(text: str) -> tuple[str, dict]:
    """Profil prüfen und für wireproxy aufbereiten. Gibt (bereinigtes Profil, Angaben ohne Schlüssel) zurück.
    FRITZ!Box schreibt z. B. „DNS = 192.168.178.1, fritz.box“ (oder zwei DNS-Zeilen) – Namen versteht wireproxy nicht, die fliegen raus.
    Hat das Profil IPv4 im Tunnel, bleiben Address/AllowedIPs/DNS auf IPv4: FRITZ!Box-Profile enthalten oft eine lokale IPv6-ULA
    (fd00:…), über die das öffentliche Internet nicht erreichbar ist (SOCKS5 „Network unreachable“ bei Dual-Stack-Zielen wie Instagram).
    Der äußere Endpoint darf natürlich weiter IPv6 sein (z. B. DS-Lite)."""
    text = (text or "").lstrip("\ufeff").replace("\r\n", "\n").strip()
    if len(text) > 20000:
        raise VpnError("Datei zu groß für ein WireGuard-Profil")
    # Mehrfache DNS-Zeilen (z. B. FRITZ!Box: erst IP, dann „DNS = fritz.box“) einsammeln, bevor configparser die erste überschreibt
    dns_raw: list[str] = []
    in_itf = False
    for line in text.splitlines():
        s = line.strip()
        if s.startswith("[") and s.endswith("]"):
            in_itf = s[1:-1].strip() == "Interface"
        elif in_itf and "=" in s and not s.startswith(("#", ";")):
            k, v = s.split("=", 1)
            if k.strip().lower() == "dns":
                dns_raw.extend(d.strip() for d in v.split(",") if d.strip())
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
    addrs = [a.strip() for a in itf["Address"].split(",") if a.strip()]
    v4_addrs = [a for a in addrs if _ip_ver(a) == 4]
    if v4_addrs:
        itf["Address"] = ", ".join(v4_addrs)
    ips: list[str] = []
    for d in dns_raw or [d.strip() for d in itf.get("DNS", "").split(",") if d.strip()]:
        try:
            ip = ipaddress.ip_address(d)
            if (not v4_addrs or ip.version == 4) and d not in ips:
                ips.append(d)
        except ValueError:
            pass
    if ips:
        itf["DNS"] = ", ".join(ips)
    elif "DNS" in itf:
        del itf["DNS"]
    allowed = [a.strip() for a in peer.get("AllowedIPs", "").split(",") if a.strip()]
    full_tunnel = "0.0.0.0/0" in allowed or ("0.0.0.0/1" in allowed and "128.0.0.0/1" in allowed)
    if v4_addrs:
        v4_allowed = [a for a in allowed if _ip_ver(a) == 4]
        if v4_allowed:
            peer["AllowedIPs"] = ", ".join(v4_allowed)
    warn = "" if full_tunnel else ("AllowedIPs ohne 0.0.0.0/0: Internet läuft nicht durch den Tunnel – "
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
        self.last_error = ""
        self.last_endpoint = ""
        self.last_at = 0.0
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
            if self.last_error:
                return {"configured": False, "last_error": self.last_error, "last_endpoint": self.last_endpoint, "last_at": self.last_at}
            return {"configured": False}
        if not self.info:
            try:
                self.info = parse(self.conf.read_text())[1]
            except (OSError, VpnError):
                self.info = {}
        out = {"configured": True, "ok": self.ok, "exit_ip": self.exit_ip, "error": self.error, "checked": self.checked,
               "endpoint": self.info.get("endpoint", ""), "address": self.info.get("address", ""), "warn": self.info.get("warn", "")}
        if self.last_error:
            out["last_error"] = self.last_error
        return out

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

    def _check(self, endpoint: str = "") -> str:
        try:
            ip = _ip_via(self.proxy() or f"socks5h://127.0.0.1:{self.port}")
        except Exception as e:  # noqa: BLE001
            if self.proc and self.proc.poll() is not None:
                err = (self.proc.stderr.read() or b"").decode(errors="replace").strip().splitlines()
                raise VpnError(f"WireGuard beendet: {(err[-1] if err else 'unbekannter Fehler')[:200]}") from e
            ep = endpoint or self.info.get("endpoint", "")
            where = f"über {ep}" if ep else "über den Tunnel"
            if "timeout" in type(e).__name__.lower() or "timed out" in str(e).lower():
                raise VpnError(f"Zeitüberschreitung {where} – kommt der WireGuard-Port von außen per IPv4 an und ist „Internet über VPN“ aktiv?") from e
            raise VpnError(f"Kein Internet {where} – Endpunkt erreichbar? „Internet über VPN“ an? ({type(e).__name__})") from e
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
                    try:
                        self.exit_ip = self._check()
                    except VpnError:
                        # wireproxy löst den Endpunkt nur beim Start auf. Trennt die FRITZ!Box nachts neu, ändert sich ihre Adresse
                        # (neue IP bzw. neues IPv6-Präfix) – der alte Tunnel zeigt dann ins Leere. Also neu starten und noch einmal prüfen.
                        self._start(parse(self.conf.read_text())[0])
                        self.exit_ip = self._check()
                    self.ok, self.error, self.checked = True, "", time.time()
            except (VpnError, OSError) as e:
                self.ok, self.error, self.checked = False, str(e)[:300], time.time()
                raise VpnError(self.error) from e
            return self.exit_ip

    def set(self, text: str) -> dict:
        """Neues Profil: erst testen, nur bei Erfolg übernehmen; sonst bleibt das alte (falls es eins gab)."""
        info: dict = {}
        try:
            wg, info = parse(text)
            if info.get("warn"):
                raise VpnError(info["warn"])
            _check_endpoint(info["endpoint"])
        except VpnError as e:
            self.last_error, self.last_endpoint, self.last_at = str(e)[:300], info.get("endpoint", ""), time.time()
            raise
        with self._lock:
            try:
                self._start(wg)
                ip = self._check(info["endpoint"])
                try:
                    if ip == _ip_direct():
                        raise VpnError("Über das Profil kommt dieselbe IP wie vom Server – der Tunnel führt nicht nach Hause")
                except VpnError:
                    raise
                except Exception:  # noqa: BLE001 – direkter Vergleich ist nur eine Zusatzprüfung
                    pass
            except Exception as e:
                self._stop()
                self.ok = False
                self.last_error, self.last_endpoint, self.last_at = str(e)[:300], info.get("endpoint", ""), time.time()
                if not self.configured():
                    (self.data / "wireproxy.conf").unlink(missing_ok=True)   # enthält den Schlüssel – ohne Profil nicht liegen lassen
                raise
            self.data.mkdir(parents=True, exist_ok=True)
            tmp = self.conf.with_suffix(".tmp")
            tmp.write_text(text.strip() + "\n")
            os.chmod(tmp, 0o600)
            tmp.replace(self.conf)
            self.info, self.exit_ip, self.ok, self.error, self.checked = info, ip, True, "", time.time()
            self.last_error, self.last_endpoint, self.last_at = "", "", 0.0
        log.info("VPN-Profil übernommen (Endpunkt %s, IP %s)", info["endpoint"], ip)
        return self.view()

    def remove(self) -> None:
        with self._lock:
            self._stop()
            for p in (self.conf, self.data / "wireproxy.conf"):
                p.unlink(missing_ok=True)
            self.ok, self.exit_ip, self.error, self.info = False, "", "", {}
            self.last_error, self.last_endpoint, self.last_at = "", "", 0.0
        log.info("VPN-Profil entfernt – Anfragen gehen wieder direkt raus")

    def shutdown(self) -> None:
        self._stop()


vpn = Vpn()
