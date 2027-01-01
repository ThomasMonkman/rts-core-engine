#!/usr/bin/env python3
"""Runs FAF's co-op missions headless on this engine, each in a game of its own,
and says which ran to the end without a Lua error.

    python3 dev/coop/run_missions.py                      every mission, 10 game minutes
    python3 dev/coop/run_missions.py holy_raid red_rev    those whose folder has the text
    python3 dev/coop/run_missions.py --minutes 30 --keep-alive

Needs checkouts beside this repository (or named by the options): FAForever/fa,
FAForever/fa-coop and FAForever/faf-coop-maps; and a release build
(`cargo build --release`) or --engine. The game is found as the engine finds it
(RTS_GAME_DIR). No FAF client is needed: the script makes a stand-in for its folder
that runs fa-coop's own init_coop.lua on the checkouts.

Nobody plays: a mission gets one idle player, with the first faction it offers. The
interface runs too (--headless-with-ui): a mission's opening waits for its camera moves
and movies, and without one it never starts. "parts" counts the parts of the mission
that opened, its start included; "enemies" the most units its scripted armies had;
"over at" when it ended: an idle player loses what has to be defended. Each mission's whole log is
in the output folder. Exits with 1 if any mission failed.
"""

import argparse
import os
import re
import subprocess
import sys
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parent.parent
TICKS_PER_MINUTE = 600


def checkout(path: Path, name: str, has: str) -> Path:
    if not (path / has).exists():
        sys.exit(f"{path} isn't a checkout of FAForever/{name} (no {has} in it): clone it there, or name another folder with the option")
    return path.resolve()


def link(target: Path, at: Path) -> None:
    """A folder link; on Windows a junction, which needs no rights of its own."""
    try:
        at.symlink_to(target, target_is_directory=True)
    except OSError:
        import _winapi

        _winapi.CreateJunction(str(target), str(at))


def stand_in_client(at: Path, fa: Path, coop: Path, maps: Path) -> Path:
    """A folder laid out as the FAF client's, on the checkouts."""
    (at / "bin").mkdir(parents=True)
    (at / "vault").mkdir()
    link(maps, at / "vault" / "maps")
    (at / "fa_path.lua").write_text(f'fa_path = ""\ncustom_vault_path = "{(at / "vault").as_posix()}"\n', encoding="utf-8")
    # The engine finds a FAF client by this file; the co-op one beside it runs.
    (at / "bin" / "init_faf.lua").write_text("", encoding="utf-8")
    init = (coop / "init_coop.lua").read_text(encoding="utf-8")
    # In brackets: the engine points a plainly quoted locationOfRepository at the
    # init file's own checkout (docs/guides/packaging.md).
    for name, folder in (("locationOfRepositoryCoop", coop), ("locationOfRepository", fa)):
        init, count = re.subn(rf"(?m)^local {name}\s*=.*$", f"local {name} = ('{folder.as_posix()}')", init)
        if count != 1:
            sys.exit(f"{coop / 'init_coop.lua'} has no line `local {name} = ...` to set")
    (at / "bin" / "init_coop.lua").write_text(init, encoding="utf-8")
    return at


