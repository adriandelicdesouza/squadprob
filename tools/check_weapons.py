#!/usr/bin/env python3
"""Summarise the mortar calculator's WEAPONS table (crates/core/src/mortar.rs) and check it for drift.

  python3 tools/check_weapons.py                      # structured summary + sanity checks, no network
  python3 tools/check_weapons.py --json               # the same as JSON (for CI)
  python3 tools/check_weapons.py --fetch URL          # also compare against an upstream JSON list
  python3 tools/check_weapons.py --upstream FILE      # compare against a local upstream JSON file

Upstream JSON is a list of objects (or an object with a "weapons" list) keyed by "name", holding any of the
Weapon fields below; only the fields present upstream are compared. Fields are compared with a tolerance
of 1e-3, and a name present on one side only is reported.

Exit codes: 0 = table parsed, checks pass and no drift; 1 = the table could not be read or a sanity check
failed; 2 = drift against upstream; 3 = the upstream could not be fetched or parsed.
"""
from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path
from urllib.request import Request, urlopen

DEFAULT_SOURCE = Path(__file__).resolve().parent.parent / "crates" / "core" / "src" / "mortar.rs"

SCALARS = ["velocity", "gravity_scale", "min_distance", "moa", "decel", "decel_time",
           "min_elev", "max_elev", "readout_offset"]
DAMAGE = ["max", "start", "end", "falloff"]

TABLE_RE = re.compile(r"pub const WEAPONS: \[Weapon; (\d+)\] = \[(.*?)\n\];", re.S)
ENTRY_RE = re.compile(r"^\s*Weapon \{(.*)\},\s*$", re.M)


def _num(body: str, key: str) -> float:
    m = re.search(rf"\b{key}: (-?[0-9.]+)", body)
    if not m:
        raise ValueError(f"missing field {key}")
    return float(m.group(1))


def parse(text: str) -> dict:
    """Parse the WEAPONS table. Raises ValueError when the table or an entry is malformed."""
    t = TABLE_RE.search(text)
    if not t:
        raise ValueError("WEAPONS table not found")
    declared = int(t.group(1))
    weapons = []
    for e in ENTRY_RE.finditer(t.group(2)):
        body = e.group(1)
        name = re.search(r'name: "([^"]*)"', body)
        unit = re.search(r"unit: AimUnit::(\w+)", body)
        arc = re.search(r"arc: Arc::(\w+)", body)
        if not (name and unit and arc):
            raise ValueError(f"entry missing name/unit/arc: {body[:60]!r}")
        w = {"name": name.group(1), "unit": unit.group(1), "arc": arc.group(1)}
        for k in SCALARS:
            w[k] = _num(body, k)
        dmg = re.search(r"damage: Damage \{(.*?)\}", body)
        if not dmg:
            raise ValueError(f"{w['name']}: missing damage")
        w["damage"] = {k: _num(dmg.group(1), k) for k in DAMAGE}
        weapons.append(w)
    return {"declared": declared, "weapons": weapons}


def sanity(parsed: dict) -> list[str]:
    """Problems that make the table wrong on its own, independent of upstream."""
    problems = []
    ws = parsed["weapons"]
    if len(ws) != parsed["declared"]:
        problems.append(f"table declares {parsed['declared']} weapons, found {len(ws)}")
    names = [w["name"] for w in ws]
    for dup in sorted({n for n in names if names.count(n) > 1}):
        problems.append(f"duplicate name: {dup}")
    for w in ws:
        n = w["name"]
        if w["min_elev"] >= w["max_elev"]:
            problems.append(f"{n}: min_elev {w['min_elev']} >= max_elev {w['max_elev']}")
        if w["velocity"] <= 0:
            problems.append(f"{n}: non-positive velocity")
        if w["moa"] <= 0:
            problems.append(f"{n}: non-positive moa")
        if w["damage"]["end"] < w["damage"]["start"]:
            problems.append(f"{n}: damage end < start")
        if (w["decel"] == 0) != (w["decel_time"] == 0):
            problems.append(f"{n}: decel and decel_time must both be zero or both set")
    return problems


