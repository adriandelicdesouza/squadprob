"""Steam server queries for Squad servers (stdlib only): the public A2S protocol that every Steam game
server answers on its query port, and server search through the Steam Web API server list (needs a free key; the old keyless
master server hl2master.steampowered.com is gone).

This queries the public game server, never the game client.

  https://developer.valvesoftware.com/wiki/Server_queries
"""
from __future__ import annotations

import ipaddress
import json
import socket
import struct
from urllib.parse import urlencode
from urllib.request import Request, urlopen

SQUAD_APPID = 393380
HEADER = b"\xff\xff\xff\xff"


class A2SError(Exception):
    pass


def parse_addr(s: str, default_port: int = 27165) -> tuple[str, int]:
    """'1.2.3.4:27165' or 'host' -> (ip, port). Public addresses only."""
    s = (s or "").strip()
    host, _, port = s.rpartition(":") if s.count(":") == 1 else (s, "", "")
    host = host or s
    try:
        p = int(port) if port else default_port
    except ValueError:
        raise A2SError("bad port")
    if not (1 <= p <= 65535):
        raise A2SError("bad port")
    try:
        ip = socket.gethostbyname(host)
    except OSError:
        raise A2SError(f"cannot resolve {host!r}")
    a = ipaddress.ip_address(ip)
    if a.is_private or a.is_loopback or a.is_link_local or a.is_multicast or a.is_reserved or a.is_unspecified:
        raise A2SError("only public server addresses can be queried")
    return ip, p


class Reader:
    def __init__(self, b: bytes):
        self.b, self.i = b, 0

    def byte(self):
        v = self.b[self.i]
        self.i += 1
        return v

    def short(self):
        v = struct.unpack_from("<h", self.b, self.i)[0]
        self.i += 2
        return v

    def long(self):
        v = struct.unpack_from("<l", self.b, self.i)[0]
        self.i += 4
        return v

    def longlong(self):
        v = struct.unpack_from("<Q", self.b, self.i)[0]
        self.i += 8
        return v

    def string(self):
        j = self.b.index(b"\x00", self.i)
        v = self.b[self.i:j].decode("utf-8", "replace")
        self.i = j + 1
        return v

    def more(self):
        return self.i < len(self.b)


def _exchange(sock, addr, payload: bytes) -> bytes:
    """Send a request, follow a challenge if asked, and reassemble split packets."""
    sock.sendto(HEADER + payload, addr)
    data = _recv(sock)
    if data[:1] == b"A":  # S2C_CHALLENGE
        challenge = data[1:5]
        if payload[:1] == b"T":
            sock.sendto(HEADER + payload + challenge, addr)
        else:
            sock.sendto(HEADER + payload[:1] + challenge, addr)
        data = _recv(sock)
    return data


def _recv(sock) -> bytes:
    pkt, _ = sock.recvfrom(65535)
    if pkt[:4] == HEADER:
        return pkt[4:]
    if pkt[:4] != b"\xfe\xff\xff\xff":
        raise A2SError("bad packet")
    parts, total = {}, None
    while True:
        r = Reader(pkt[4:])
        req_id = r.long()
        total = r.byte()
        num = r.byte()
        r.short()  # split size (Source engine)
        if req_id & 0x80000000:
            raise A2SError("compressed replies are not supported")
        parts[num] = pkt[4 + r.i:]
        if len(parts) >= total:
            break
        pkt, _ = sock.recvfrom(65535)
    data = b"".join(parts[i] for i in range(total))
    if data[:4] != HEADER:
        raise A2SError("bad split reply")
    return data[4:]


def parse_info(data: bytes) -> dict:
    if data[:1] != b"I":
        raise A2SError("not an A2S_INFO reply")
    r = Reader(data[1:])
    out = {"protocol": r.byte(), "name": r.string(), "map": r.string(), "folder": r.string(), "game": r.string(),
           "appid": r.short() & 0xFFFF, "players": r.byte(), "max_players": r.byte(), "bots": r.byte()}
    out["server_type"], out["os"] = chr(r.byte()), chr(r.byte())
    out["password"], out["vac"] = bool(r.byte()), bool(r.byte())
    out["version"] = r.string()
    if r.more():
        edf = r.byte()
        if edf & 0x80:
            out["port"] = r.short() & 0xFFFF
        if edf & 0x10:
            out["steamid"] = r.longlong()
        if edf & 0x40:
            r.short()
            r.string()
        if edf & 0x20:
            out["keywords"] = r.string()
    return out


