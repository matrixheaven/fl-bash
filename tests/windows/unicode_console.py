"""Check screen cells and cursor in an isolated Windows pseudoconsole."""

import ctypes as c
from ctypes import wintypes as w
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from classic_console import Event, Key, until
from conpty import Console, Coord


class Rect(c.Structure):
    _fields_ = [(name, c.c_short) for name in ("left", "top", "right", "bottom")]


class Info(c.Structure):
    _fields_ = [("size", Coord), ("cursor", Coord), ("attr", w.WORD),
                ("window", Rect), ("max_size", Coord)]


def fixture(exe, work):
    k = c.WinDLL("kernel32", use_last_error=True)
    k.GetStdHandle.argtypes = [w.DWORD]
    k.GetStdHandle.restype = w.HANDLE
    k.GetConsoleScreenBufferInfo.argtypes = [w.HANDLE, c.POINTER(Info)]
    k.ReadConsoleOutputCharacterW.argtypes = [w.HANDLE, w.LPWSTR, w.DWORD, Coord, c.POINTER(w.DWORD)]
    k.WriteConsoleInputW.argtypes = [w.HANDLE, c.POINTER(Event), w.DWORD, c.POINTER(w.DWORD)]
    k.WriteConsoleW.argtypes = [w.HANDLE, w.LPCWSTR, w.DWORD, c.POINTER(w.DWORD), w.LPVOID]
    inp, out = k.GetStdHandle(-10), k.GetStdHandle(-11)

    def keys(text="", vkey=0):
        raw = text.encode("utf-16-le")
        units = [int.from_bytes(raw[i:i + 2], "little") for i in range(0, len(raw), 2)] or [0]
        records = (Event * len(units))(*[Event(1, Key(1, 1, vkey, 0, n, 0)) for n in units])
        written = w.DWORD()
        assert k.WriteConsoleInputW(inp, records, len(records), c.byref(written)), c.WinError(c.get_last_error())
        assert written.value == len(records)

    def screen():
        info = Info()
        assert k.GetConsoleScreenBufferInfo(out, c.byref(info)), c.WinError(c.get_last_error())
        cells = []
        for row in range(min(info.size.y, 10)):
            buf = c.create_unicode_buffer(info.size.x + 1)
            n = w.DWORD()
            assert k.ReadConsoleOutputCharacterW(out, buf, info.size.x, Coord(0, row), c.byref(n))
            cells.append(buf[:n.value])
        return info.size.x, (info.cursor.x, info.cursor.y), cells

    def assert_screen(label, predicate):
        def matches(width, cursor, rows):
            if rows[0].rstrip() != "previous":
                return False
            return predicate(width, (cursor[0], cursor[1] - 1), rows[1:])

        try:
            until(lambda: matches(*screen()), label, timeout=3)
        except TimeoutError as error:
            raise AssertionError((label, screen())) from error

    env = dict(os.environ, HOME=str(work), USERPROFILE=str(work), HISTFILE="", PS1="U> ")
    n = w.DWORD()
    assert k.WriteConsoleW(out, "previous\r\n", 10, c.byref(n), None) and n.value == 10
    with subprocess.Popen([exe, "--noprofile", "--norc"], cwd=work, env=env) as sh:
        try:
            assert_screen("prompt", lambda w, p, r: p == (3, 0) and r[0].startswith("U> "))
            keys("abcdefghijkl中")
            keys("e\u0301🙂")
            keys("\x16\tZ")
            assert_screen("width 18", lambda w, p, r: w == 18 and p == (9, 1)
                          and "中" in r[0] and r[1].startswith("e")
                          and r[1].rstrip().endswith("Z") and not any(s.strip() for s in r[2:]))
            (work / "resize-ready").touch()
            assert_screen("width 12", lambda w, p, r: w == 12 and p == (1, 2) and r[2][0] == "Z")
            keys(vkey=0x25)
            keys("\b\b")
            keys("Q")
            assert_screen("after deleting a tab and emoji", lambda w, p, r:
                          w == 12 and p[1] == 1 and p[0] in (7, 8) and r[1].rstrip().endswith("QZ")
                          and not any(s.strip() for s in r[2:]))
            keys("\b\b")
            keys("X")
            assert_screen("after deleting a combining cluster", lambda w, p, r:
                          p == (6, 1) and "中" in r[1] and r[1].rstrip().endswith("XZ")
                          and not any(s.strip() for s in r[2:]))
            (work / "widen-ready").touch()
            assert_screen("width 22 with cursor still before Z", lambda w, p, r:
                          w == 22 and p == (18, 0) and r[0].rstrip().endswith("XZ")
                          and not any(s.strip() for s in r[1:]))
            keys(vkey=0x2e)  # Delete Z at the cursor.
            keys("文")
            assert_screen("after widening and inserting a wide character", lambda w, p, r:
                          p == (20, 0) and "X文" in r[0] and "Z" not in r[0]
                          and not any(s.strip() for s in r[1:]))
            keys("\x03")
            assert_screen("prompt after clearing edit", lambda w, p, r: r[p[1]].startswith("U> "))
            keys("exit\r")
            assert sh.wait(timeout=3) == 130
        finally:
            if sh.poll() is None:
                sh.kill()


def main():
    if len(sys.argv) == 4:
        fixture(sys.argv[2], Path(sys.argv[3]))
        return
    exe = str(Path(sys.argv[1]).resolve(strict=True))
    with tempfile.TemporaryDirectory(prefix="fsh-unicode-") as directory:
        work = Path(directory)
        command = [sys.executable, str(Path(__file__).resolve()), "--fixture", exe, directory]
        with Console.open(command, work, os.environ, columns=18, rows=12) as term:
            try:
                until((work / "resize-ready").exists, "fixture ready for resize")
                term.resize(12, 12)
                until((work / "widen-ready").exists, "fixture ready to widen")
                term.resize(22, 12)
                assert term.exit_code() == 0
            except Exception:
                print(term.transcript())
                raise
    print("Unicode display columns and cursor survived narrowing, widening and cluster edits.")


if __name__ == "__main__":
    main()