def compare(parsed: dict, upstream: list[dict]) -> list[str]:
    """Differences between the table and upstream, one line each."""
    local = {w["name"]: w for w in parsed["weapons"]}
    up = {u["name"]: u for u in upstream if "name" in u}
    diffs = []
    for n in sorted(set(up) - set(local)):
        diffs.append(f"{n}: in upstream, missing from table")
    for n in sorted(set(local) - set(up)):
        diffs.append(f"{n}: in table, missing from upstream")
    for n in sorted(set(local) & set(up)):
        for k in SCALARS + ["unit", "arc"]:
            if k in up[n] and up[n][k] != local[n][k] and not (
                    isinstance(up[n][k], (int, float)) and abs(up[n][k] - local[n][k]) <= 1e-3):
                diffs.append(f"{n}: {k} table={local[n][k]} upstream={up[n][k]}")
        for k in DAMAGE:
            ud = (up[n].get("damage") or {}).get(k)
            if ud is not None and abs(ud - local[n]["damage"][k]) > 1e-3:
                diffs.append(f"{n}: damage.{k} table={local[n]['damage'][k]} upstream={ud}")
    return diffs


def load_upstream(data) -> list[dict]:
    if isinstance(data, dict):
        data = data.get("weapons")
    if not isinstance(data, list) or not all(isinstance(x, dict) for x in data):
        raise ValueError("upstream must be a list of weapon objects or {\"weapons\": [...]}")
    return data


def fetch(url: str, timeout: float = 20.0):
    req = Request(url, headers={"Accept": "application/json", "User-Agent": "squadprob-check-weapons"})
    with urlopen(req, timeout=timeout) as r:  # noqa: S310 - URL is supplied by the operator
        return json.loads(r.read().decode("utf-8"))


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--source", type=Path, default=DEFAULT_SOURCE, help="path to mortar.rs")
    ap.add_argument("--json", action="store_true", help="print the summary as JSON")
    ap.add_argument("--fetch", metavar="URL", help="fetch upstream JSON from URL and compare")
    ap.add_argument("--upstream", metavar="FILE", type=Path, help="compare against a local upstream JSON file")
    args = ap.parse_args(argv)

    try:
        parsed = parse(args.source.read_text())
    except (OSError, ValueError) as e:
        print(f"error: cannot read WEAPONS from {args.source}: {e}", file=sys.stderr)
        return 1
    problems = sanity(parsed)

    diffs: list[str] | None = None
    fetch_error = None
    if args.fetch or args.upstream:
        try:
            data = fetch(args.fetch) if args.fetch else json.loads(args.upstream.read_text())
            diffs = compare(parsed, load_upstream(data))
        except (OSError, ValueError) as e:
            fetch_error = str(e)

    summary = {
        "source": str(args.source),
        "count": len(parsed["weapons"]),
        "declared": parsed["declared"],
        "weapons": [w["name"] for w in parsed["weapons"]],
        "problems": problems,
        "upstream_checked": diffs is not None,
        "drift": diffs or [],
        "upstream_error": fetch_error,
    }
    if args.json:
        print(json.dumps(summary, indent=2))
    else:
        print(f"{summary['count']} weapons (table declares {summary['declared']})")
        for n in summary["weapons"]:
            print(f"  - {n}")
        for p in problems:
            print(f"PROBLEM: {p}")
        if fetch_error:
            print(f"UPSTREAM ERROR: {fetch_error}")
        elif diffs is not None:
            print("no drift" if not diffs else f"{len(diffs)} drift item(s):")
            for d in diffs:
                print(f"DRIFT: {d}")

    if problems:
        return 1
    if fetch_error:
        return 3
    if diffs:
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main())