def parse_rules(data: bytes) -> dict:
    if data[:1] != b"E":
        raise A2SError("not an A2S_RULES reply")
    r = Reader(data[1:])
    n = r.short() & 0xFFFF
    rules = {}
    for _ in range(n):
        if not r.more():
            break
        try:
            k = r.string()
            rules[k] = r.string()
        except ValueError:
            break
    return rules


def query(addr: tuple[str, int], timeout: float = 3.0, rules: bool = True) -> dict:
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as s:
        s.settimeout(timeout)
        try:
            info = parse_info(_exchange(s, addr, b"TSource Engine Query\x00"))
            rl = {}
            if rules:
                try:
                    rl = parse_rules(_exchange(s, addr, b"V\xff\xff\xff\xff"))
                except (A2SError, socket.timeout, OSError):
                    rl = {}
        except socket.timeout:
            raise A2SError(f"{addr[0]}:{addr[1]} did not answer (is that the query port?)")
        except OSError as e:
            raise A2SError(f"{addr[0]}:{addr[1]}: {e}")
    return {"info": info, "rules": rl}


def _rule(rules: dict, *names):
    low = {k.lower(): v for k, v in rules.items()}
    for n in names:
        v = low.get(n.lower())
        if v not in (None, ""):
            return v
    return None


def _int(v):
    try:
        return int(v)
    except (TypeError, ValueError):
        return None


def squad_summary(addr: tuple[str, int], q: dict) -> dict:
    """A2S info + rules -> the fields squadprob uses. Squad publishes its layer and teams as rules."""
    info, rules = q["info"], q["rules"]
    players = _int(_rule(rules, "PlayerCount_I", "PlayerCount_i")) or info.get("players", 0)
    return {
        "id": f"{addr[0]}:{addr[1]}",
        "name": info.get("name", ""),
        "players": players,
        "max_players": _int(_rule(rules, "MaxPlayers", "NUMPUBCONN")) or info.get("max_players"),
        "queue": _int(_rule(rules, "PublicQueue_I", "PublicQueue_i")),
        "layer": _rule(rules, "MapName_s", "Layer_s") or info.get("map"),
        "next_layer": _rule(rules, "NextLayer_s", "NextMap_s", "NextLayer"),
        "game_mode": _rule(rules, "GameMode_s"),
        "team1": _rule(rules, "TeamOne_s"),
        "team2": _rule(rules, "TeamTwo_s"),
        "play_time": _int(_rule(rules, "PLAYTIME_I", "PlayTime_I")),
        "version": info.get("version"),
        "game_port": info.get("port"),
        "rules": {k: v for k, v in list(rules.items())[:80]},
    }


# ---------------------------------------------------------------- discovery

def steam_web_list(name: str, key: str, limit: int = 15, timeout: float = 10.0) -> list[dict]:
    """Steam Web API server list (needs a free Steam Web API key)."""
    flt = f"\\appid\\{SQUAD_APPID}" + (f"\\name_match\\*{name}*" if name else "")
    url = "https://api.steampowered.com/IGameServersService/GetServerList/v1/?" + urlencode(
        {"key": key, "filter": flt, "limit": max(1, min(100, limit))})
    req = Request(url, headers={"User-Agent": "squadprob/2"})
    with urlopen(req, timeout=timeout) as r:
        d = json.loads(r.read())
    out = []
    for s in (d.get("response") or {}).get("servers") or []:
        out.append({"id": s.get("addr"), "name": s.get("name", ""), "players": s.get("players", 0),
                    "max_players": s.get("max_players"), "layer": s.get("map"), "game_port": s.get("gameport")})
    out.sort(key=lambda s: -(s["players"] or 0))
    return out[:limit]
