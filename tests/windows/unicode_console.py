"""Check screen cells and cursor in an isolated Windows pseudoconsole."""

import argparse
import ctypes as c
from ctypes import wintypes as w
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import traceback

from classic_console import Event, Key, until
from conpty import Console, Coord, Host


class Rect(c.Structure):
    _fields_ = [(name, c.c_short) for name in ("left", "top", "right", "bottom")]


class Info(c.Structure):
    _fields_ = [("size", Coord), ("cursor", Coord), ("attr", w.WORD),
                ("window", Rect), ("max_size", Coord)]


def fixture(exe, work, stress=None, compact=False):
    k = c.WinDLL("kernel32", use_last_error=True)
    k.GetStdHandle.argtypes = [w.DWORD]
    k.GetStdHandle.restype = w.HANDLE
    k.GetConsoleScreenBufferInfo.argtypes = [w.HANDLE, c.POINTER(Info)]
    k.ReadConsoleOutputCharacterW.argtypes = [w.HANDLE, w.LPWSTR, w.DWORD, Coord, c.POINTER(w.DWORD)]
    k.WriteConsoleInputW.argtypes = [w.HANDLE, c.POINTER(Event), w.DWORD, c.POINTER(w.DWORD)]
    k.WriteConsoleW.argtypes = [w.HANDLE, w.LPCWSTR, w.DWORD, c.POINTER(w.DWORD), w.LPVOID]
    inp, out = k.GetStdHandle(-10), k.GetStdHandle(-11)

    def keys(text="", vkey=0, state=0):
        raw = text.encode("utf-16-le")
        units = [int.from_bytes(raw[i:i + 2], "little") for i in range(0, len(raw), 2)] or [0]
        records = (Event * len(units))(*[Event(1, Key(1, 1, vkey, 0, n, state)) for n in units])
        written = w.DWORD()
        assert k.WriteConsoleInputW(inp, records, len(records), c.byref(written)), c.WinError(c.get_last_error())
        assert written.value == len(records)

    def screen():
        info = Info()
        assert k.GetConsoleScreenBufferInfo(out, c.byref(info)), c.WinError(c.get_last_error())
        cells = []
        for row in range(min(info.size.y, 12)):
            buf = c.create_unicode_buffer(info.size.x + 1)
            n = w.DWORD()
            assert k.ReadConsoleOutputCharacterW(out, buf, info.size.x, Coord(0, row), c.byref(n))
            cells.append(buf[:n.value])
        return info.size.x, (info.cursor.x, info.cursor.y), cells

    def assert_screen(label, predicate, *, absolute=False):
        def matches(width, cursor, rows):
            if absolute:
                return predicate(width, cursor, rows)
            if rows[0].rstrip() != "previous":
                return False
            return predicate(width, (cursor[0], cursor[1] - 1), rows[1:])

        try:
            until(lambda: matches(*screen()), label, timeout=3)
        except TimeoutError as error:
            raise AssertionError((label, screen())) from error

    def wait_for_gate(name):
        ready = work / f"{name}-ready"
        go = work / f"{name}-go"
        done = work / f"{name}-done"
        ready.touch()
        until(go.exists, f"parent did not release {name} key")
        return done

    env = dict(os.environ, HOME=str(work), USERPROFILE=str(work), HISTFILE="",
               PS1=r"\[\e[32m\]U> \[\e[0m\]", PS2=r"\e[36mC> \e[0m")
    n = w.DWORD()
    assert k.WriteConsoleW(out, "previous\r\n", 10, c.byref(n), None) and n.value == 10
    with subprocess.Popen([exe, "--noprofile", "--norc"], cwd=work, env=env) as sh:
        try:
            assert_screen("prompt", lambda w, p, r: p == (3, 0) and r[0].startswith("U> "))
            if stress:
                stress(work, keys, assert_screen)
                keys("exit 0\r")
                assert sh.wait(timeout=5) == 0
                return
            keys("abcdefghijkl中")
            family = "👨‍👩‍👧‍👦"
            keys("e\u0301🙂" + family)
            keys("\x16\tZ")
            # Standalone 1.24 projects multi-unit clusters as replacement
            # cells through ReadConsoleOutputCharacterW. Also check the VT
            # stream in the parent before moving across the cluster.
            end = (9, 2) if compact else (1, 3)
            z = (8, 2) if compact else (0, 3)
            tab = (2, 2) if compact else (11, 2)
            assert_screen("width 18", lambda w, p, r: w == 18 and p[1] == 1
                          and "中" in r[0] and (p == (9, 1) if compact else r[1].startswith("e"))
                          and r[1].rstrip().endswith("Z") and not any(s.strip() for s in r[2:]))
            (work / "resize-ready").touch()
            # Wait for the shell's redraw, since the console can reflow
            # the text before the shell has repositioned the cursor.
            assert_screen("width 12", lambda w, p, r: w == 12 and p == end
                          and (r[2].rstrip().endswith("Z") if compact else r[3].rstrip() == "Z")
                          and not any(s.strip() for s in r[end[1] + 1:]))
            keys(vkey=0x25)
            assert_screen("cursor before Z after narrowing", lambda w, p, r: p == z)
            keys(vkey=0x25)
            assert_screen("cursor before the tab", lambda w, p, r: p == tab)
            keys(vkey=0x25)
            assert_screen("cursor before the family emoji", lambda w, p, r: p == (0, 2))
            before = screen()[1]
            done = wait_for_gate("family-right")
            keys(vkey=0x27)
            until(lambda: screen()[1] != before, "right arrow did not cross the family emoji")
            after = screen()[1]
            assert after[1] * 12 + after[0] > before[1] * 12 + before[0], (before, after)
            done.touch()
            done = wait_for_gate("family-left")
            keys(vkey=0x25)
            until(lambda: screen()[1] == before, "left arrow did not return before the family emoji")
            done.touch()
            keys(vkey=0x27)
            until(lambda: screen()[1] == (tab[0], tab[1] + 1), "cursor did not pass the family emoji")
            keys(vkey=0x27)
            until(lambda: screen()[1] == (z[0], z[1] + 1), "cursor did not pass the tab")
            keys(vkey=0x27)
            until(lambda: screen()[1] == (end[0], end[1] + 1), "cursor did not return to the end of the line")
            keys(vkey=0x25)
            until(lambda: screen()[1] == (z[0], z[1] + 1), "cursor did not return before Z")
            keys("\b\b\b")
            keys("Q")
            assert_screen("after deleting a tab and emoji", lambda w, p, r:
                          w == 12 and p[1] >= 1 and any(s.rstrip().endswith("QZ") for s in r)
                          and not any(s.strip() for s in r[p[1] + 1:]))
            keys("\b\b")
            keys("X")
            assert_screen("after deleting a combining cluster", lambda w, p, r:
                          p[1] >= 1 and any("中" in s for s in r)
                          and any(s.rstrip().endswith("XZ") for s in r)
                          and not any(s.strip() for s in r[p[1] + 1:]))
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
            # After the widen the prompt takes three cells, so 19 ASCII
            # characters end exactly at the margin. Check both sides of it.
            keys("cat <<EOF > h\r")
            assert_screen("colored PS2", lambda w, p, r: p[0] == 3 and r[p[1]].startswith("C> "))
            body = "abcdefghijklmnopqrs"
            keys(body + "XYZ")
            assert_screen("wrapped heredoc", lambda w, p, r: p[0] == 3
                          and r[p[1]-1] == "C> " + body and r[p[1]].rstrip() == "XYZ")
            done = wait_for_gate("wrapped")
            keys("\x02" * 4)
            assert_screen("left before margin", lambda w, p, r: p[0] == 21
                          and r[p[1]] == "C> " + body and r[p[1]+1].rstrip() == "XYZ")
            keys("\x06")
            assert_screen("right after margin", lambda w, p, r: p[0] == 0 and r[p[1]].rstrip() == "XYZ")
            done.touch()
            keys("Q")
            assert_screen("insert after margin", lambda w, p, r: p[0] == 1
                          and r[p[1]-1] == "C> " + body and r[p[1]].rstrip() == "QXYZ")
            keys("\x1f")
            assert_screen("undo at margin", lambda w, p, r: p[0] == 0
                          and r[p[1]-1] == "C> " + body and r[p[1]].rstrip() == "XYZ")
            keys("\rEOF\r")
            until((work / "h").exists, "heredoc not executed")
            keys("\x03exit\r")
            assert sh.wait(timeout=3) == 130
            assert (work / "h").read_text() == body + "XYZ\n"
        finally:
            if sh.poll() is None:
                sh.kill()


