"""Measure Windows interactive startup, key echo, and idle process resources."""
import argparse
import ctypes as c
from ctypes import wintypes as w
import hashlib
import json
import os
from pathlib import Path
import platform
import statistics
import sys
import tempfile
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tests" / "windows"))
from conpty import Console, Host
from classic_console import Event


class Memory(c.Structure):
    _fields_ = [
        ("cb", w.DWORD), ("faults", w.DWORD),
        *[(field, c.c_size_t) for field in (
            "peak_working", "working", "peak_paged_pool", "paged_pool",
            "peak_nonpaged_pool", "nonpaged_pool", "pagefile", "peak_pagefile", "private",
        )],
    ]


def resource_functions():
    k = c.WinDLL("kernel32", use_last_error=True)
    p = c.WinDLL("psapi", use_last_error=True)
    k.GetProcessTimes.argtypes = [w.HANDLE] + [c.POINTER(w.FILETIME)] * 4
    p.GetProcessMemoryInfo.argtypes = [w.HANDLE, c.POINTER(Memory), w.DWORD]

    def cpu(handle):
        result = [w.FILETIME() for _ in range(4)]
        if not k.GetProcessTimes(handle, *map(c.byref, result)):
            raise c.WinError(c.get_last_error())
        return sum((x.dwHighDateTime << 32) | x.dwLowDateTime for x in result[2:]) / 10_000

    def memory(handle):
        result = Memory(cb=c.sizeof(Memory))
        if not p.GetProcessMemoryInfo(handle, c.byref(result), result.cb):
            raise c.WinError(c.get_last_error())
        return dict(working=result.working, private=result.private)

    return cpu, memory


def metrics(samples):
    ordered = sorted(samples)
    p95 = ordered[(95 * len(ordered) - 1) // 100]
    return dict(median=statistics.median(samples), p95=p95, samples=samples)


def echo_control():
    """Echo ASCII in a fresh pseudoconsole using the same two Win32 APIs."""
    k = c.WinDLL("kernel32", use_last_error=True)
    k.GetStdHandle.argtypes = [w.DWORD]
    k.GetStdHandle.restype = w.HANDLE
    k.SetConsoleMode.argtypes = [w.HANDLE, w.DWORD]
    k.ReadConsoleInputW.argtypes = [w.HANDLE, c.POINTER(Event), w.DWORD, c.POINTER(w.DWORD)]
    k.WriteConsoleW.argtypes = [w.HANDLE, w.LPCWSTR, w.DWORD, c.POINTER(w.DWORD), w.LPVOID]
    inp, out = k.GetStdHandle(-10), k.GetStdHandle(-12)
    # Window input only. Output uses processed VT with delayed wrap.
    if not k.SetConsoleMode(inp, 8) or not k.SetConsoleMode(out, 15):
        raise c.WinError(c.get_last_error())
    count = w.DWORD()

    def write(text):
        if not k.WriteConsoleW(out, text, len(text), c.byref(count), None):
            raise c.WinError(c.get_last_error())

    write("ready> ")
    event = Event()
    while True:
        if not k.ReadConsoleInputW(inp, c.byref(event), 1, c.byref(count)):
            raise c.WinError(c.get_last_error())
        if not count.value or event.kind != 1 or not event.key.down:
            continue
        code = event.key.unit
        if code == 4:
            return
        if code == 3:
            write("\r\nready> ")
        elif 32 <= code < 127:
            write(chr(code))


def measure_keys(session, count):
    samples = []
    for i in range(count):
        start = time.perf_counter()
        # Redraw can echo previous keys as well. Wait for a character that
        # has never appeared in the current edit.
        key = bytes([ord("A") + i % 16])
        session.keys(key)
        session.expect(key, plain=True)
        samples.append((time.perf_counter() - start) * 1000)
        if i % 16 == 15:
            session.interrupt()
            session.expect(rb"ready>", plain=True)
    return samples


def main():
    if sys.argv[1:] == ["--echo-control"]:
        echo_control()
        return
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("flash", type=Path)
    parser.add_argument("--conpty-dll", type=Path, help="optional trusted standalone Microsoft conpty.dll")
    parser.add_argument("--starts", type=int, default=21)
    parser.add_argument("--keys", type=int, default=1000)
    parser.add_argument("--idle-seconds", type=int, default=60)
    parser.add_argument("--control-keys", type=int, default=0, help="also measure a minimal Win32 echo loop")
    parser.add_argument("--modern", help="FSH_MODERN features measured with a Windows Terminal profile")
    parser.add_argument("--json", type=Path, required=True)
    args = parser.parse_args()
    if min(args.starts, args.keys, args.idle_seconds) < 1 or args.control_keys < 0:
        parser.error("sample counts must be positive")
    exe = args.flash.resolve(strict=True)
    dll = args.conpty_dll.resolve(strict=True) if args.conpty_dll else None
    host = Host(dll)
    cpu, memory = resource_functions()
    startup, idle = [], []
    with tempfile.TemporaryDirectory(prefix="fsh-interactive-bench-") as directory:
        home = Path(directory)
        root = Path(os.environ["SystemRoot"])
        env = {k: os.environ[k] for k in ("SystemRoot", "COMSPEC", "WINDIR", "PATHEXT") if k in os.environ}
        env.update(HOME=directory, USERPROFILE=directory, HISTFILE="", PS1="ready> ",
                   PATH=os.pathsep.join([str(root / "System32"), str(root)]))

        if args.modern is not None:
            env.update(FSH_MODERN=args.modern, FSH_TERMINAL="windows-terminal")

        for i in range(args.starts + 3):
            with Console.open([str(exe)], home, env, host=host) as session:
                session.expect(rb"ready>", plain=True)
                elapsed = (time.perf_counter() - session.started_at) * 1000
                if i >= 3:
                    startup.append(elapsed)
                session.keys(b"exit\r")
                assert session.exit_code() == 0

        with Console.open([str(exe)], home, env, host=host) as session:
            session.expect(rb"ready>", plain=True)
            keys = measure_keys(session, args.keys)
            session.interrupt()
            session.expect(rb"ready>", plain=True)
            time.sleep(10)
            before = cpu(session.process)
            for _ in range(args.idle_seconds):
                time.sleep(1)
                idle.append(memory(session.process))
            idle_cpu = cpu(session.process) - before
            session.keys(b"exit\r")
            assert session.exit_code() == 130
        if args.control_keys:
            control = [sys.executable, "-I", "-S", str(Path(__file__).resolve()), "--echo-control"]
            with Console.open(control, home, env, host=host) as session:
                session.expect(rb"ready>", plain=True)
                control_keys = measure_keys(session, args.control_keys)
                session.keys(b"\x04")
                assert session.exit_code() == 0

    report = dict(host=platform.platform(), bytes=exe.stat().st_size, modern=args.modern,
                  sha256=hashlib.sha256(exe.read_bytes()).hexdigest(),
                  prompt_ms=metrics(startup), key_ms=metrics(keys),
                  idle_seconds=args.idle_seconds, idle_cpu_ms=idle_cpu,
                  idle_working_bytes=metrics([m["working"] for m in idle]),
                  idle_private_bytes=metrics([m["private"] for m in idle]))
    if dll:
        report["conpty_dll_sha256"] = hashlib.sha256(dll.read_bytes()).hexdigest()
    if args.control_keys:
        report["win32_echo_control_ms"] = metrics(control_keys)
    args.json.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    summary = {k: {m: v for m, v in x.items() if m != "samples"} if isinstance(x, dict) else x
               for k, x in report.items()}
    print(json.dumps(summary, indent=2))


if __name__ == "__main__":
    main()
