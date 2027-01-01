"""Paired, offline Windows ConPTY trials. Timings stop at the output pipe."""

import argparse
import gzip
import hashlib
import json
import os
import platform
import re
import statistics
import subprocess
import sys
import tempfile
import time
from concurrent.futures import ProcessPoolExecutor, ThreadPoolExecutor, as_completed
from contextlib import contextmanager
from pathlib import Path

from interactive_windows import Console, Host, measure_keys, resource_functions


def sha(data):
    return hashlib.sha256(data).hexdigest()


def stats(samples):
    data = sorted(samples)
    n = len(data)
    return {
        "p50": statistics.median(data),
        "p95": data[(95 * n - 1) // 100],
        "p99": data[(99 * n - 1) // 100],
        "max": data[-1],
        "samples": samples,
    }


def install(home, assets, count):
    """Prepare a real installed index. Only files, no network or user directories."""
    if not count:
        return None
    store = home / ".fsh/completions-store"
    store.mkdir(parents=True)
    packages = []
    if count == 500:
        files = [synthetic(i) for i in range(count)]
    else:
        files = [
            p.read_bytes() for p in sorted(assets.glob("*.json")) if p.stem != "catalog"
        ]
        files = [body for body in files if "manifest" in json.loads(body)][:count]
    assert len(files) == count
    for body in files:
        meta = json.loads(body)["manifest"]
        digest = sha(body)
        (store / digest).write_bytes(body)
        active = {"sha256": digest, "version": meta["version"], "source": "file"}
        packages.append(
            {
                "id": meta["id"],
                "active": active,
                "previous": None,
                "enabled": True,
                "pinned": False,
            }
        )
    index = {
        "schema": 1,
        "sequence": 0,
        "snapshot": "-",
        "synced": 0,
        "revoked": [],
        "packages": packages,
    }
    body = json.dumps(index, separators=(",", ":")).encode()
    (store / "index.json").write_bytes(body)
    return sha(body)


def synthetic(i):
    name = f"sample-{i:03}"
    manifest = {
        "id": name,
        "command": name,
        "version": "1.0.0",
        "min_fsh": "2.4.0",
        "platform": "all",
        "license": "MIT",
        "author": "fixture",
        "tool": "1",
        "description": "benchmark",
        "example": name + " launch",
        "group": "examples",
        "limits": "fixture",
        "format": 1,
    }
    rule = {
        "schema": 1,
        "command": name,
        "files": "never",
        "subcommands": [{"name": "launch"}, {"name": "config"}],
        "tests": [
            {"line": name + " lau", "candidates": ["launch"]},
            {"line": name + " z", "candidates": []},
        ],
    }
    return json.dumps(
        {"manifest": manifest, "rule": rule}, separators=(",", ":")
    ).encode()


def environment(home, mode):
    root = Path(os.environ["SystemRoot"])
    env = {
        k: os.environ[k]
        for k in ("SystemRoot", "COMSPEC", "WINDIR", "PATHEXT")
        if k in os.environ
    }
    env.update(
        HOME=str(home),
        USERPROFILE=str(home),
        HISTFILE="",
        PS1="ready> ",
        PATH=os.pathsep.join([str(root / "System32"), str(root)]),
    )
    if mode == "off":
        env.update(FSH_MODERN="off", FSH_COMPLETIONS="off")
    return env


@contextmanager
def shell(exe, cwd, env, host):
    with Console.open([str(exe), "--noprofile"], cwd, env, host=host) as s:
        try:
            s.expect(rb"ready>", plain=True)
            yield s
            s.keys(b"\x15exit 0\r")
            assert s.exit_code() == 0
        except Exception:
            print(s.raw_output()[-500:], flush=True)
            raise


def elapsed(start):
    return round((time.perf_counter() - start) * 1_000_000)


def action(session, keys, marker):
    start = time.perf_counter()
    session.keys(keys)
    session.expect(re.escape(marker), plain=True)
    return elapsed(start)


def idle(exe, home, env, host, seconds):
    cpu, memory = resource_functions()
    with shell(exe, home, env, host) as s:
        time.sleep(2)
        begin = cpu(s.process)
        samples = []
        for _ in range(seconds):
            time.sleep(1)
            samples.append(memory(s.process)["working"])
        return {"working_bytes": stats(samples), "cpu_ms": cpu(s.process) - begin}


def query(exe, home, env, host, mode, args):
    if mode == "off":
        # Completion is disabled. Measure only the remaining filename fallback.
        cases = [(b"echo itemA", b"fallback"), (b"echo itemB", b"matched")]
        for draft, result in cases:
            (home / (draft.split()[-1] + result).decode()).touch()
    elif mode == "builtin":
        cases = [(b"cargo bui", b"ld"), (b"cargo che", b"ck")]
    else:
        name = b"sample-499" if mode == "500" else b"accelerate"
        cases = [(name + b" lau", b"nch"), (name + b" con", b"fig")]
        for draft, result in cases:
            raw = subprocess.check_output(
                [exe, "--completions", "query", "--line", draft.decode(), "--json"],
                cwd=home,
                env=env,
            )
            answer = json.loads(raw)
            assert answer["source"] == "installed" and answer["candidates"] == [
                (draft.split()[-1] + result).decode()
            ], answer
    result = {}
    with shell(exe, home, env, host) as s:
        times = []
        for i in range(args.keys + 1):
            draft, suffix = cases[i % 2]
            s.keys(b"\x15" + draft)
            s.expect(
                rb"[\r\n]*".join(bytes([b]) for b in draft.split()[-1]), plain=True
            )
            times.append(action(s, b"\t", suffix))
        result["first_tab_us"] = times[0]
        result["static_us"] = stats(times[1:])
        if mode != "off":
            cold, hot = [], []
            for i in range(args.dynamic):
                # A unique script key and label exclude responses from older generations.
                key = f"fixture{i:04}"
                label = f"Result{i:04}"
                (home / "package.json").write_text(
                    json.dumps({"scripts": {key + label: "unused"}})
                )
                for samples in (cold, hot):
                    s.keys(b"\x15npm run " + key.encode())
                    # ConPTY can clear a menu between two pieces of the
                    # new draft, producing CR/LF even on a single line.
                    s.expect(
                        rb"[\r\n]*".join(bytes([b]) for b in key.encode()), plain=True
                    )
                    samples.append(action(s, b"\t", label.encode()))
                    s.keys(b"\x1b")
            result.update(project_cold_us=stats(cold), project_hot_us=stats(hot))
            menu = []
            for _ in range(args.dynamic):
                s.keys(b"\x15cargo \t")
                s.expect(b"1-5 / 19", plain=True)
                menu.append(action(s, b"b", b"> bench"))
                s.keys(b"\x1b")
            result["filter_us"] = stats(menu)
    return result


def run(args, group, dll, iteration):
    # Stagger fresh-process bursts. Independent pseudoconsoles spend most
    # of each trial waiting for the host's output frame.
    if iteration == 0 and not args.startup_only:
        time.sleep((("off", "builtin", "10", "40", "200", "500").index(group)) * 1.2)
    host = Host(dll)
    name = "standalone" if dll else "system"
    # Use phase-separated temporary profiles. Never share mutable files between sessions.
    with (
        tempfile.TemporaryDirectory(prefix="fsh-terminal-") as temp,
        ThreadPoolExecutor(2) as pool,
    ):
        root = Path(temp)
        report = []
        resources = []
        count = int(group) if group.isnumeric() else 0
        sides = [("before", args.before), ("candidate", args.candidate)]
        for side, exe in sides[:: (-1 if iteration % 2 else 1)]:
            home = root / f"{side}-{iteration}"
            home.mkdir()
            index = install(home, args.assets, count)
            env = environment(home, group)
            row = {"round": iteration + 1, "build": side, "index_sha256": index}
            starts, spawn = [], []
            for n in range(args.starts + 3):
                with shell(exe, home, env, host) as s:
                    if n >= 3:
                        starts.append(elapsed(s.started_at))
                        spawn.append(round((s.spawned_at - s.started_at) * 1_000_000))
            row.update(prompt_us=stats(starts), create_us=stats(spawn))
            if args.startup_only:
                report.append(row)
                continue
            before_idle = sorted(home.iterdir())
            resources.append(pool.submit(idle, exe, home, env, host, args.idle))
            with shell(exe, home, env, host) as s:
                row["key_us"] = stats(
                    [round(x * 1000) for x in measure_keys(s, args.keys)]
                )
            assert before_idle == sorted(home.iterdir()), list(home.iterdir())
            row.update(query(exe, home, env, host, group, args))
            report.append(row)
            print(
                name,
                group,
                side,
                iteration + 1,
                "prompt",
                row["prompt_us"]["p50"],
                "key",
                row["key_us"]["p95"],
                "static",
                row["static_us"]["p95"],
                flush=True,
            )
        if not args.startup_only:
            for row, future in zip(report, resources, strict=True):
                row["idle"] = future.result()
        return name, group, report


def control(args, dll):
    host = Host(dll)
    cmd = [
        sys.executable,
        "-I",
        "-S",
        str(Path(__file__).with_name("interactive_windows.py").resolve()),
        "--echo-control",
    ]
    with tempfile.TemporaryDirectory() as temp:
        records = []
        for _ in range(args.rounds):
            with Console.open(
                cmd, Path(temp), environment(temp, "off"), host=host
            ) as s:
                s.expect(b"ready>", plain=True)
                records.append(
                    stats([round(t * 1000) for t in measure_keys(s, args.keys)])
                )
                s.keys(b"\x04")
                assert s.exit_code() == 0
        return "standalone" if dll else "system", "control_us", records


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before", type=Path)
    parser.add_argument("candidate", type=Path)
    parser.add_argument(
        "--assets", type=Path, required=True, help="unpacked catalog-2 package JSONs"
    )
    parser.add_argument(
        "--conpty-dll", type=Path, required=True, help="trusted standalone conpty.dll"
    )
    parser.add_argument("--json-gz", type=Path, required=True)
    parser.add_argument(
        "--startup-only", action="store_true", help="serial paired launch recheck"
    )
    parser.add_argument("--workers", type=int, default=8)
    parser.add_argument("--standalone-workers", type=int, default=2)
    parser.add_argument("--rounds", type=int, default=3)
    parser.add_argument("--starts", type=int, default=21)
    parser.add_argument("--keys", type=int, default=1000)
    parser.add_argument("--dynamic", type=int, default=100)
    parser.add_argument("--idle", type=int, default=60)
    args = parser.parse_args()
    if (
        min(args.workers, args.rounds, args.starts, args.keys, args.dynamic, args.idle)
        <= 0
    ):
        parser.error("positive sample counts required")
    if not 0 < args.standalone_workers < args.workers:
        parser.error("reserve at least one worker for each host")
    report = {
        "startup_only": args.startup_only,
        "standalone_workers": args.standalone_workers,
        "windows": platform.platform(),
        "before": sha(args.before.read_bytes()),
        "candidate": sha(args.candidate.read_bytes()),
        "conpty_dll": sha(args.conpty_dll.read_bytes()),
        "idle_seconds": args.idle,
        "workers": args.workers,
        "system": {},
        "standalone": {},
    }
    args.before = args.before.resolve(strict=True)
    args.candidate = args.candidate.resolve(strict=True)
    dll = args.conpty_dll.resolve(strict=True)
    modes = ("off", "builtin", "10", "40", "200", "500")
    if args.startup_only:
        report.update(workers=1, standalone_workers=0)
        for dll_path in (None, dll):
            for n in range(args.rounds):
                for mode in modes:
                    host, group, samples = run(args, mode, dll_path, n)
                    report[host].setdefault(group, []).extend(samples)
        args.json_gz.write_bytes(gzip.compress(json.dumps(report).encode(), mtime=0))
        return
    with (
        ProcessPoolExecutor(args.workers - args.standalone_workers) as pool,
        ProcessPoolExecutor(args.standalone_workers) as extra,
    ):
        hosts = [None, dll]
        jobs = [
            pool.submit(run, args, mode, None, n)
            for n in range(args.rounds)
            for mode in modes
        ]
        jobs += [extra.submit(control, args, host) for host in hosts]
        jobs += [
            extra.submit(run, args, mode, dll, n)
            for n in range(args.rounds)
            for mode in modes
        ]
        failures = []
        for job in as_completed(jobs):
            try:
                host, group, samples = job.result()
            except Exception as exc:  # noqa: BLE001 - re-raised after recording complete groups
                failures.append(exc)
                print("failure", repr(exc), flush=True)
                continue
            report[host].setdefault(group, []).extend(samples)
            if group != "control_us":
                report[host][group].sort(key=lambda row: row["round"])
            args.json_gz.write_bytes(
                gzip.compress(
                    json.dumps(report, separators=(",", ":")).encode(), mtime=0
                )
            )
        if failures:
            raise ExceptionGroup("failed matrix groups", failures)


if __name__ == "__main__":
    main()