def main():
    if len(sys.argv) == 4 and sys.argv[1] in ("--fixture", "--compact"):
        work = Path(sys.argv[3])
        try:
            fixture(sys.argv[2], work, compact=sys.argv[1] == "--compact")
        except Exception:
            (work / "fixture-error").write_text(traceback.format_exc(), encoding="utf-8")
            sys.exit(1)
        return
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("exe", type=Path)
    parser.add_argument("--conpty-dll", type=Path)
    args = parser.parse_args()
    exe = str(args.exe.resolve(strict=True))
    host = Host(args.conpty_dll.resolve(strict=True) if args.conpty_dll else None)
    with tempfile.TemporaryDirectory(prefix="fsh-unicode-") as directory:
        work = Path(directory)
        command = [sys.executable, str(Path(__file__).resolve()), "--compact" if args.conpty_dll else "--fixture", exe, directory]
        with Console.open(command, work, dict(os.environ, FSH_MODERN="off"), columns=18, rows=12, host=host) as term:
            try:
                until((work / "resize-ready").exists, "fixture ready for resize")
                if args.conpty_dll:
                    for cluster in ("e\u0301", "🙂", "👨‍👩‍👧‍👦"):
                        term.expect(cluster.encode(), plain=True)
                term.resize(12, 12)
                until((work / "family-right-ready").exists, "fixture ready to cross family emoji")
                output_start = len(term.raw_output())
                (work / "family-right-go").touch()
                until((work / "family-right-done").exists, "right arrow did not finish")
                until(lambda: len(term.raw_output()) > output_start, "right arrow emitted no cursor update")
                assert "👨‍👩‍👧‍👦".encode() not in term.raw_output()[output_start:], \
                    "right arrow redrew the family emoji"
                until((work / "family-left-ready").exists, "fixture ready to return across family emoji")
                output_start = len(term.raw_output())
                (work / "family-left-go").touch()
                until((work / "family-left-done").exists, "left arrow did not finish")
                until(lambda: len(term.raw_output()) > output_start, "left arrow emitted no cursor update")
                assert "👨‍👩‍👧‍👦".encode() not in term.raw_output()[output_start:], \
                    "left arrow redrew the family emoji"
                until((work / "widen-ready").exists, "fixture ready to widen")
                term.resize(22, 12)
                until((work / "wrapped-ready").exists, "wrapped ASCII input")
                # The fixture observes the screen buffer before ConPTY necessarily
                # flushes it to the reader. Fence the initial paint before testing
                # whether cursor movement emits the same prefix again.
                term.expect(b"abcdefghijklmnopqrs", plain=True)
                term.expect(b"XYZ", plain=True)
                output_start = len(term.raw_output())
                (work / "wrapped-go").touch()
                until((work / "wrapped-done").exists, "crossing the margin")
                assert term.exit_code() == 0
                assert b"abcdefgh" not in term.raw_output()[output_start:], "rewrote unchanged prefix"
            except Exception:
                print(term.transcript())
                if (work / "fixture-error").exists():
                    print((work / "fixture-error").read_text(encoding="utf-8"))
                raise
    print("Unicode display columns and cursor survived narrowing, widening and cluster edits.")


if __name__ == "__main__":
    main()
