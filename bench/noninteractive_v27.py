"""S223 Windows. Serial A/B, independent CLI invocations and single-frame standby."""

import argparse
import ctypes
import gzip
import hashlib
import json
import math
import os
import platform
import random
import shutil
import statistics
import subprocess as sp
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tests/compat-edge"))
from run import environment, frame

ROUNDS = 3
LOOKUPS = 128
DIR_COUNT = 2048
MIB = 1024 * 1024
PAYLOAD = 4 * MIB
VERSIONS = ("base", "candidate")


def install(root, shell, tools):
    binary = root / "bin"
    binary.mkdir(parents=True)
    info = {}
    for name, source in (("fsh.exe", shell), ("fsh-tools.exe", tools)):
        dest = (root if name == "fsh.exe" else binary) / name
        shutil.copyfile(source, dest)
        info[name] = hashlib.sha256(dest.read_bytes()).hexdigest()
    for name in ("ls", "wc", "gzip", "cat"):
        (binary / (name + ".exe")).hardlink_to(binary / "fsh-tools.exe")
    return info


def fixture(root):
    rng = random.Random(27)
    payload = b"".join(
        f"2026-12-29 00:{i % 60:02}:00 test fsh file={rng.randrange(10000):04} code={rng.randrange(1000):03} status=ok user=sample\n".encode()
        for i in range(PAYLOAD // 60 + 1)
    )[:PAYLOAD]
    if len(payload) != PAYLOAD:
        raise ValueError(len(payload))
    work = root / "work"
    work.mkdir()
    (work / "case.sh").write_bytes(b"printf ok\n")
    large = work / "large"
    large.mkdir()
    for i in range(DIR_COUNT):
        (large / f"item-{i:04}.txt").touch()
    directories = [root / f"empty-{i:02}" for i in range(12)]
    for folder in directories:
        folder.mkdir()
    names = b"".join(f"item-{i:04}.txt\n".encode() for i in range(DIR_COUNT))
    return work, payload, directories, names


def tasks(root, fixture_data):
    work, payload, directories, names = fixture_data
    env = environment(root)
    binary = root / "bin"
    shell = root / "fsh.exe"
    env.update(
        HOME=str(root), USERPROFILE=str(root), PATH=str(binary), BASH_ENV="", ENV=""
    )
    script = "printf ok"

    def enqueue(name, args, expected=b"ok", data=b"", var=env, exe=shell):
        return name, (work, var, [exe, *args], data, expected)

    yield enqueue("-c", ["-c", script])
    yield enqueue("-lc", ["-lc", script])
    yield enqueue("script", ["case.sh"])
    yield enqueue("standby", ["--standby"], data=frame(script, work, env, 20000))
    yield enqueue("pipeline", ["-c", "printf abc | cat | wc -c"], b"3\n")
    yield enqueue(
        "long-pipeline", ["-c", "cat | " * 11 + "wc -c"], b"1048576\n", payload[:MIB]
    )
    yield enqueue("wc-via-fsh", ["-c", "wc -c"], b"4194304\n", payload)
    yield enqueue("wc-direct-empty", ["-c"], b"0\n", exe=binary / "wc.exe")
    yield enqueue("wc-direct", ["-c"], b"4194304\n", payload, exe=binary / "wc.exe")
    yield enqueue("ls-large", ["-1", "large"], names, exe=binary / "ls.exe")
    yield enqueue("gzip", ["-nc"], None, payload, exe=binary / "gzip.exe")
    yield enqueue("command-once", ["-c", "command -v wc"], "once")
    yield enqueue(
        "standby-once", ["--standby"], "once", frame("command -v wc", work, env, 20000)
    )
    for k, parts in (
        ("path-control", [binary]),
        ("path-empty", []),
        ("path-single", [binary]),
        ("hash-single", [binary]),
        ("path-multi", [*directories, binary]),
        (
            "path-stale",
            [*[d.with_name("stale-" + d.name) for d in directories], binary],
        ),
    ):
        options = dict(env, PATH=os.pathsep.join(map(str, parts)))
        query = ":" if k == "path-control" else "command -v wc"
        lookup = f"for ((i=0;i<{LOOKUPS};++i)); do hash -r; {query}; done; :"
        if k == "hash-single":
            lookup = (
                f"for ((i=0;i<{LOOKUPS};++i)); do hash -r; hash wc; done; hash -t wc"
            )
        expected = {"path-empty": b"", "path-control": b"", "hash-single": "once"}.get(
            k, "paths"
        )
        yield enqueue(
            k,
            ["--standby"],
            expected,
            frame(lookup, work, options, 20000),
            options,
        )


def measure(work, env, args, data, expected):
    standby = args[1] == "--standby"
    t0 = time.perf_counter_ns()
    with sp.Popen(
        args, cwd=work, env=env, stdin=sp.PIPE, stdout=sp.PIPE, stderr=sp.PIPE
    ) as child:
        t1 = time.perf_counter_ns()
        try:
            if standby and child.stdout.read(4) != b"FSHR":
                raise RuntimeError((args, "missing FSHR"))
            t2 = time.perf_counter_ns() if standby else t1
            out, err = child.communicate(data, timeout=30)
            t3 = time.perf_counter_ns()
        except BaseException:
            child.kill()
            child.communicate()
            raise
    if child.returncode or err:
        raise RuntimeError((args, child.returncode, err[:500]))
    if expected in ("paths", "once"):
        lines = out.lower().replace(b"\\", b"/").splitlines()
        selected = (Path(env["HOME"]) / "bin" / "wc.exe").as_posix()
        posix = ("/" + selected[0] + selected[2:]).encode().lower()
        valid = lines == [posix] * (1 if expected == "once" else LOOKUPS)
    elif expected is None:
        valid = gzip.decompress(out) == data
    else:
        valid = out == expected
    if not valid:
        raise ValueError((args, len(out), out[:120], str(expected)[:120]))
    return [
        round((b - a) / 1e6, 6) for a, b in ((t0, t3), (t0, t1), (t1, t2), (t2, t3))
    ] + [len(out)]


def percentiles(values):
    vals = sorted(values)
    return [
        statistics.median(vals),
        *[vals[math.ceil(p * len(vals)) - 1] for p in (0.95, 0.99)],
    ]


def stats(rounds):
    result = {}
    for version in VERSIONS:
        rows = [row for r in rounds for row in r[version]]
        result[version] = {
            k: percentiles([x[j] for x in rows])
            for j, k in enumerate(("wall", "create", "ready", "run", "out_bytes"))
        }
    for k in ("wall", "create", "run"):
        result[k + "_pct"] = round(
            100 * (result["candidate"][k][0] / result["base"][k][0] - 1), 3
        )
    return result


def cpu_times():
    values = [ctypes.c_ulonglong() for _ in range(3)]
    if not ctypes.windll.kernel32.GetSystemTimes(*(ctypes.byref(v) for v in values)):
        raise ctypes.WinError()
    return tuple(v.value for v in values)


def busy(start):
    idle, kernel, user = (b - a for a, b in zip(start, cpu_times()))
    return round(100 * (1 - idle / (kernel + user)), 2) if kernel + user else None


def batch(all_tasks, keys, samples):
    raw = {k: [] for k in keys}
    for r in range(ROUNDS):
        for k in keys:
            part = {v: [] for v in VERSIONS}
            before = cpu_times()
            for i in range(samples):
                order = reversed(VERSIONS) if (i + r) % 2 else VERSIONS
                for v in order:
                    part[v].append(measure(*all_tasks[v][k]))
            part["cpu_pct"] = busy(before)
            raw[k].append(part)
            if r == ROUNDS - 1:
                summary = stats(raw[k])
                print(
                    k,
                    *(round(summary[v]["wall"][0], 3) for v in VERSIONS),
                    summary["wall_pct"],
                    summary["run_pct"],
                    flush=True,
                )
    return {k: {"summary": stats(raw[k]), "rounds": raw[k]} for k in keys}


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for key in ("base_shell", "base_tools", "new_shell", "new_tools", "report"):
        p.add_argument(key, type=Path)
    p.add_argument("--samples", type=int, default=21)
    p.add_argument(
        "--quick",
        action="store_true",
        help="Only retest shell startup and single-directory lookup",
    )
    args = p.parse_args()
    if os.name != "nt" or args.samples < 1:
        p.error("Requires Windows and positive --samples")
    result = {
        "platform": platform.platform(),
        "python": platform.python_version(),
        "samples": args.samples,
        "rounds": ROUNDS,
        "lookups": LOOKUPS,
        "entries": DIR_COUNT,
        "order": "AB,BA alternating within sample pairs. Start AB in rounds 1/3 and BA in 2.",
        "columns": ["wall_ms", "create_ms", "ready_ms", "run_ms", "stdout_bytes"],
        "quantiles": ["p50", "p95", "p99"],
    }
    args.report.parent.mkdir(exist_ok=True, parents=True)

    def save():
        args.report.write_text(
            json.dumps(result, separators=(",", ":")) + "\n", encoding="utf8"
        )

    with tempfile.TemporaryDirectory(prefix="fsh-ab-") as tmp:
        root = Path(tmp)
        result["base"] = install(root / "A", args.base_shell, args.base_tools)
        result["candidate"] = install(root / "B", args.new_shell, args.new_tools)
        f = fixture(root)
        result["payload"] = {
            "bytes": len(f[1]),
            "sha256": hashlib.sha256(f[1]).hexdigest(),
        }
        jobs = {v: dict(tasks(root / d, f)) for v, d in zip(VERSIONS, ("A", "B"))}
        keys = list(jobs["base"])
        if args.quick:
            keys = [
                k
                for k in keys
                if k
                in (
                    "-c",
                    "-lc",
                    "script",
                    "standby",
                    "command-once",
                    "standby-once",
                    "path-single",
                    "hash-single",
                    "path-control",
                    "path-empty",
                )
            ]
        for k in keys:
            for v in VERSIONS:
                measure(*jobs[v][k])
        baseline = cpu_times()
        time.sleep(2)
        result["pretest_cpu_pct"] = busy(baseline)
        print("Initial CPU %", result["pretest_cpu_pct"], flush=True)
        print("Case, A/B median (ms), wall Δ%, run Δ%", flush=True)
        result["initial"] = batch(jobs, keys, args.samples)
        save()
        rerun = [
            k
            for k in keys
            if any(
                result["initial"][k]["summary"][part + "_pct"] > 5
                for part in ("wall", "create", "run")
            )
        ]
        print("Repeating:", rerun, flush=True)
        result["repeat"] = batch(jobs, rerun, args.samples)
        save()


if __name__ == "__main__":
    main()
