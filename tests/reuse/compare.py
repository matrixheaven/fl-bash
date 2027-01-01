"""S196–S200. Offline Windows comparison. See docs/compat/reuse-v2.7.md."""

import argparse
import hashlib
import json
import os
import sys
import tempfile
from contextlib import contextmanager
from pathlib import Path
from statistics import median
from subprocess import PIPE, Popen, run
from threading import Timer
from time import perf_counter

from windows import counters, gone, machine

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "compat-edge"))
from run import environment, frame, text

LOCALES = ("C", "C.UTF-8")
TOOLS = ("fsh", "gnu", "rust")
CHINESE = "a b 中文\nxyz\n".encode()


def execute(exe, *args, data=b"", locale=LOCALES[1]):
    return run(
        [exe, *args],
        cwd=work,
        check=False,
        env=dict(env, LC_ALL=locale, LANG=locale),
        input=data,
        capture_output=True,
        timeout=15,
    )


@contextmanager
def session(exe, *args):
    # A failed readiness handshake must not leave a blocked worker or a hung test.
    with Popen(
        [exe, *args], cwd=work, env=env, stdin=PIPE, stdout=PIPE, stderr=PIPE
    ) as p:
        watchdog = Timer(15, p.kill)
        watchdog.start()
        try:
            yield p
        finally:
            watchdog.cancel()
            watchdog.join()
            if p.poll() is None:
                p.kill()
                p.communicate(timeout=5)


def compare_wc():
    first = "中文 input"
    (work / first).write_bytes(CHINESE)
    (work / "second").write_bytes(b"x y\n")
    fixtures = {
        "S177": (["-w"], CHINESE),
        "crlf": (["-l", "-c", "-w"], b"a b\r\nc\r\n"),
        "nul": (["-w"], b"a\0b c\n"),
        "invalid": (["-w"], b"a \xff b\n"),
        "unicode-space": (["-w"], "a\u3000b\u00a0c".encode()),
        "cross": (["-w"], b"x" * 65535 + "中文 b".encode()),
        "files0": (["-w", "--files0-from=-"], first.encode() + b"\0second\0"),
        "total": (["--total=only", "-w", first, "second"], b""),
        "missing": (["-w", "missing"], b""),
    }
    records = {}
    for locale in LOCALES:
        for key, (argv, data) in fixtures.items():
            results = {}
            for name in TOOLS:
                p = execute(paths[name] / "wc.exe", *argv, data=data, locale=locale)
                results[name] = [p.returncode, text(p.stdout), bool(p.stderr)]
            records[locale + "/" + key] = results
            if key == "S177":
                assert results["fsh"] == [0, "4\n", False], results
            if key == "total" and locale == LOCALES[1]:
                assert results["fsh"] == results["rust"] == [0, "6\n", False], results
            if key == "missing":
                assert all(rc != 0 and error for rc, _, error in results.values()), (
                    results
                )
    return records


def compare_cp():
    src, dst = "新 文件", "旧 文件"
    new, old = b"new\0\r\n", b"old\n"
    records = {}
    for key, args, data, expected in (
        ("decline", ["-i", src, dst], b"n\n", old),
        ("eof", ["-i", src, dst], b"", old),
        ("yes", ["-i", src, dst], b"y\n", new),
        ("missing", ["absent", dst], b"", old),
        ("noclobber", ["-n", src, dst], b"", old),
        ("same", [src, src], b"", old),
    ):
        records[key] = {}
        for name in TOOLS:
            (work / src).write_bytes(new)
            (work / dst).write_bytes(old)
            p = execute(paths[name] / "cp.exe", *args, data=data)
            assert (work / src).read_bytes() == new and (
                work / dst
            ).read_bytes() == expected, (name, key, p)
            records[key][name] = [p.returncode, text(p.stdout), bool(p.stderr)]
            if key in ("missing", "same"):
                assert p.returncode and p.stderr, (name, key, p)
            if key in ("decline", "eof", "yes") and name == "fsh":
                assert p.returncode == int(key != "yes") and p.stderr
    # Cancel while a known child is asking for permission. Do not send a console-wide event.
    for name in TOOLS:
        (work / dst).write_bytes(old)
        with session(paths[name] / "cp.exe", "-i", src, dst) as p:
            assert p.stderr.read(1) and p.poll() is None
        assert (work / src).read_bytes() == new and (work / dst).read_bytes() == old
    return records


