"""Persist one Windows shell across editing, foreground work, and 100 interrupts."""
import argparse
from contextlib import contextmanager
import os
from pathlib import Path
import re
import shlex
import sys
import tempfile

from conpty import Console
from classic_console import until


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("flash", type=Path)
    parser.add_argument("--interrupts", type=int, default=100)
    parser.add_argument("--failure-log", type=Path, default=Path("target/interactive-failure.txt"))
    args = parser.parse_args()
    exe = str(args.flash.resolve(strict=True))
    python = shlex.quote(Path(sys.executable).as_posix())
    with tempfile.TemporaryDirectory(prefix="fsh-v13-") as directory:
        work = Path(directory) / "work"
        home = Path(directory) / "独立 home"
        work.mkdir()
        home.mkdir()
        root = Path(os.environ["SystemRoot"])
        env = {k: os.environ[k] for k in ("SystemRoot", "COMSPEC", "WINDIR", "PATHEXT") if k in os.environ}
        env.update(HOME=str(home), USERPROFILE=str(home), TMP=str(home), TEMP=str(home), TMPDIR=str(home),
                   PATH=os.pathsep.join([str(root / "System32"), str(root)]))
        (home / ".fshrc").write_text("PS1='v13> '\nPS2='more> '\n", encoding="utf-8")
        (work / "external.py").write_text(
            "import ctypes, sys\n"
            "from ctypes import wintypes as w\n"
            "kernel = ctypes.WinDLL('kernel32', use_last_error=True)\n"
            "kernel.GetStdHandle.restype = w.HANDLE\n"
            "kernel.GetConsoleMode.argtypes = (w.HANDLE, ctypes.POINTER(w.DWORD))\n"
            "kernel.SetConsoleMode.argtypes = (w.HANDLE, w.DWORD)\n"
            "handle = kernel.GetStdHandle(-10)\n"
            "mode = w.DWORD()\n"
            "assert kernel.GetConsoleMode(handle, ctypes.byref(mode))\n"
            "print('EXTMODE=' + str(mode.value & 7), flush=True)\n"
            "print('EXTGOT=' + input(), flush=True)\n"
            "assert kernel.SetConsoleMode(handle, mode.value & ~4)\n"
            "sys.exit(3)\n",
            encoding="utf-8",
        )
        (work / "args.py").write_text(
            "import sys\n"
            "print('ARG=' + sys.argv[1].encode('unicode_escape').decode())\n",
            encoding="utf-8",
        )
        (work / "中文 文件.txt").write_text("found\n", encoding="utf-8")
        script = work / "child exit.py"
        script.write_text("import time\nprint('NATIVE-READY', flush=True)\ntime.sleep(60)\n", encoding="utf-8")
        (work / "watch.py").write_text(
            "import pathlib, time\n"
            "time.sleep(0.8)\npathlib.Path('background.ok').write_text('done')\n",
            encoding="utf-8",
        )
        (work / "lifecycle.py").write_text(
            "import os, pathlib, time\n"
            "pathlib.Path('lifecycle.pid').write_text(str(os.getpid()))\n"
            "time.sleep(60)\n",
            encoding="utf-8",
        )
        (work / "full_screen.py").write_text(
            "import ctypes\n"
            "from ctypes import wintypes as w\n"
            "from pathlib import Path\n"
            "k = ctypes.WinDLL('kernel32', use_last_error=True)\n"
            "k.GetStdHandle.restype = w.HANDLE\n"
            "k.GetConsoleMode.argtypes = (w.HANDLE, ctypes.POINTER(w.DWORD))\n"
            "k.SetConsoleMode.argtypes = (w.HANDLE, w.DWORD)\n"
            "h = k.GetStdHandle(-11)\n"
            "mode = w.DWORD()\n"
            "assert k.GetConsoleMode(h, ctypes.byref(mode))\n"
            "assert k.SetConsoleMode(h, mode.value | 5)\n"
            "try:\n"
            "    print('\\x1b[?1049hFULL-SCREEN-READY', flush=True)\n"
            "    value = input()\n"
            "finally:\n"
            "    print('\\x1b[?1049l\\x1b[?25l', end='', flush=True)\n"
            "Path('fullscreen-answer').write_text(value, encoding='utf-8')\n",
            encoding="utf-8",
        )
        (work / "ctrl_break.py").write_text(
            "import ctypes, time\n"
            "print('BREAK-READY', flush=True)\n"
            "assert ctypes.windll.kernel32.GenerateConsoleCtrlEvent(1, 0)\n"
            "time.sleep(30)\n",
            encoding="utf-8",
        )

        @contextmanager
        def session(label, options=(), custom_env=None):
            with Console.open([exe, *options], work, custom_env or env) as c:
                try:
                    yield c
                except BaseException:
                    content = c.transcript()
                    for path in [directory, exe, sys.executable, str(Path.cwd())]:
                        content = content.replace(path, "<path>").replace(Path(path).as_posix(), "<path>")
                    args.failure_log.parent.mkdir(parents=True, exist_ok=True)
                    args.failure_log.write_text(label + "\n" + content, encoding="utf-8")
                    raise

        def send(c, command):
            c.keys(command.encode("utf-8") + b"\r")

        def prompt(c):
            c.expect(rb"v13>", plain=True)

        def result(c, output):
            c.expect(rb"(?:^|\r?\n)" + re.escape(output.encode("utf-8")) + rb"\r?\n", plain=True)

        def status(c, expected, tail=""):
            send(c, "printf 'STATUS%s=%s" + tail + "\\n' '' \"$?\"" + (' "$x" "$$"' if tail else ""))
            pattern = rb"STATUS=" + str(expected).encode()
            return c.expect(pattern + (rb" x=42 pid=([0-9]+)" if tail else b"") + rb"\r?\n", plain=True)

        with session("interactive session") as c:
            prompt(c)
            send(c, 'x=42; printf "INIT-%s\\n" "$$"')
            pid = c.expect(rb"INIT-([0-9]+)\r?\n").group(1)
            prompt(c)
            send(c, 'if [[ $x == 42 ]]; then')
            c.expect(rb"more>")
            send(c, 'printf "%s-%s\\n" MULTI OK')
            c.expect(rb"more>")
            send(c, 'fi')
            result(c, "MULTI-OK")
            prompt(c)
            send(c, "if then")
            c.expect(rb"syntax error")
            prompt(c)
            status(c, 2)
            prompt(c)
            send(c, "false")
            prompt(c)
            status(c, 1)
            prompt(c)
            send(c, 'set -u; echo "$UNSET_INTERACTIVE"')
            c.expect(rb"unbound variable")
            prompt(c)
            status(c, 1)
            prompt(c)
            send(c, "set +u; alias example='echo alias-works'")
            prompt(c)
            send(c, "example")
            result(c, "alias-works")
            prompt(c)
            send(c, "mkdir sub; cd sub")
            prompt(c)
            send(c, 'printf "DIR%s=%s\\n" "" "$PWD" > cwd.txt')
            prompt(c)
            assert (work / "sub" / "cwd.txt").read_text(encoding="utf-8").strip().endswith("/sub")
            send(c, "cd ..; return 9")
            c.expect(rb"can only", plain=True)
            prompt(c)
            status(c, 2)
            prompt(c)
            send(c, "fn() {")
            c.expect(rb"more>")
            send(c, 'echo function-"$x"; }')
            prompt(c)
            send(c, "fn")
            result(c, "function-42")
            prompt(c)
            send(c, "cat <<'END'")
            c.expect(rb"more>")
            send(c, "value-$x")
            c.expect(rb"more>")
            send(c, "END")
            result(c, "value-$x")
            prompt(c)
            send(c, "echo partial\\")
            c.expect(rb"more>")
            send(c, "line")
            result(c, "partialline")
            prompt(c)
            send(c, "cat <<'UNFINISHED'")
            c.expect(rb"more>")
            c.keys(b"incomplete")
            c.interrupt()
            prompt(c)
            status(c, 130)
            prompt(c)
            send(c, python + " watch.py & sentinel=$!")
            prompt(c)
            send(c, "printf '%s-%s\\n' SLEEP READY; sleep 30")
            result(c, "SLEEP-READY")
            c.interrupt()
            prompt(c)
            assert status(c, 130, " x=%s pid=%s").group(1) == pid
            prompt(c)
            send(c, 'wait "$sentinel"; cat background.ok')
            c.expect(rb"done")
            prompt(c)
            send(c, "printf '%s-%s\\n' LOOP READY; while :; do :; done")
            result(c, "LOOP-READY")
            c.interrupt()
            prompt(c)
            status(c, 130)
            prompt(c)
            send(c, python + " 'child exit.py' | cat")
            result(c, "NATIVE-READY")
            c.interrupt()
            prompt(c)
            status(c, 130)
            prompt(c)
            send(c, "printf '%s-%s\\n' READ READY; read -r answer")
            result(c, "READ-READY")
            c.interrupt()
            prompt(c)
            status(c, 130)
            prompt(c)
            send(c, "read -r answer")
            send(c, 'input for read')
            send(c, 'printf "READ%s=%s\\n" "" "$answer"')
            result(c, "READ=input for read")
            prompt(c)
            send(c, python + " external.py")
            result(c, "EXTMODE=7")
            send(c, "input for native")
            result(c, "EXTGOT=input for native")
            prompt(c)
            status(c, 3)
            prompt(c)
            send(c, python + " external.py")
            result(c, "EXTMODE=7")
            send(c, "second")
            result(c, "EXTGOT=second")
            prompt(c)
            send(c, "missing-executable-v13")
            c.expect(rb"command not found", plain=True)
            prompt(c)
            status(c, 127)
            prompt(c)
            send(c, 'HISTFILE= PS1="nested> " "$BASH" --norc')
            c.expect(rb"nested>", plain=True)
            send(c, "exit 4")
            prompt(c)
            status(c, 4)
            prompt(c)

            send(c, """PROMPT_COMMAND='printf "hook=%s\\n" "$?" >> hook.txt'; false""")
            prompt(c)
            log = work / "hook.txt"
            assert log.read_text(encoding="utf-8").splitlines() == ["hook=1"]
            c.keys(b"\x0c")
            prompt(c)
            assert log.read_text(encoding="utf-8").splitlines() == ["hook=1"]
            send(c, "unset PROMPT_COMMAND")
            prompt(c)
            send(c, r"""PS1='\[\e[32m\]\u@\h:\w:\W:\$:$?\[\e[0m\]> '; savedhome=$HOME; HOME=$PWD; USER=tester; HOSTNAME=host.example; false""")
            c.expect(rb"tester@host:~:~:\$:1>", plain=True)
            send(c, "PS1='v13> '; HOME=$savedhome")
            prompt(c)
            send(c, python + " full_screen.py")
            result(c, "FULL-SCREEN-READY")
            send(c, "fullscreen-input")
            answer = work / "fullscreen-answer"
            until(answer.exists, "full-screen child did not receive terminal input")
            prompt(c)
            assert answer.read_text(encoding="utf-8") == "fullscreen-input"
            status(c, 0)
            prompt(c)
            send(c, python + " ctrl_break.py")
            result(c, "BREAK-READY")
            prompt(c)
            status(c, 130)
            prompt(c)

            # Unicode is checked through redirected UTF-8 and an ASCII argv report.
            c.resize(32, 18)
            c.keys((python + " args.py '中e\u0301👨‍👩‍👧‍👦'").encode())
            c.expect("👨‍👩‍👧‍👦".encode(), plain=True)
            c.resize(24, 20)
            c.keys(b"\x1b[D\x7f\r")
            result(c, r"ARG=\u4e2de\u0301")
            prompt(c)
            c.resize(72, 20)
            c.keys((python + ' args.py "中文').encode() + b"\t\r")
            result(c, r"ARG=\u4e2d\u6587 \u6587\u4ef6.txt")
            prompt(c)
            c.keys('echo "$(touch completion-ran)" 中文'.encode() + b"\t")
            c.interrupt()
            prompt(c)
            assert not (work / "completion-ran").exists()
            c.keys(b"echo edit-AX\x1b[D\x7fB\x05\x7f\r")
            result(c, "edit-B")
            prompt(c)
            c.keys(b"echo discarded\x15echo abridge\x01\x06\x06\x06\x06\x06\x0b\x1f\x05\x17keep\r")
            result(c, "keep")
            prompt(c)
            send(c, "echo history-target")
            result(c, "history-target")
            prompt(c)
            c.keys(b"echo draft-kept\x1b[A\x1b[B\r")
            result(c, "draft-kept")
            prompt(c)
            c.keys(b"\x12history-target\r")
            result(c, "history-target")
            prompt(c)
            send(c, "printf '%s-%s\\n' QUIET READY; read -s secret")
            result(c, "QUIET-READY")
            send(c, "private-read-input")
            prompt(c)
            send(c, 'printf "SECRET-%s\\n" "${#secret}"')
            result(c, "SECRET-18")
            prompt(c)
            send(c, " echo excluded-by-space")
            result(c, "excluded-by-space")
            prompt(c)

            for i in range(args.interrupts):
                if i % 10 == 0:
                    send(c, "printf '%s-%s\n' REPEAT READY; sleep 30")
                    result(c, "REPEAT-READY")
                    c.interrupt()
                else:
                    c.keys(b"aborted edit\x03")
                    c.expect(rb"\^C")
                prompt(c)
            assert status(c, 130, " x=%s pid=%s").group(1) == pid
            prompt(c)
            send(c, "head -n 1 <(printf '%s-%s\\n' PROC READY >&2; sleep 30)")
            result(c, "PROC-READY")
            c.interrupt()
            prompt(c)
            status(c, 130)
            prompt(c)
            send(c, f"head -n 1 <({python} -c 'import sys,time; sys.stderr.write(chr(10).join([\"NATIVE-\"+\"PROC\",\"\"])); sys.stderr.flush(); time.sleep(30)')")
            result(c, "NATIVE-PROC")
            c.interrupt()
            prompt(c)
            status(c, 130)
            prompt(c)
            send(c, "IGNOREEOF=1; set -o ignoreeof; set +o history")
            prompt(c)
            c.keys(b"\x04")
            c.expect(rb'Use "exit" to leave the shell\.')
            prompt(c)
            send(c, "echo history-suppressed")
            result(c, "history-suppressed")
            prompt(c)
            send(c, "set -o history; set +o ignoreeof")
            prompt(c)
            send(c, "trap 'printf \"EXIT=%s\\n\" \"$?\"' EXIT")
            prompt(c)
            send(c, "exit 7")
            result(c, "EXIT=7")
            assert c.exit_code() == 7
            assert c.transcript().count("EXIT=7") == 1
            assert "private-read-input" not in c.transcript()
        history = (home / ".fsh_history").read_text(encoding="utf-8")
        assert "history-target" in history and "value-$x" in history and r"\nEND" in history
        assert all(s not in history for s in ("private-read-input", "excluded-by-space", "aborted edit", "history-suppressed"))
        assert not list(home.glob("flash-sh-*.ps"))

        with session("system line fallback", ["--nolineediting"]) as c:
            prompt(c)
            send(c, "printf 'OUT=%s\\n' redirected > output.txt")
            prompt(c)
            send(c, "exit")
            assert c.exit_code() == 0
        assert (work / "output.txt").read_bytes().splitlines() == [b"OUT=redirected"]

        with session("job notification and foreground input") as c:
            prompt(c)
            send(c, "set -m; { exit 23; } & finished=$!")
            for _ in range(20):
                if c.expect(rb"(\[[0-9]+\] +Exit 23 )|v13>", plain=True).group(1):
                    prompt(c)
                    break
                send(c, "sleep 0.05")
            else:
                raise AssertionError("background completion was not reported")
            send(c, 'wait "$finished"')
            prompt(c)
            status(c, 23)
            prompt(c)
            send(c, r'''{ IFS= read -r value; printf 'FG-GOT=%s\n' "$value"; exit 17; } &''')
            prompt(c)
            send(c, "jobs -n")
            result(c, "[1]+  Running                 { ... } &")
            prompt(c)
            send(c, "jobs -n")
            prompt(c)
            send(c, "printf '%s-%s\n' EDIT STILL-OWNS-INPUT")
            result(c, "EDIT-STILL-OWNS-INPUT")
            prompt(c)
            send(c, "fg %+")
            c.expect(rb"\{ \.\.\. \}\r?\n", plain=True)
            send(c, "read by the foreground job")
            result(c, "FG-GOT=read by the foreground job")
            prompt(c)
            status(c, 17)
            prompt(c)
            send(c, "{ sleep 30; } & fg %+")
            c.expect(rb"\{ \.\.\. \}\r?\n", plain=True)
            c.interrupt()
            prompt(c)
            status(c, 130)
            prompt(c)
            send(c, "exit 0")
            assert c.exit_code() == 0
            assert len(re.findall(r"\[\d+\] +Exit 23 ", c.transcript())) == 1
            assert len(re.findall(r"\[\d+\]\+ +Running ", c.transcript())) == 1

        # Interleave two sessions, saving both append sets under the history lock.
        with session("concurrent history A") as a, session("concurrent history B") as b:
            for c, value in [(a, "session-a"), (b, "session-b")]:
                prompt(c)
                send(c, "echo " + value)
                result(c, value)
                prompt(c)
            send(a, "exit")
            send(b, "exit")
            assert a.exit_code() == b.exit_code() == 0
        history = (home / ".fsh_history").read_text(encoding="utf-8")
        assert "echo session-a" in history and "echo session-b" in history
        with session("history disabled", custom_env=dict(env, HISTFILE="")) as c:
            prompt(c)
            send(c, "echo in-memory-only")
            result(c, "in-memory-only")
            prompt(c)
            c.keys(b"\x04")
            assert c.exit_code() == 0
        assert "in-memory-only" not in (home / ".fsh_history").read_text(encoding="utf-8")

        with session("history limits and filters", custom_env=dict(
            env, HISTFILE=str(work / "filtered"), HISTSIZE="2", HISTFILESIZE="3",
            HISTCONTROL="ignoreboth:erasedups", HISTIGNORE="echo skip*:&",
        )) as c:
            prompt(c)
            for value in ("tie", "two", "tie", "four", "skip-private", "four"):
                send(c, "echo " + value)
                result(c, value)
                prompt(c)
            send(c, " history")
            result(c, "    1  echo tie")
            result(c, "    2  echo four")
            prompt(c)
            send(c, " exit")
            assert c.exit_code() == 0
        assert (work / "filtered").read_text(encoding="utf-8").splitlines() == [
            "echo two", "echo tie", "echo four",
        ]

        with session("exit reaps background processes") as c:
            from conpty import win
            import time

            prompt(c)
            send(c, python + " lifecycle.py &")
            prompt(c)
            deadline = time.monotonic() + 5
            marker = work / "lifecycle.pid"
            child = ""
            while not child:
                assert time.monotonic() < deadline, "background process did not start"
                try:
                    child = marker.read_text()
                except FileNotFoundError:
                    pass
                if not child:
                    time.sleep(0.01)
            handle = win.OpenProcess(0x00100000, False, int(child))  # SYNCHRONIZE
            try:
                send(c, "exit")
                assert c.exit_code() == 0
                assert win.WaitForSingleObject(handle, 5000) == win.WAIT_OBJECT_0
            finally:
                win.CloseHandle(handle)
    print(f"Interactive Windows session completed with {args.interrupts} repeated interrupts")


if __name__ == "__main__":
    main()