def run(engine: Path, client: Path, out: Path, scenario: Path, args) -> dict:
    folder = scenario.parent.name
    faction = re.search(r"factions\s*=\s*\{\s*\{\s*['\"](\w+)", scenario.read_text(encoding="utf-8", errors="replace"))
    log = out / f"{folder}.log"
    script = out / f"{folder}.lua"
    script.write_text(f"local KeepAlive = {str(args.keep_alive).lower()}\n" + (HERE / "watch_mission.lua").read_text(encoding="utf-8"), encoding="utf-8")
    command = [
        str(engine), "--game-type", "faf-coop-campaigns", "--headless-with-ui", "--ticks", str(args.minutes * TICKS_PER_MINUTE),
        "--map", f"/maps/{folder}/{scenario.name}".lower(), "--faction", faction[1] if faction else "uef",
        "--difficulty", str(args.difficulty), "--script", str(script), "--log", str(log),
    ]
    start = time.monotonic()
    try:
        code = subprocess.run(command, env={**os.environ, "RTS_FA": str(client)}, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=args.timeout * 60, check=False).returncode
    except subprocess.TimeoutExpired:
        code = "timeout"
    script.unlink()
    text = log.read_text(encoding="utf-8", errors="replace") if log.exists() else ""
    # The game only warns about a script that doesn't load, and carries on without it.
    errors = [line for line in text.splitlines() if " ERROR " in line or "SCR_LuaDoFileConcat: Loading" in line]
    return {
        "folder": folder,
        "ok": code == 0 and not errors and "sim ticks complete" in text,
        "exit": code,
        "errors": errors,
        "parts": text.count("coop mission: part at "),
        "enemies": max((int(n) for n in re.findall(r"coop mission: (\d+) scripted units", text)), default=0),
        "over": re.search(r"coop mission: over at (\d+) s", text),
        "seconds": time.monotonic() - start,
    }


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("mission", nargs="*", help="part of a mission's folder name (default: every mission)")
    parser.add_argument("--minutes", type=int, default=10, help="game minutes to run each for (default 10)")
    parser.add_argument("--difficulty", type=int, default=3, choices=(1, 2, 3), help="1 easy, 2 normal, 3 hard (default 3)")
    parser.add_argument("--keep-alive", action="store_true", help="the player's commander can't die, so the later parts are reached")
    parser.add_argument("--jobs", type=int, default=1, help="missions to run at once (default 1; each takes 1-2 GB)")
    parser.add_argument("--timeout", type=int, default=60, help="real minutes before a mission is stopped (default 60)")
    exe = "rts-core-engine.exe" if os.name == "nt" else "rts-core-engine"
    parser.add_argument("--engine", type=Path, default=REPO / "target" / "release" / exe)
    parser.add_argument("--fa", type=Path, default=REPO.parent / "fa")
    parser.add_argument("--coop", type=Path, default=REPO.parent / "fa-coop")
    parser.add_argument("--maps", type=Path, default=REPO.parent / "faf-coop-maps")
    parser.add_argument("--out", type=Path, default=REPO / "target" / "coop-missions", help="where the logs go (default target/coop-missions)")
    args = parser.parse_args()

    if not args.engine.is_file():
        sys.exit(f"no engine at {args.engine}: run `cargo build --release`, or give --engine")
    fa = checkout(args.fa, "fa", "lua/version.lua")
    coop = checkout(args.coop, "fa-coop", "init_coop.lua")
    maps = checkout(args.maps, "faf-coop-maps", "X1CA_Coop_001")
    wanted = [m.lower() for m in args.mission]
    scenarios = sorted(s for s in maps.glob("*/*_scenario.lua") if not wanted or any(w in s.parent.name.lower() for w in wanted))
    if not scenarios:
        sys.exit("no mission's folder has that in its name")
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)

    failed = 0
    with tempfile.TemporaryDirectory(prefix="coop-client-") as temp, ThreadPoolExecutor(args.jobs) as pool:
        client = stand_in_client(Path(temp) / "client", fa, coop, maps)
        for r in pool.map(lambda s: run(args.engine.resolve(), client, out, s, args), scenarios):
            failed += not r["ok"]
            print(f"{'ok    ' if r['ok'] else 'FAILED'} {r['folder']:<42} parts {r['parts']:<3} enemies {r['enemies']:<5} errors {len(r['errors']):<4} {r['seconds']:5.0f} s"
                  + (f"  over at {int(r['over'][1]) // 60}:{int(r['over'][1]) % 60:02}" if r["over"] else "") + ("" if r["exit"] == 0 else f"  exit {r['exit']}"), flush=True)
            for line in r["errors"][:3]:
                print(f"         {line[:300]}", flush=True)
        # Only the link: the maps are the checkout's.
        vault = client / "vault" / "maps"
        vault.unlink() if vault.is_symlink() else os.rmdir(vault)
    print(f"{len(scenarios) - failed} of {len(scenarios)} missions ran {args.minutes} game minutes without a Lua error; logs in {out}")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