def compare_diff():
    helper = paths["rust"] / "patch_bytes.exe"
    fixtures = {
        "crlf": (b"a\r\nb\r\n", b"a\r\nc\r\n"),
        "no-lf": (b"a\nb", b"a\nc"),
        "unicode": (b"one\n", "中文\n".encode()),
        "nul": (b"x\0x\n", b"x\0y\n"),
        "invalid": (b"a\xff\n", b"a\xfe\n"),
        "empty": (b"", b"a\n"),
        "hunks": (b"x\n" + b"a\n" * 15 + b"y\n", b"m\n" + b"a\n" * 15 + b"z\n"),
    }
    records = {}
    for key, (before, after) in fixtures.items():
        (work / "before").write_bytes(before)
        (work / "after").write_bytes(after)
        records[key] = {}
        for style in ("-u", "-c", "-C1"):
            for name in TOOLS if style == "-u" else TOOLS[:2]:
                if name == "rust":
                    p = execute(helper, "create", data=after)
                    assert p.returncode == 0, p
                else:
                    p = execute(
                        paths[name] / "diff.exe",
                        "-a",
                        style,
                        "before",
                        "after",
                        locale="C",
                    )
                    assert p.returncode == 1 and not p.stderr, p
                patch = p.stdout
                (work / "base").write_bytes(before)
                check = execute(
                    paths["gnu"] / "patch.exe",
                    "--binary",
                    "--batch",
                    "--fuzz=0",
                    "base",
                    data=patch,
                    locale="C",
                )
                gnu = check.returncode == 0 and (work / "base").read_bytes() == after
                diffy = None
                if style == "-u":
                    applied = execute(helper, "apply", data=patch)
                    diffy = applied.returncode == 0 and applied.stdout == after
                    assert diffy, (key, name, applied.stderr, patch[:120])
                    assert (work / "before").read_bytes() == before
                assert gnu, (key, name, style, check.stdout, check.stderr, patch[:120])
                records[key][name + style] = [gnu, diffy]
    (work / "patch").write_bytes(
        execute(paths["fsh"] / "diff.exe", "-u", "before", "after", locale="C").stdout
    )
    corrupt = b"--- a\n+++ b\n@@ -1 +1 @@\n-never matches\n+bad\n"
    p = execute(helper, "apply", data=corrupt)
    assert p.returncode and p.stderr and not p.stdout
    return records


def verify_loop(samples):
    # Compare the same role after warm-up. Other loaded DLLs and thread pools may fluctuate.
    early, late = samples[100], samples[1000]
    assert late["handles"] <= early["handles"] + 4, samples
    assert late["threads"] <= early["threads"] + 3, samples
    assert late["private_bytes"] <= early["private_bytes"] + 4 * 1024 * 1024, samples


def repeat_diffy():
    samples = {}
    with session(paths["rust"] / "patch_bytes.exe", "repeat") as p:
        for i in (1, 100, 500, 1000):
            assert p.stdout.readline().strip() == str(i).encode(), i
            samples[i] = counters(p.pid)
            p.stdin.write(b".")
            p.stdin.flush()
        assert p.communicate(timeout=5) == (b"", b"") and p.returncode == 0
    verify_loop(samples)
    return samples


def compare_system():
    rows = []
    volume = work.anchor
    before = machine(volume)
    p = execute(paths["rust"] / "read_system.exe", volume, str(os.getpid()))
    after = machine(volume)
    assert not p.returncode and not p.stderr, p
    keys = [
        "caller",
        "caller_exe",
        "system_pid",
        "system_exe",
        "ram",
        "available",
        "free",
        "volume",
        "volume_free",
        "process_us",
        "memory_us",
        "volume_us",
    ]
    for line in p.stdout.splitlines():
        fields = dict(zip(keys, map(int, line.split()), strict=True))
        assert fields.pop("caller") == os.getpid()
        for k in ("ram", "volume"):
            assert before[k] == fields[k] == after[k], (k, before, fields, after)
        for k in ("available", "volume_free"):
            # Exact equality is impossible while other processes allocate. Keep the deviations.
            fields[k + "_delta"] = min(abs(x[k] - fields[k]) for x in [before, after])
            assert fields[k + "_delta"] < 512 * 1024**2, fields
        assert fields["available"] == fields["free"]
        rows.append(fields)
    assert len(rows) == 3
    for cmd in ["ps", "df", "free"]:
        p = execute(flash, "-c", cmd)
        assert p.returncode == 127, (cmd, p)
    return {"samples": rows, "before": before, "after": after}


