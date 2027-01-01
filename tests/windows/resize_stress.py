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
        # Guard the lower boundary as well as the "previous" row above.
        k.WriteConsoleOutputCharacterW.argtypes = [w.HANDLE, w.LPCWSTR, w.DWORD, Coord, c.POINTER(w.DWORD)]
        def lower(text):
            assert k.WriteConsoleOutputCharacterW(out, text, len(text), Coord(0, 10), c.byref(n))
            assert n.value == len(text)
        lower("below")
        keys("a")
        check("lower sentinel", lambda w, p, r: p == (4, 0) and r[0].rstrip() == "U> a"
              and r[9].rstrip() == "below" and not any(x.strip() for x in r[1:9]))
        lower("     ")
        keys("bc")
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
    # Check committed bytes after all the resizes. Feed UTF-16 key records
    # directly. This covers committed text but not an IME candidate window.
    keys("printf '%s' '中文 e\u0301🙂' > saved\r")
    saved = work / "saved"
    until(lambda: saved.exists() and saved.read_bytes() == "中文 e\u0301🙂".encode(),
          f"{case} committed text")


def menu_scroll(work, keys, assert_screen):
    def check(label, predicate):
        assert_screen(label, predicate, absolute=True)

    # Leave the prompt at the bottom so displaying the menu scrolls the buffer.
    keys("\r" * 9 + "echo sentinel\rcargo ")
    check("bottom", lambda w, p, r: p == (9, 11) and r[10].rstrip() == "sentinel")

    def selected(name, page):
        check(name, lambda w, p, r: p == (9, 5) and r[4].rstrip() == "sentinel"
              and r[5].rstrip() == "U> cargo" and sum("cargo" in s for s in r) == 1
              and [s.split()[1] for s in r if s.startswith("> ")] == [name]
              and [s.strip() for s in r if " / 19" in s] == [page]
              and (not r[11].strip() if page.startswith("16-") else r[11].strip() == page))

    names = ("add bench build check clean clippy doc fetch fmt init install metadata "
             "new publish remove run test tree update").split()
    for i, name in enumerate(names):
        keys("\t", 9)
        start = i // 5 * 5
        shown = names[start:start+5]
        end = start + len(shown)
        check(name, lambda w, p, r: p == (9, 5) and r[4].rstrip() == "sentinel"
              and [s[2:].split()[0] for s in r[6:6+len(shown)] if s[2:].strip()] == shown
              and [s.split()[1] for s in r if s.startswith("> ")] == [name]
              and r[6+len(shown)].strip() == f"{start+1}-{end} / 19"
              and not any(s.strip() for s in r[7+len(shown):]))
    keys("\t", 9)
    selected("add", "1-5 / 19")
    keys("\t", 9, 0x10)  # Shift+Tab wraps onto the short final page.
    selected("update", "16-19 / 19")
    keys(vkey=0x21)  # Page Up
    selected("publish", "11-15 / 19")
    keys(vkey=0x22)  # Page Down
    selected("update", "16-19 / 19")
    keys("\x1b", 27)
    check("dismiss", lambda w, p, r: p == (9, 5) and r[5].rstrip() == "U> cargo"
          and not any(s.strip() for s in r[6:]))
    keys("bld")
    keys("\t", 9)
    check("weak choice", lambda w, p, r: p == (12, 5) and r[5].rstrip() == "U> cargo bld"
          and r[6].startswith("> build") and not any(s.strip() for s in r[7:]))
    keys("\r", 13)
    check("accepted", lambda w, p, r: p == (15, 5) and r[5].rstrip() == "U> cargo build"
          and not any(s.strip() for s in r[6:]))
    keys("\x1f")
    check("undo", lambda w, p, r: p == (12, 5) and r[5].rstrip() == "U> cargo bld")
    keys("\x15")


def run(exe, host, case, mode):
    with tempfile.TemporaryDirectory(prefix="fsh-resize-") as directory:
        work = Path(directory)
        command = [sys.executable, str(Path(__file__).resolve()), "--fixture", exe, case]
        env = dict(os.environ)
        if mode != "default":
            env["FSH_MODERN"] = mode
        else:
            env.pop("FSH_MODERN", None)
        with Console.open(command, work, env,
                          columns=width(case, -1), rows=12, host=host) as term:
            error = work / "error"
            if case == "menu":
                assert term.exit_code() == 0, error.read_text(encoding="utf-8") if error.exists() else case
                print(f"{mode} menu scroll passed")
                return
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
    print(f"{mode} {case}: {ROUNDS} resize cycles passed")


if __name__ == "__main__":
    if sys.argv[1:2] == ["--fixture"]:
        try:
            if sys.argv[3] == "menu":
                fixture(sys.argv[2], Path.cwd(), menu_scroll)
            else:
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
        for mode in ("all", "default", "menu"):
            run(str(args.exe.resolve(strict=True)), host, "menu", mode)
        for mode in ("off", "default"):
            for case in CASES:
                run(str(args.exe.resolve(strict=True)), host, case, mode)
