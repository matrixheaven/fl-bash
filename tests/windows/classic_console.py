"""Run the shell in a real Windows console, optionally hosted by Windows Terminal."""
import argparse
import ctypes as c
from ctypes import wintypes as w
import hashlib
import os
from pathlib import Path
import json
import platform
import shlex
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


def until(predicate, message, timeout=8):
    start = time.monotonic()
    while not predicate():
        if time.monotonic() - start >= timeout:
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
    env = dict(os.environ, HOME=str(root), USERPROFILE=str(root), HISTFILE="", PS1="classic> ",
               PYTHON_BASIC_REPL="1")
    native = shlex.join([Path(sys.executable).as_posix(), Path(__file__).resolve().as_posix()])
    (root / "nested.rc").write_text("touch nested-ready\n", encoding="utf-8")

    def editing():
        assert k.GetConsoleMode(h, c.byref(mode))
        return (mode.value & 7) == 0

    def text_events(line):
        raw = line.encode("utf-16-le")
        chars = [int.from_bytes(raw[i : i + 2], "little") for i in range(0, len(raw), 2)]
        return [Event(1, Key(1, 1, 13 if u == 13 else 0, 0, u, 0)) for u in chars]

    def write_events(events):
        records = (Event * len(events))(*events)
        written = w.DWORD()
        assert k.WriteConsoleInputW(h, records, len(records), c.byref(written))
        assert written.value == len(records)

    def type_line(line):
        write_events(text_events(line + "\r"))

    with subprocess.Popen([str(exe), "--norc"], cwd=root, env=env) as shell:
        try:
            until(editing, "shell did not start editing")
            # Native Alt+B with no Unicode unit, Alt+D with a unit, and
            # Ctrl+RightAlt (AltGr) delivering a literal d, not a kill.
            write_events(text_events("echo left right") + [
                Event(1, Key(1, 1, ord("B"), 0, 0, 2)),
                Event(1, Key(1, 1, ord("D"), 0, ord("d"), 2)),
                Event(1, Key(1, 1, ord("D"), 0, ord("d"), 9)),
            ] + text_events("\x19 > word-result\r"))
            result = root / "word-result"
            until(lambda: result.exists() and result.read_bytes().strip() == b"left dright",
                  "Alt word editing or AltGr input failed")
            until(editing, "editing did not resume after word test")
            type_line(r"""touch read-ready; read -r value; printf '%s\n' "$value" > read-result""")
            until((root / "read-ready").exists, "read did not start")
            assert not editing(), "read received editor console mode"
            type_line(r"read \ unchanged")
            until(editing, "session did not resume after read")
            assert (root / "read-result").read_text().strip() == r"read \ unchanged"

            for name, status in [("native", 3), ("fullscreen", 0)]:
                type_line(f'{native} --native {name}; printf "%s\\n" "$?" > {name}-status')
                until((root / f"{name}-ready").exists, f"{name} did not start")
                assert not editing(), f"{name} received editor console mode"
                type_line(f"input for {name}")
                until(editing, f"session did not resume after {name}")
                assert (root / f"{name}-result").read_text().strip() == f"input for {name}"
                assert (root / f"{name}-status").read_text().strip() == str(status)
                # Exercise the editor after handoff, including an actual deletion.
                type_line(f"echo {name}X\b-ok > {name}-edit")
                until((root / f"{name}-edit").exists, f"editor did not accept input after {name}")
                until(editing, f"editor did not return after {name}")
                assert (root / f"{name}-edit").read_text().strip() == f"{name}-ok"

            type_line(r'''"$BASH" --rcfile nested.rc; printf '%s\n' "$?" > nested-status''')
            until((root / "nested-ready").exists, "nested shell did not initialize")
            until(editing, "nested shell did not start editing")
            type_line("exit 4")
            until((root / "nested-status").exists, "outer shell did not resume")
            until(editing, "outer shell did not return to editing")
            assert (root / "nested-status").read_text().strip() == "4"

            python = shlex.quote(Path(sys.executable).as_posix())
            type_line(f"{python} -q -s")
            until(lambda: not editing(), "Python did not start")
            type_line("import os,time,pathlib; saved=37; P=pathlib.Path; "
                      "P('before').write_text(str(os.getpid())); time.sleep(30)")
            until((root / "before").exists, "Python statement did not start")
            assert k.GenerateConsoleCtrlEvent(0, 0)
            type_line("P('after').write_text(f'{os.getpid()} {saved}')")
            until(lambda: (root / "after").exists() and (root / "after").stat().st_size,
                  "Python did not resume")
            assert (root / "after").read_text() == (root / "before").read_text() + " 37"
            type_line("raise SystemExit(19)")
            until(editing, "editor did not resume after Python")
            type_line(f'''{python} -c "import pathlib,time; pathlib.Path('once').touch(); time.sleep(30)"''')
            until((root / "once").exists, "Python -c did not start")
            assert k.GenerateConsoleCtrlEvent(0, 0)
            until(editing, "Python -c did not return to the shell")
            type_line("echo $? > once-status")
            until(lambda: (root / "once-status").exists() and (root / "once-status").stat().st_size,
                  "missing Python -c status")
            assert (root / "once-status").read_text().strip() == "130"
            until(editing, "editor did not resume after Python -c")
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
    return dict(stdin_mode=hex(original), restored_stdin_mode=hex(mode.value),
                windows_terminal=bool(os.environ.get("WT_SESSION")),
                terminal_program=os.environ.get("TERM_PROGRAM", ""),
                scenarios=["read", "native console input", "alternate screen",
                           "nested fsh", "editor recovery", "foreground Ctrl+C",
                           "Python same PID and variable after Ctrl+C", "Python -c status 130"])