def standby():
    # The wire protocol intentionally exits after each request. Inspect both the same
    # parent across all workers, and each sampled worker while blocked after FSHR.
    clients = {}
    workers = {}
    durations = []
    slots = {1, 100, 500, 1000}
    cancellations = {99, 349, 649, 999}
    sentinel = work / "task.pid"
    for i in range(1, 1001):
        locale = LOCALES[i % 2]
        source = ("rust", "fsh")[i // 2 % 2]
        child = dict(env, PATH=str(paths[source]), LC_ALL=locale, FRAME=str(i))
        if i in cancellations:
            child["RUNNER"] = sys.executable
            script = """ "$RUNNER" -I -S -c "import os,time;open('task.pid','w').write(str(os.getpid()));time.sleep(12)"; echo bad > leaked """
            budget = 450
        else:
            script = """command -v wc; printf '%s:%s:' "$FRAME" "$LC_ALL"; printf 'a b 中文\\nxyz\\n' | wc -w"""
            budget = 5000
        start = perf_counter()
        with session(flash, "--standby") as p:
            assert p.stdout.read(4) == b"FSHR"
            if i in slots:
                workers[i] = counters(p.pid)
            out, err = p.communicate(frame(script, work, child, budget), timeout=8)
        if i in cancellations:
            assert p.returncode == 124 and b"timed out" in err and not out, (
                i,
                p.returncode,
                out,
                err,
            )
            assert gone(int(sentinel.read_text())) and not (work / "leaked").exists()
            sentinel.unlink()
        else:
            durations.append((perf_counter() - start) * 1000)
            located, _, out = out.partition(b"\n")
            tool = (paths[source] / "wc.exe").as_posix()
            assert (
                located.decode().casefold() == ("/" + tool[0] + tool[2:]).casefold()
            ), (located, tool)
            assert (p.returncode, out, err) == (0, f"{i}:{locale}:4\n".encode(), b""), (
                i,
                p.returncode,
                out,
                err,
            )
        if i in slots:
            clients[i] = counters(os.getpid())
    verify_loop(clients)
    return {
        "client": clients,
        "ready": workers,
        "completed": len(durations),
        "cancelled": len(cancellations),
        "median_ms": median(durations),
    }


def timings():
    # Wall clock includes creating a child, pumping bytes, and waiting for it to exit.
    command = {}
    for size in [0, 4 * 1024 * 1024]:
        data = b"a b c d\n" * (size // 8)
        values = {k: [] for k in TOOLS}
        for i in range(9):
            for name in TOOLS[i % 3 :] + TOOLS[: i % 3]:
                start = perf_counter()
                p = execute(paths[name] / "wc.exe", "-w", data=data)
                values[name].append(round((perf_counter() - start) * 1000, 3))
                assert not p.returncode and not p.stderr and int(p.stdout) == size // 2
        command[size] = values
    return command


def identity(path):
    return {
        "sha256": hashlib.sha256(path.read_bytes()).hexdigest(),
        "bytes": path.stat().st_size,
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("flash", type=Path)
    parser.add_argument("tools", type=Path, help="isolated installed bin directory")
    parser.add_argument(
        "--gnu", type=Path, default=Path("C:/Program Files/Git/usr/bin")
    )
    parser.add_argument(
        "--rust", type=Path, default=Path("target/verify27/reuse/release")
    )
    parser.add_argument(
        "--json", type=Path, default=Path("target/verify27/reuse/results.json")
    )
    args = parser.parse_args()
    if not __debug__ or sys.maxsize <= 2**32:
        parser.error("requires 64-bit Python with assertions enabled")
    flash = args.flash.resolve(strict=True)
    paths = {
        key: path.resolve(strict=True)
        for key, path in zip(TOOLS, (args.tools, args.gnu, args.rust))
    }
    result = {"flash": identity(flash), "lock": identity(HERE / "Cargo.lock")}
    for name, folder in paths.items():
        commands = ["wc", "cp"] + (
            ["patch_bytes", "read_system"] if name == "rust" else ["diff"]
        )
        if name == "gnu":
            commands.append("patch")
        result[name] = {cmd: identity(folder / (cmd + ".exe")) for cmd in commands}
    with tempfile.TemporaryDirectory(prefix="fsh 中文 ") as tmp:
        work = Path(tmp)
        env = dict(environment(work), PATH="", USERPROFILE=tmp, TMP=tmp, TEMP=tmp)
        result["versions"] = {
            cmd: execute(paths["gnu"] / (cmd + ".exe"), "--version")
            .stdout.splitlines()[0]
            .decode()
            for cmd in result["gnu"]
        }
        for fn in (
            compare_wc,
            compare_cp,
            compare_diff,
            repeat_diffy,
            compare_system,
            timings,
            standby,
        ):
            result[fn.__name__] = fn()
            print(fn.__name__, "OK", flush=True)
    args.json.parent.mkdir(parents=True, exist_ok=True)
    args.json.write_text(
        json.dumps(result, ensure_ascii=False, indent=2) + "\n", encoding="utf8"
    )
