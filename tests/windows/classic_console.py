"""Run the shell in a real Windows console, optionally hosted by Windows Terminal."""
import argparse
import ctypes as c
from ctypes import wintypes as w
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
import traceback


class Key(c.Structure):
    _fields_ = [("down", w.BOOL), ("repeat", w.WORD), ("vkey", w.WORD),
                ("scan", w.WORD), ("unit", w.WORD), ("state", w.DWORD)]


class Event(c.Structure):
    _fields_ = [("kind", w.WORD), ("key", Key)]


def until(predicate, message):
    start = time.monotonic()
    while not predicate():
        if time.monotonic() - start >= 8:
            raise TimeoutError(message)
        time.sleep(0.01)


def fixture(exe, root):
    k = c.WinDLL("kernel32", use_last_error=True)
    k.GetStdHandle.restype = w.HANDLE
    k.GetStdHandle.argtypes = [w.DWORD]
    k.GetConsoleMode.argtypes = [w.HANDLE, c.POINTER(w.DWORD)]
    k.WriteConsoleInputW.argtypes = [w.HANDLE, c.POINTER(Event), w.DWORD, c.POINTER(w.DWORD)]
    h = k.GetStdHandle(-10)
    mode = w.DWORD()
    assert k.GetConsoleMode(h, c.byref(mode)), c.WinError(c.get_last_error())
    original = mode.value
    assert original & 7 == 7
    assert k.SetConsoleCtrlHandler(None, True)
    env = dict(os.environ, HOME=str(root), USERPROFILE=str(root), HISTFILE="", PS1="classic> ")

    def editing():
        assert k.GetConsoleMode(h, c.byref(mode))
        return (mode.value & 7) == 0

    def type_line(line):
        raw = (line + "\r").encode("utf-16-le")
        chars = [int.from_bytes(raw[i : i + 2], "little") for i in range(0, len(raw), 2)]
        records = (Event * len(chars))(*[Event(1, Key(1, 1, 13 if u == 13 else 0, 0, u, 0)) for u in chars])
        written = w.DWORD()
        assert k.WriteConsoleInputW(h, records, len(records), c.byref(written))
        assert written.value == len(records)

    with subprocess.Popen([str(exe), "--norc"], cwd=root, env=env) as shell:
        try:
            until(editing, "shell did not start editing")
            type_line("x=42; printf '%s\\n' \"$$\" > pid.txt; touch ready; sleep 30")
            until((root / "ready").exists, "foreground command did not start")
            until(lambda: not editing(), "console was not handed to the foreground command")
            assert k.GenerateConsoleCtrlEvent(0, 0), c.WinError(c.get_last_error())
            until(editing, "session did not recover after Ctrl+C")
            type_line("printf '%s %s %s\\n' \"$?\" \"$x\" \"$$\" > result.txt; exit 7")
            assert shell.wait(timeout=8) == 7
        finally:
            if shell.poll() is None:
                shell.kill()
    pid = (root / "pid.txt").read_text().strip()
    assert (root / "result.txt").read_text().strip() == "130 42 " + pid
    assert k.GetConsoleMode(h, c.byref(mode)) and mode.value == original


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("flash", type=Path)
    parser.add_argument("--windows-terminal", action="store_true")
    parser.add_argument("--fixture", type=Path)
    args = parser.parse_args()
    exe = args.flash.resolve(strict=True)
    if args.fixture:
        try:
            fixture(exe, args.fixture)
        except BaseException:
            (args.fixture / "fixture-result.txt").write_text(traceback.format_exc(), encoding="utf-8")
            sys.exit(1)
        (args.fixture / "fixture-result.txt").write_text("ok", encoding="utf-8")
        return

    with tempfile.TemporaryDirectory(prefix="fsh-host-") as directory:
        root = Path(directory)
        argv = [sys.executable, str(Path(__file__).resolve()), str(exe), "--fixture", directory]
        if args.windows_terminal:
            wt = shutil.which("wt.exe")
            if not wt:
                raise SystemExit("Windows Terminal is unavailable")
            subprocess.run([wt, "-w", "new", "new-tab", "--title", "fl-bash v1.3 acceptance",
                            "--startingDirectory", directory, *argv], timeout=10, check=True)
            until((root / "fixture-result.txt").exists, "Windows Terminal fixture did not report")
        else:
            info = subprocess.STARTUPINFO()
            info.dwFlags |= subprocess.STARTF_USESHOWWINDOW
            info.wShowWindow = subprocess.SW_HIDE
            subprocess.run(argv, creationflags=subprocess.CREATE_NEW_CONSOLE, startupinfo=info,
                           timeout=18)
        result = (root / "fixture-result.txt").read_text(encoding="utf-8")
        assert result == "ok", result
    print("Interactive Windows Terminal passed" if args.windows_terminal else "Interactive Win32 console passed")


if __name__ == "__main__":
    main()
