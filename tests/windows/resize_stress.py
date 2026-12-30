"""Exercise queued input across ConPTY resizes and inspect the actual screen cells."""
import argparse
import ctypes as c
from ctypes import wintypes as w
import os
from pathlib import Path
import sys
import tempfile
import traceback

from classic_console import until
from conpty import Console, Coord, Host
from unicode_console import fixture

PREFIX = "abcdefghij1234"
TAIL = "567890xyz"
CASES = ("after", "during", "margin", "bounce")
ROUNDS = 20


def width(case, i):
    if case == "margin":
        return 13 if i % 2 == 0 else 17
    if case == "bounce":
        return 40
    return 14 + i % 4 if i % 2 == 0 else 40


def exercise(case, work, keys, check):
    def verify(label, columns, text):
        expected = "U> " + text
        rows = [expected[i:i + columns] for i in range(0, len(expected), columns)]
        row, col = divmod(len(expected), columns)
        check(label, lambda w, p, r: w == columns and p == (col, row)
              and [s.rstrip() for s in r] == [s.rstrip() for s in rows] + [""] * (len(r) - len(rows)))

    old = width(case, -1)
    if case == "after":
        # Corrupt the prompt and leave the live cursor out of sync without
        # queuing a resize. The next append must restore the entire edit.
        k = c.WinDLL("kernel32", use_last_error=True)
        k.GetStdHandle.restype = w.HANDLE
        k.GetStdHandle.argtypes = [w.DWORD]
        k.SetConsoleCursorPosition.argtypes = [w.HANDLE, Coord]
        k.WriteConsoleW.argtypes = [w.HANDLE, w.LPCWSTR, w.DWORD, c.POINTER(w.DWORD), w.LPVOID]
        out = k.GetStdHandle(-11)
        n = w.DWORD()
        keys("abc")
        verify("before drift", old, "abc")
        assert k.SetConsoleCursorPosition(out, Coord(0, 1))
        assert k.WriteConsoleW(out, "?", 1, c.byref(n), None) and n.value == 1
        keys("d")
        verify("recover cursor drift", old, "abcd")
        keys("\x15")
        verify("clear after drift", old, "")
    for i in range(ROUNDS):
        new = width(case, i)
        if case == "after":
            keys(PREFIX + TAIL)
            verify(f"before resize {i}", old, PREFIX + TAIL)
        (work / f"go{i}").touch()
        until((work / f"done{i}").exists, "resize did not finish")
        verify(f"{case} resize {i}", new, PREFIX + TAIL + ("!" if case == "margin" else ""))
        keys("\x15")
        verify(f"{case} clear {i}", new, "")
        old = new


def run(exe, host, case):
    with tempfile.TemporaryDirectory(prefix="fsh-resize-") as directory:
        work = Path(directory)
        command = [sys.executable, str(Path(__file__).resolve()), "--fixture", exe, case]
        with Console.open(command, work, dict(os.environ, FSH_MODERN="off"),
                          columns=width(case, -1), rows=12, host=host) as term:
            error = work / "error"
            for i in range(ROUNDS):
                until(lambda: error.exists() or (work / f"go{i}").exists(), f"{case} round {i}")
                if error.exists():
                    raise AssertionError(error.read_text(encoding="utf-8"))
                if case != "after":
                    term.keys(PREFIX.encode())
                if case == "bounce":
                    term.resize(12, 10)
                term.resize(width(case, i), 12)
                if case != "after":
                    term.keys(TAIL.encode() + (b"Q\x7f!" if case == "margin" else b""))
                (work / f"done{i}").touch()
            assert term.exit_code() == 0, error.read_text(encoding="utf-8") if error.exists() else case
    print(f"{case}: {ROUNDS} resize cycles passed")


if __name__ == "__main__":
    if sys.argv[1:2] == ["--fixture"]:
        try:
            fixture(sys.argv[2], Path.cwd(), lambda *args: exercise(sys.argv[3], *args))
        except Exception:
            Path("error").write_text(traceback.format_exc(), encoding="utf-8")
            sys.exit(1)
    else:
        parser = argparse.ArgumentParser(description=__doc__)
        parser.add_argument("exe", type=Path)
        parser.add_argument("--conpty-dll", type=Path)
        args = parser.parse_args()
        host = Host(args.conpty_dll.resolve(strict=True) if args.conpty_dll else None)
        for case in CASES:
            run(str(args.exe.resolve(strict=True)), host, case)
