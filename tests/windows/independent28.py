"""S257–260. Test unmodified tools and the machine's existing Microsoft Edit."""

import ctypes as c
import os
from pathlib import Path
import subprocess as sp
import sys
import tempfile
import time

from system28 import BIN, ENV, Console, K

SYSTEM = Path(os.environ["SystemRoot"]) / "System32"
SHELL = BIN.parent / "fsh.exe"


def state():
    class Cursor(c.Structure):
        _fields_ = [("size", c.c_uint32), ("visible", c.c_int)]

    K.GetStdHandle.restype = c.c_void_p
    cursor = Cursor()
    modes = []
    for n in (-10, -11):
        h = c.c_void_p(K.GetStdHandle(n))
        mode = c.c_uint32()
        assert K.GetConsoleMode(h, c.byref(mode))
        modes.append(mode.value)
    assert K.GetConsoleCursorInfo(h, c.byref(cursor))
    return modes, cursor.visible, K.GetConsoleCP(), K.GetConsoleOutputCP()


def host():
    before = state()
    sp.run([SHELL, "-c", "edit '中文 file.txt'"], check=True)
    assert state() == before, (state(), before)
    print("RESTORED", flush=True)
    assert input() == "more"
    print("INPUT_OK")


def exercise(root):
    env = dict(
        ENV, HOME=str(root), USERPROFILE=str(root), PATH=str(BIN) + ";" + str(SYSTEM)
    )

    def run(name, *args, rc=0):
        p = sp.run(
            [BIN / (name + ".exe"), *args],
            cwd=root,
            input=b"",
            capture_output=True,
            timeout=10,
            env=dict(env, PATH=""),
        )
        assert p.returncode == rc, (name, p)
        return p.stdout

    page = root / "中文 file.txt"
    if (SYSTEM / "edit.exe").exists():
        print(sp.check_output([SYSTEM / "edit.exe", "--version"]).decode().strip())
        for save in (True, False):
            page.write_bytes(b"HELLO")
            with Console.open(
                [sys.executable, "-B", str(Path(__file__).resolve()), "host"], root, env
            ) as t:
                try:
                    t.expect(b"HELLO")
                    t.keys(b"x")
                    t.expect(b"1:2", plain=True)
                    time.sleep(0.2)
                    if save:
                        t.keys(b"\x13")
                    else:
                        t.keys(b"\x11")
                        t.expect(b"1:2", plain=True)
                        t.keys(b"\x1b")
                        t.expect(b"1:2", plain=True)
                        t.keys(b"\x1a")
                        t.expect(b"1:1", plain=True)
                    time.sleep(0.2)
                    t.keys(b"\x11")
                    t.expect(b"RESTORED")
                    t.keys(b"more\r")
                    t.expect(b"INPUT_OK")
                    assert t.exit_code() == 0
                except Exception:
                    print(save, t.transcript()[-450:], page.read_bytes())
                    raise
            assert page.read_bytes() == (b"xHELLO" if save else b"HELLO")
        print("Edit save, cancel, cursor, modes, exit and input OK")
    else:
        print("SKIP missing System32 Edit")
    sub = root / "sub"
    sub.mkdir()
    (root / ".ignore").write_text("ignored.txt\n")
    (root / "ignored.txt").write_text("needle")
    (root / ".hide.txt").write_text("needle")
    (sub / "binary").write_bytes(b"\0needle\n")
    (sub / "中文 file.txt").write_bytes(b"needle\n")
    names = run("rg", "--no-config", "-l0", "needle", ".").split(b"\0")
    assert len(names) == 2 and names[0].endswith("中文 file.txt".encode()), names
    assert b"\x1b[" in run("rg", "--color=always", "needle", "sub")
    run("rg", "absent", "sub", rc=1)
    run("rg", "[", "sub", rc=2)
    assert b"binary file matches" in run("rg", "needle", "sub/binary")
    assert b"needle" in run("rg", "-a", "needle", "sub/binary")
    assert not run("fd", "hide|ignored")
    assert b"hide" in run("fd", "-H", "hide")
    assert b"ignored" in run("fd", "-I", "ignored")
    outside = root / "other"
    outside.mkdir()
    (outside / "never.txt").touch()
    sp.run(
        [
            str(SYSTEM / "cmd.exe"),
            "/d",
            "/c",
            "mklink",
            "/J",
            r"sub\link",
            str(outside),
        ],
        cwd=root,
        capture_output=True,
        check=True,
    )
    try:
        assert not run("fd", "never", "sub")
        args = run("fd", "-0", "中文", "sub")
        assert args.endswith(b"\0") and args.count(b"\0") == 1
        probe = root / "print.py"
        probe.write_text(
            "import sys;assert len(sys.argv)==2;sys.stdout.buffer.write(sys.argv[1].encode()+b'\\0')"
        )
        cmd = (
            "fd -0 中文 sub | xargs -0 '"
            + Path(sys.executable).as_posix()
            + "' print.py"
        )
        assert sp.check_output([SHELL, "-c", cmd], cwd=root, env=env) == args
    finally:
        (sub / "link").rmdir()
    page.write_bytes("".join(f"ROW{i:04} 中文\n" for i in range(120)).encode())
    assert run("bat", "--no-config", page) == page.read_bytes()
    assert b"Monokai" in run("bat", "--list-themes")
    assert b"\x1b[" in run(
        "bat", "--color=always", "--language=python", "--terminal-width=25", probe
    )
    for less in (True, False):
        args = [
            str(BIN / "bat.exe"),
            "--no-config",
            "--style=plain",
            "--paging=always",
            "--pager=less",
            str(page),
        ]
        with Console.open(
            args, root, dict(env, PATH=str(BIN) if less else ""), columns=35, rows=8
        ) as t:
            t.expect(b"ROW0006")
            if less:
                assert b"ROW0119" not in t.raw_output()
                t.resize(28, 10)
                t.keys(b" ")
                t.expect(b"ROW0012")
                t.keys(b"q")
            else:
                t.expect(b"ROW0119")
            assert t.exit_code() == 0
    print("rg, fd NUL argv, bat with and without less OK")


if __name__ == "__main__":
    assert __debug__
    if len(sys.argv) > 1:
        host()
    else:
        with tempfile.TemporaryDirectory(prefix="独立 ") as td:
            exercise(Path(td))