def native_fixture(name):
    k = c.WinDLL("kernel32", use_last_error=True)
    k.GetStdHandle.argtypes = [w.DWORD]
    k.GetStdHandle.restype = w.HANDLE
    k.GetConsoleMode.argtypes = [w.HANDLE, c.POINTER(w.DWORD)]
    k.SetConsoleMode.argtypes = [w.HANDLE, w.DWORD]
    inp, out = k.GetStdHandle(-10), k.GetStdHandle(-11)
    stdin, stdout = w.DWORD(), w.DWORD()
    assert k.GetConsoleMode(inp, c.byref(stdin)) and stdin.value & 7 == 7
    assert k.GetConsoleMode(out, c.byref(stdout))
    if name == "fullscreen":
        assert k.SetConsoleMode(out, stdout.value | 5)
        print("\x1b[?1049hI12 fullscreen", flush=True)
    try:
        Path(f"{name}-ready").touch()
        Path(f"{name}-result").write_text(input() + "\n", encoding="utf-8")
    finally:
        if name == "fullscreen":
            print("\x1b[?1049l\x1b[?25l", end="", flush=True)
        assert k.SetConsoleMode(inp, stdin.value & ~4)
    return 3 if name == "native" else 0


def vscode_fixture(code, argv, root):
    # The window, extension host, settings and extensions are scoped to the fixture.
    ext = root / "extension"
    ext.mkdir()
    profile = root / "profile" / "User"
    profile.mkdir(parents=True)
    (profile / "settings.json").write_text(json.dumps({
        "telemetry.telemetryLevel": "off", "workbench.enableExperiments": False,
        "terminal.integrated.shellIntegration.enabled": False,
        "terminal.integrated.enablePersistentSessions": False,
        "git.enabled": False, "update.mode": "none",
    }), encoding="utf-8")
    (ext / "package.json").write_text(json.dumps({
        "name": "fsh-i12-fixture", "version": "0.0.1", "publisher": "fsh-test",
        "engines": {"vscode": "^1.80.0"}, "main": "./index.js",
        "activationEvents": ["onStartupFinished"],
    }), encoding="utf-8")
    config = json.dumps(dict(launcher=argv[0], args=argv[1:], cwd=str(root)))
    (ext / "index.js").write_text(
        "const vscode = require('vscode');\n"
        f"const config = {config};\n"
        "exports.activate = () => vscode.window.createTerminal({name: 'fsh I12', "
        "shellPath: config.launcher, shellArgs: config.args, cwd: config.cwd}).show();\n",
        encoding="utf-8",
    )
    cmd = [str(code), "--new-window", "--disable-extensions", "--disable-workspace-trust",
           "--skip-welcome", "--skip-release-notes",
           "--user-data-dir", str(profile.parent), "--extensions-dir", str(root / "extensions"),
           f"--extensionDevelopmentPath={ext}"]
    with subprocess.Popen(cmd, cwd=root, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL) as app:
        try:
            until((root / "fixture-result.txt").exists, "VS Code terminal fixture did not report", 40)
        finally:
            # Target exactly the independently launched test window.
            if app.poll() is None:
                app.terminate()
                app.wait(timeout=8)


def main():
    if len(sys.argv) == 3 and sys.argv[1] == "--native":
        sys.exit(native_fixture(sys.argv[2]))
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("flash", type=Path)
    host = parser.add_mutually_exclusive_group()
    host.add_argument("--windows-terminal", action="store_true")
    host.add_argument("--vscode", type=Path, help="absolute path to an isolated or installed Code.exe")
    parser.add_argument("--fixture", type=Path)
    parser.add_argument("--json", type=Path)
    args = parser.parse_args()
    exe = args.flash.resolve(strict=True)
    if args.fixture:
        rc = 0
        try:
            details = fixture(exe, args.fixture)
        except BaseException:
            result, rc = traceback.format_exc(), 1
        else:
            result = "ok"
            (args.fixture / "fixture-details.json").write_text(json.dumps(details), encoding="utf-8")
        report = args.fixture / "fixture-result.tmp"
        report.write_text(result, encoding="utf-8")
        report.replace(args.fixture / "fixture-result.txt")
        sys.exit(rc)

    with tempfile.TemporaryDirectory(prefix="fsh-host-") as directory:
        root = Path(directory)
        argv = [sys.executable, str(Path(__file__).resolve()), str(exe), "--fixture", directory]
        if args.windows_terminal:
            wt = shutil.which("wt.exe")
            if not wt:
                raise SystemExit("Windows Terminal is unavailable")
            subprocess.run([wt, "-w", "new", "new-tab", "--title", "fl-bash terminal acceptance",
                            "--startingDirectory", directory, *argv], timeout=10, check=True)
            until((root / "fixture-result.txt").exists, "Windows Terminal fixture did not report", 30)
        elif args.vscode:
            vscode_fixture(args.vscode.resolve(strict=True), argv, root)
        else:
            info = subprocess.STARTUPINFO()
            info.dwFlags |= subprocess.STARTF_USESHOWWINDOW
            info.wShowWindow = subprocess.SW_HIDE
            subprocess.run(argv, creationflags=subprocess.CREATE_NEW_CONSOLE, startupinfo=info,
                           timeout=35)
        result = (root / "fixture-result.txt").read_text(encoding="utf-8")
        assert result == "ok", result
        details = json.loads((root / "fixture-details.json").read_text(encoding="utf-8"))
    host = "Windows Terminal" if args.windows_terminal else "VS Code" if args.vscode else "Win32 console"
    if args.json:
        report = dict(host=host, windows=platform.platform(),
                      sha256=hashlib.sha256(exe.read_bytes()).hexdigest(), **details)
        args.json.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print(f"Interactive {host} handoff passed")


if __name__ == "__main__":
    main()
