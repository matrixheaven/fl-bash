"""Run the shell in a real Windows console, optionally hosted by Windows Terminal."""
import argparse
from contextlib import contextmanager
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


def measure_frames(handle, sample, write_events, text_events):
    """Upper bounds from console key injection to the inverted menu row in PrintWindow."""
    user = c.WinDLL("user32", use_last_error=True)
    gdi = c.WinDLL("gdi32", use_last_error=True)

    def bind(lib, name, args, result):
        fn = getattr(lib, name)
        fn.argtypes = args
        fn.restype = result
        return fn

    h = w.HANDLE
    dpi = bind(user, "SetThreadDpiAwarenessContext", [h], h)
    get_rect = bind(user, "GetWindowRect", [h, c.POINTER(w.RECT)], w.BOOL)
    draw = bind(user, "PrintWindow", [h, h, w.UINT], w.BOOL)
    create_dc = bind(gdi, "CreateCompatibleDC", [h], h)
    new_bitmap = bind(gdi, "CreateBitmap", [w.INT, w.INT, w.UINT, w.UINT, h], h)
    select = bind(gdi, "SelectObject", [h, h], h)
    pixel = bind(gdi, "GetPixel", [h, w.INT, w.INT], w.DWORD)
    prev_dpi = dpi(-4)
    rect = w.RECT()
    assert get_rect(handle, c.byref(rect))
    dc = create_dc(None)
    bitmap = new_bitmap(rect.right - rect.left, rect.bottom - rect.top, 1, 32, None)
    old = select(dc, bitmap)
    x, y, row_height = sample
    try:
        def step(key, selected):
            events = text_events(key)
            start = time.perf_counter()
            write_events(events)
            while time.perf_counter() - start < 2:
                assert draw(handle, dc, 2)
                flags = tuple((pixel(dc, x, y + row * row_height) & 255) > 128 for row in (0, 1))
                if flags == selected:
                    return round((time.perf_counter() - start) * 1000, 3)
            raise TimeoutError("Check the sample pixel against the current dark theme, font, and window placement")

        times = []
        for _ in range(21):
            times.append(dict(tab=step("\t", (True, False)),
                              next=step("\t", (False, True)),
                              filter=step("b", (True, False)),
                              cancel=step("\x1b", (False, False))))
            write_events(text_events("\b"))
            time.sleep(.08)
        return times
    finally:
        select(dc, old)
        bind(gdi, "DeleteObject", [h], w.BOOL)(bitmap)
        bind(gdi, "DeleteDC", [h], w.BOOL)(dc)
        dpi(prev_dpi)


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
    class Font(c.Structure):
        _fields_ = [("size", w.ULONG), ("index", w.DWORD), ("x", w.SHORT), ("y", w.SHORT),
                    ("family", w.UINT), ("weight", w.UINT), ("face", w.WCHAR * 32)]

    font = Font(size=c.sizeof(Font))
    k.GetCurrentConsoleFontEx.argtypes = [w.HANDLE, w.BOOL, c.POINTER(Font)]
    font_info = None
    if k.GetCurrentConsoleFontEx(k.GetStdHandle(-11), False, c.byref(font)):
        font_info = dict(face=font.face, cell=[font.x, font.y])
    assert original & 7 == 7
    assert k.SetConsoleCtrlHandler(None, True)
    env = dict(os.environ, HOME=str(root), USERPROFILE=str(root), HISTFILE="", PS1="classic> ",
               PYTHON_BASIC_REPL="1")
    config = json.loads((root / "fixture.json").read_text(encoding="utf-8"))
    if config.get("classic"):
        # conhost can create its own top-level window even if the parent
        # requested SW_HIDE. Keep real keyboard input out of this fixture.
        k.GetConsoleWindow.restype = w.HWND
        wnd = k.GetConsoleWindow()
        u = c.WinDLL("user32", use_last_error=True)
        u.IsWindowVisible.argtypes = [w.HWND]
        u.ShowWindow.argtypes = [w.HWND, w.INT]
        clients = (w.DWORD * 2)()
        assert k.GetConsoleProcessList(clients, 2) == 1 and clients[0] == os.getpid()
        assert wnd
        if u.IsWindowVisible(wnd):
            u.ShowWindow(wnd, 0)
            assert not u.IsWindowVisible(wnd)
        u.GetClassNameW.argtypes = [w.HWND, w.LPWSTR, c.c_int]
        cls = c.create_unicode_buffer(128)
        assert u.GetClassNameW(wnd, cls, len(cls))
        assert cls.value == "ConsoleWindowClass", cls.value
    if config["bin"]:
        env["PATH"] = config["bin"] + os.pathsep + env["PATH"]
    samples = []
    frames = config["frames"]
    if frames:
        env.update(FSH_MODERN="menu,suggest,highlight", PS1="fsh> ")
        env.pop("NO_COLOR", None)
    native = shlex.join([Path(sys.executable).as_posix(), Path(__file__).resolve().as_posix()])
    (root / "nested.rc").write_text("touch nested-ready\n", encoding="utf-8")

    def editing():
        assert k.GetConsoleMode(h, c.byref(mode))
        return (mode.value & 7) == 0

    def text_events(line):
        raw = line.encode("utf-16-le")
        chars = [int.from_bytes(raw[i : i + 2], "little") for i in range(0, len(raw), 2)]
        # Pair each press with its release and set the ordinary virtual keys.
        def vkey(unit):
            if unit in (8, 9, 13, 27, 32):
                return unit
            if 97 <= unit <= 122:
                return unit - 32
            if 65 <= unit <= 90 or 48 <= unit <= 57:
                return unit
            return 0

        return [Event(1, Key(down, 1, vkey(unit), 0, unit, 0))
                for unit in chars for down in (1, 0)]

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
            if frames:
                for name, sequence in [("menu", "cargo \t\t\t"), ("cancel", "\x1b")]:
                    write_events(text_events(sequence))
                    time.sleep(.25)
                    subprocess.run([config["pwsh"], "-NoProfile", "-File",
                                    Path(__file__).with_name("terminal_frame.ps1"),
                                    "-Title", root.name, "-OutputFile", Path(frames) / (name+".png")],
                                   check=True, stdout=subprocess.PIPE, timeout=12)
                if config["pixel"]:
                    handle = int((Path(frames) / "cancel.png.handle").read_text())
                    samples = measure_frames(handle, config["pixel"], write_events, text_events)
                write_events(text_events("\x15"))
            # Native Alt+B with no Unicode unit, Alt+D with a unit, and
            # Ctrl+RightAlt (AltGr) delivering a literal d, not a kill.
            write_events(text_events("echo left right") + [
                Event(1, Key(1, 1, ord("B"), 0, 0, 2)),
                Event(1, Key(1, 1, ord("D"), 0, ord("d"), 2)),
                Event(1, Key(1, 1, ord("D"), 0, ord("d"), 9)),
            ] + text_events("\x19 > word-result\r"))
            result = root / "word-result"
            until(lambda: result.exists() and result.stat().st_size,
                  "Alt word command did not run")
            assert result.read_bytes().strip() == b"left dright", result.read_bytes()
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
                actual = (root / f"{name}-result").read_text().strip()
                assert actual == f"input for {name}", (name, actual, mode.value)
                assert (root / f"{name}-status").read_text().strip() == str(status)
                # Exercise the editor after handoff, including an actual deletion.
                type_line(f"echo {name}X\b-ok > {name}-edit")
                until((root / f"{name}-edit").exists, f"editor did not accept input after {name}")
                until(editing, f"editor did not return after {name}")
                actual = (root / f"{name}-edit").read_text().strip()
                assert actual == f"{name}-ok", (name, actual)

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
            # Console Ctrl+C is asynchronous and can discard typeahead.
            # Wait for Python to unwind the interrupted input before sending
            # the statement that checks its original PID and variable.
            interrupted = "try:\n P('before').write_text(str(os.getpid()))\n time.sleep(30)\nfinally:\n P('interrupted').touch()"
            type_line("import os,time,pathlib; saved=37; P=pathlib.Path; "
                      f"exec({interrupted!r})")
            until((root / "before").exists, "Python statement did not start")
            assert k.GenerateConsoleCtrlEvent(0, 0)
            until((root / "interrupted").exists, "Python did not handle Ctrl+C")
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
    actual = (root / "result.txt").read_text().strip()
    assert actual == "130 42 " + pid, (actual, pid)
    assert k.GetConsoleMode(h, c.byref(mode)) and mode.value == original
    return dict(console_font=font_info, frame_upper_ms=samples, stdin_mode=hex(original), restored_stdin_mode=hex(mode.value),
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
        "git.enabled": False, "update.mode": "none", "window.title": root.name,
        "terminal.integrated.fontFamily": "Consolas", "terminal.integrated.fontSize": 15,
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


@contextmanager
def fixture_directory():
    temp = tempfile.TemporaryDirectory(prefix="fsh-host-")
    try:
        yield temp.name
    finally:
        # VS Code's pty host can retain its private profile log for a short
        # time after the window exits. Retry only that temporary directory.
        end = time.monotonic() + 5
        while True:
            try:
                temp.cleanup()
                break
            except PermissionError:
                if time.monotonic() >= end:
                    raise
                time.sleep(.1)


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
    parser.add_argument("--pixel", type=int, nargs=3, metavar=("X", "Y", "STEP"),
                        help="also measure inverted first row, dark themes only")
    parser.add_argument("--frames", type=Path, help="capture only a dedicated GUI test window")
    args = parser.parse_args()
    if args.pixel and not args.frames:
        parser.error("--pixel requires --frames")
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

    with fixture_directory() as directory:
        root = Path(directory)
        if args.frames:
            if not (args.windows_terminal or args.vscode) or not shutil.which("pwsh.exe"):
                parser.error("frames require a GUI host and PowerShell 7")
            args.frames.mkdir(parents=True, exist_ok=True)
        (root / "fixture.json").write_text(json.dumps(dict(
            classic=not (args.vscode or args.windows_terminal),
            bin=os.environ.get("FSH_TEST_BIN"), frames=str(args.frames.resolve()) if args.frames else "",
            pixel=args.pixel, pwsh=shutil.which("pwsh.exe"))), encoding="utf-8")
        argv = [sys.executable, str(Path(__file__).resolve()), str(exe), "--fixture", directory]
        if args.windows_terminal:
            wt = shutil.which("wt.exe")
            if not wt:
                raise SystemExit("Windows Terminal is unavailable")
            subprocess.run([wt, "-w", "new", "new-tab", "--title", root.name, "--suppressApplicationTitle",
                            "--startingDirectory", directory, *argv], timeout=10, check=True)
            until((root / "fixture-result.txt").exists, "Windows Terminal fixture did not report", 30)
        elif args.vscode:
            vscode_fixture(args.vscode.resolve(strict=True), argv, root)
        else:
            info = subprocess.STARTUPINFO()
            info.dwFlags |= subprocess.STARTF_USESHOWWINDOW
            info.wShowWindow = subprocess.SW_HIDE
            # Allocate the console directly. The fixture verifies that Windows
            # selected a classic console before sending input.
            subprocess.run(argv, creationflags=subprocess.CREATE_NEW_CONSOLE,
                           startupinfo=info, timeout=35, check=False)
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
