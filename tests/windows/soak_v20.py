"""Measure one Windows interactive session under sustained load and during idle periods."""
import argparse
import ctypes as c
from ctypes import wintypes as w
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import platform
import statistics
import subprocess
import sys
import tempfile
import time

from conpty import Console, api, checked

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "bench"))
from interactive_windows import resource_functions


class Process(c.Structure):
    _fields_ = [("size", w.DWORD), ("usage", w.DWORD), ("pid", w.DWORD),
                ("heap", c.c_size_t), ("module", w.DWORD), ("threads", w.DWORD),
                ("parent", w.DWORD), ("priority", w.LONG), ("flags", w.DWORD),
                ("exe", w.WCHAR * 260)]


snapshot = api("CreateToolhelp32Snapshot", w.HANDLE, w.DWORD, w.DWORD)
first = api("Process32FirstW", w.BOOL, w.HANDLE, c.POINTER(Process))
next_process = api("Process32NextW", w.BOOL, w.HANDLE, c.POINTER(Process))
close = api("CloseHandle", w.BOOL, w.HANDLE)
process_id = api("GetProcessId", w.DWORD, w.HANDLE)
handle_count = api("GetProcessHandleCount", w.BOOL, w.HANDLE, c.POINTER(w.DWORD))


def processes(pid):
    handle = snapshot(2, 0)  # TH32CS_SNAPPROCESS
    checked(handle != c.c_void_p(-1).value)
    try:
        entry = Process(size=c.sizeof(Process))
        checked(first(handle, c.byref(entry)))
        table = {}
        while True:
            table[entry.pid] = entry.parent, entry.threads, entry.exe
            if not next_process(handle, c.byref(entry)):
                checked(c.get_last_error() == 18)  # ERROR_NO_MORE_FILES
                break
        found = {pid}
        while True:
            larger = found | {p for p, (parent, _, _) in table.items() if parent in found}
            if larger == found:
                break
            found = larger
        return table[pid][1], [table[p][2] for p in sorted(found - {pid})]
    finally:
        close(handle)


def statistics_check(samples):
    """Compare stable windows after warmup. Working set can vary under OS pressure."""
    stable = samples[len(samples) // 5:]
    width = max(1, len(stable) // 4)
    bounds = {"private": 2 * 1024**2, "handles": 4, "threads": 1}
    growth = {key: statistics.median(s[key] for s in stable[-width:])
                   - statistics.median(s[key] for s in stable[:width]) for key in bounds}
    if any(s["children"] or s["temp_files"] for s in samples):
        raise AssertionError("a child process or temporary file survived a command batch")
    if any(growth[key] > cap for key, cap in bounds.items()):
        raise AssertionError(f"resource growth after warmup {growth} exceeds {bounds}")
    return growth


def run(args, sample, check_load):
    exe = args.flash.resolve(strict=True)
    cpu, memory = resource_functions()
    with tempfile.TemporaryDirectory(prefix="fsh-soak-") as directory:
        root = Path(directory)
        tmp = root / "temp"
        tmp.mkdir()
        system = Path(os.environ["SystemRoot"])
        env = {key: os.environ[key] for key in ("SystemRoot", "WINDIR", "COMSPEC", "PATHEXT")
               if key in os.environ}
        env.update(HOME=str(root), USERPROFILE=str(root), PATH=os.pathsep.join([os.environ["FSH_TEST_BIN"], str(system / "System32")]),
                   TEMP=str(tmp), TMP=str(tmp), PS1="soak> ", HISTFILE="session.hist",
                   HISTSIZE="500", HISTFILESIZE="2000", HISTCONTROL="ignorespace")
        with Console.open([str(exe), "--norc"], root, env, columns=120) as session:
            session.expect(rb"soak>", plain=True)
            # Each interactive line is acknowledged and checked before sending the next.
            # The acknowledgement is assembled at runtime so an input echo cannot match.
            operations = (
                "(( n += 1 ))",
                "test \"$(printf value)\" = value",
                "printf 'b\\na\\na\\n' | sort -u > sorted && cmp -s sorted expected",
                "read -r word < <(printf 'input\\n') && test \"$word\" = input",
                "printf '%s' '{\"a\":7}' | jq -e '.a == 7' > /dev/null",
                "cmd.exe /d /c exit 9; test $? -eq 9",
                "true & wait $!",
                "touch scratch && mv scratch renamed && rm renamed",
                "test \"$(printf '中文')\" = '中文'",
                "( false ); test $? -eq 1",
            )
            (root / "expected").write_bytes(b"a\nb\n")

            def command(script, serial):
                session.keys((f"{{ {script}; }} && printf 'SOAK-%s\\n' {serial}\r").encode())
                session.expect(rb"SOAK-" + str(serial).encode() + rb"\r*\n[^\n]*soak>", plain=True)

            def measure(phase, number):
                count = w.DWORD()
                checked(handle_count(session.process, c.byref(count)))
                threads, children = processes(process_id(session.process))
                result = dict(phase=phase, commands=number, elapsed_seconds=time.monotonic() - start,
                              cpu_ms=cpu(session.process), **memory(session.process),
                              handles=count.value, threads=threads, children=children,
                              temp_files=sum(p.is_file() for p in tmp.rglob("*")))
                sample(result)

            def history():
                session.keys(b" history\r")
                session.expect(rb"(?m)^\s*500  .*\r*\n[^\n]*soak>", plain=True)
                # The prompt after line 500 also checks that there is no line 501.
                session.discard_consumed()

            start = time.monotonic()
            measure("load", 0)
            for i in range(1, args.commands + 1):
                command(operations[(i - 1) % len(operations)], i)
                if i % 100 == 0 or i == args.commands:
                    measure("load", i)
                    session.discard_consumed()
                if i in (500, 3000, 6000, 10000):
                    history()
            if args.commands:
                session.keys(b" printf 'COUNTER=%s\\n' \"$n\"\r")
                count = (args.commands + len(operations) - 1) // len(operations)
                session.expect(rb"COUNTER=" + str(count).encode() + rb"\r*\n[^\n]*soak>", plain=True)
            check_load()
            remaining = args.idle_seconds
            serial = args.commands
            while remaining > 0:
                interval = min(remaining, args.period)
                measure("idle-before", serial)
                time.sleep(interval)
                measure("idle-after", serial)
                for _ in operations:
                    command(operations[serial % len(operations)], serial + 1)
                    serial += 1
                measure("periodic", serial)
                session.discard_consumed()
                remaining -= interval
            session.keys(b"exit 0\r")
            assert session.exit_code() == 0
        saved = (root / "session.hist").read_bytes().splitlines()
        assert len(saved) == min(serial + 1, 2000), len(saved)
        assert saved[-1] == b"exit 0", saved[-1]
        return len(saved)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("flash", type=Path)
    parser.add_argument("--commands", type=int, default=10_000)
    parser.add_argument("--idle-seconds", type=int, default=0)
    parser.add_argument("--period", type=int, default=300)
    parser.add_argument("--json", type=Path, required=True)
    args = parser.parse_args()
    if min(args.commands, args.idle_seconds) < 0 or args.period < 1 or not (args.commands or args.idle_seconds):
        parser.error("choose a positive workload or idle duration and period")
    samples = []
    report = dict(sha256=hashlib.sha256(args.flash.read_bytes()).hexdigest(), host=platform.platform(),
                  version=subprocess.check_output([str(args.flash.resolve()), "--version"], text=True).strip(),
                  started=datetime.now(timezone.utc).isoformat(), commands=args.commands,
                  idle_seconds=args.idle_seconds, period=args.period, samples=samples, status="running")

    def write():
        tmp = args.json.with_suffix(args.json.suffix + ".tmp")
        tmp.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
        tmp.replace(args.json)

    def sample(result):
        samples.append(result)
        write()
        print(json.dumps(result), flush=True)

    try:
        def check_load():
            report["load_growth"] = statistics_check(samples)
            write()

        report["saved_history"] = run(args, sample, check_load)
        report["growth"] = statistics_check(samples)
        report["idle_cpu_ms"] = sum(b["cpu_ms"] - a["cpu_ms"] for a, b in zip(samples, samples[1:])
                                    if a["phase"] == "idle-before" and b["phase"] == "idle-after")
        report["status"] = "passed"
    except BaseException as exc:
        report.update(status="failed", error=repr(exc))
        raise
    finally:
        report["finished"] = datetime.now(timezone.utc).isoformat()
        write()


if __name__ == "__main__":
    main()
