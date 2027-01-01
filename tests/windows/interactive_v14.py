"""Exercise programmable completion, editing and cooperative jobs through ConPTY."""

import json
import os
from pathlib import Path
import re
import shlex
import sys
import tempfile
import time

from conpty import Console, test_path
from classic_console import until


def completion_arguments(exe, root, env, python):
    folder = "项目 O'Brien"
    filename = "报告 O'Brien.txt"
    (root / folder).mkdir()
    (root / "项目 conflict.txt").touch()
    (root / filename).touch()
    (root / folder / filename).touch()
    (root / "argv.py").write_text(
        "import pathlib, json, sys\n"
        "pathlib.Path('args.json').write_text(json.dumps(sys.argv[1:]))\n")
    env = dict(env, PS1="probe> ", INPUTRC=str(root / "no-inputrc"), FSH_MODERN="")
    with Console.open([exe, "--norc"], root, env) as c:
        def prompt():
            c.expect(rb"probe>", plain=True)

        def submit(cmd):
            c.keys(cmd.encode() + b"\x05; echo PROBE-DONE\r")
            c.expect(rb"\r?\nPROBE-DONE\r?\n", plain=True)
            prompt()

        def probe(keys, *expected):
            output = root / "args.json"
            output.unlink(missing_ok=True)
            submit("probe " + keys)
            until(output.is_file, "argument probe did not run")
            actual = json.loads(output.read_text())
            assert actual == list(expected), (keys, actual, expected)

        prompt()
        submit('probe(){ ' + python + ' argv.py "$@"; }')
        probe("'报告\t", filename)
        probe('--file="报告.txt" after' + "\x02" * len('.txt" after') + "\t", "--file=" + filename, "after")
        probe('key:报告\t', "key:" + filename)
        probe('".\\项目 O\t', ".\\" + folder + "\\")
        submit('complete -f probe')
        probe('".\\项目 O\t', ".\\" + folder + "\\")
        probe("'报告\t", filename)
        submit(r"""_probe(){ printf '%s\n' "$COMP_LINE" "$COMP_POINT" "$COMP_CWORD" "$1" "$2" "$3" "${COMP_WORDS[@]}" > context; COMPREPLY=("报告 O'Brien.txt"); }; complete -F _probe probe""")
        left, right = 'probe --file="报', '.txt" after'
        probe((left + right)[6:] + "\x02" * len(right) + "\t", "--file=" + filename, "after")
        assert (root / "context").read_text(encoding="utf-8").splitlines() == [
            left + right, str(len(left.encode())), "3", "probe", "报", "=",
            "probe", "--file", "=", "报.txt", "after"]
        probe('key:报\t', "key:" + filename)
        assert (root / "context").read_text(encoding="utf-8").splitlines()[4:] == [
            "报", ":", "probe", "key", ":", "报"]
        submit("complete -W wrong echo")
        submit("echo redirected>'报告\t")
        assert (root / filename).read_text().strip() == "redirected", c.raw_output()[-700:]
        submit('cd "项目\t')
        submit('echo entered > entered')
        assert (root / folder / "entered").is_file()
        submit("echo nested >'报告\t")
        assert (root / folder / filename).read_text().strip() == "nested"
        submit("cd ..")
        submit('echo path >".\\项目 O\t报告\t')
        assert (root / folder / filename).read_text().strip() == "path"
        submit('cd ".\\项目 O\t')
        submit("echo native > native")
        assert (root / folder / "native").is_file()
        c.keys(b"exit 0\r")
        assert c.exit_code() == 0
    print("native argv, cd, redirection, callback context, suffix and trailing backslash passed")


def isolated_native_input(exe, root, env):
    # Prototype only: the native process must have its own terminal at launch.
    # The driver connects its input later, without borrowing fsh's input queue.
    script = root / "private_console.py"
    script.write_text(
        "import os,time\n"
        "print('PARKED',flush=True)\n"
        "value=input()\n"
        "print('GOT',value,*os.get_terminal_size(),flush=True)\n"
        "try: time.sleep(30)\n"
        "except KeyboardInterrupt: raise SystemExit(27)\n", encoding="utf-8")
    with Console.open([exe, "--norc"], root, dict(env, PS1="owner> ")) as owner:
        owner.expect(rb"owner>", plain=True)
        with Console.open([sys.executable, str(script)], root, env) as worker:
            worker.expect(rb"PARKED", plain=True)
            owner.keys(b"echo owner-only > owner.txt\r")
            owner.expect(rb"owner>", plain=True)
            assert (root / "owner.txt").read_bytes().strip() == b"owner-only"
            worker.resize(73, 19)
            worker.keys(b"attached\r")
            worker.expect(rb"GOT attached 73 19", plain=True)
            worker.interrupt()
            assert worker.exit_code() == 27
        owner.keys(b"exit 7\r")
        assert owner.exit_code() == 7
    print("Private ConPTY prototype: isolated input, resize, interrupt and exit")


def main():
    exe = str(Path(sys.argv[1]).resolve(strict=True))
    with tempfile.TemporaryDirectory(prefix="fsh-v14-pty-") as directory:
        root = Path(directory)
        env = dict(os.environ, HOME=directory, USERPROFILE=directory,
                   INPUTRC=str(root / "inputrc"), HISTFILE=str(root / "history"),
                   PATH=test_path(Path(os.environ["SystemRoot"]) / "System32"))
        (root / ".fshrc").write_text("PS1='v14> '\n", encoding="utf-8")
        (root / "inputrc").write_text(
            'set editing-mode invalid\n"\\C-g": beginning-of-line\n', encoding="utf-8")
        (root / "input_probe.py").write_text(
            "from pathlib import Path\nimport sys, time\n"
            "Path('native-input').write_text(repr(sys.stdin.read(1)))\n"
            "print('NATIVE-' + 'READY', flush=True)\n"
            "if len(sys.argv) > 1: time.sleep(30)\n",
            encoding="utf-8",
        )
        python = shlex.quote(Path(sys.executable).as_posix())

        completion_arguments(exe, root, env, python)
        isolated_native_input(exe, root, env)

        def keys(value):
            c.keys(value.encode("utf-8"))

        def send(value):
            keys(value + "\r")

        def expect(pattern):
            return c.expect(pattern, plain=True)

        def line(value):
            return expect(rb"(?:^|\r?\n)" + re.escape(value.encode("utf-8")) + rb"\r?\n")

        def prompt():
            expect(rb"v14>")

        with Console.open([exe], root, env) as c:
            try:
                expect(rb"unknown editing mode")
                prompt()
                keys("cho KEYMAP-OK\x07e\r")
                line("KEYMAP-OK")
                prompt()
                send(r'''bind -r '\C-g'; bind '"\C-g": end-of-line' ''')
                prompt()
                keys("echo KE\x01\x07Y-REBOUND\r")
                line("KEY-REBOUND")
                prompt()

                # Exercise legacy synchronous common-prefix insertion with
                # queued keystrokes, then restore the default menu.
                send("FSH_MODERN=off")
                prompt()
                send(r"""show() { printf '[%s]\n' "$@"; }; complete -W '"two words" other' show""")
                prompt()
                keys("show tw\tNEXT\r")
                expect(rb"\[two words\]\r?\n\[NEXT\]\r?\n")
                prompt()
                send(r"""_show() { printf hit >> callbacks; [[ $COMP_LINE == 'show 中' &&
                    $COMP_POINT == 8 && $COMP_CWORD == 1 && ${COMP_WORDS[1]} == 中 &&
                    $1 == show && $2 == 中 && $3 == show ]] || return 1
                    COMPREPLY=(中文); compopt -o nospace; secret=changed; }; complete -F _show show""")
                prompt()
                keys("show 中")
                # A complete ordinary command proves the callback did not run.
                keys("\r")
                line("[中]")
                prompt()
                assert not (root / "callbacks").exists()
                keys("show 中\t字\r")
                line("[中文字]")
                prompt()
                assert (root / "callbacks").read_text() == "hit"
                send(r'printf "<%s>\n" "${secret-unset}"; complete -r show')
                line("<unset>")
                prompt()
                send(r'''_files() {
                    local cur=${COMP_WORDS[COMP_CWORD]}
                    [[ ${COMP_WORDS[2]} == after ]] || return 1
                    compgen -V COMPREPLY -W 'third thing' -- "$cur"
                }; complete -F _files show''')
                prompt()
                keys("show th after\x01" + "\x06" * len("show th") + "\t\r")
                expect(rb"\[thi\]\r?\n\[after\]\r?\n")
                prompt()

                send("unset FSH_MODERN")
                prompt()
                send("IFS= read -er -i '中é😀' -p 'read-edit> ' answer")
                expect(rb"read-edit>")
                keys("\x7f\x7f文\r")
                prompt()
                send(r'''printf 'value=%s\n' "$answer"''')
                line("value=中文")
                prompt()
                # The editor's clear-screen action must keep the pending command.
                keys("echo CLEAR-\x0cDRAFT\r")
                line("CLEAR-DRAFT")
                prompt()
                send("complete -W 'unique' demo")
                prompt()
                send("read -E -i 'demo uni' -p 'read-tab> ' answer")
                expect(rb"read-tab>")
                keys("\t\r")
                prompt()
                send(r'''printf 'tab=%s\n' "$answer"''')
                line("tab=demo unique")
                prompt()
                send("printf 'piped\\n' | { read -er -i seed value; printf 'pipe=%s\\n' \"$value\"; }")
                line("pipe=piped")
                prompt()
                send("read -e -p 'cancel-read> ' ignored; echo SHOULD-NOT-RUN")
                expect(rb"cancel-read>")
                c.interrupt()
                prompt()
                send(r'''printf 'read-status=%s\n' "$?"''')
                line("read-status=130")
                prompt()

                send("set -o vi")
                prompt()
                keys("echo 中é😀\x1b")
                # A bare Escape is ambiguous with an Alt/VT sequence until
                # the pseudoconsole has had time to process the key.
                time.sleep(0.1)
                keys("xha文\r")
                line("中文é")
                prompt()
                send("set -o emacs")
                prompt()

                # Sleep is an external program after the tools split. A
                # background read waits for fg and is cooperatively pausable.
                send('read -r pending & p=$!; read -r pending & q=$!; jobs -l; kill -STOP %-; wait "$p"; jobs -s')
                expect(rb"\[1\]-\s+[0-9]+\s+Running")
                expect(rb"\[2\]\+\s+[0-9]+\s+Running")
                expect(rb"\[1\]\+\s+Stopped")
                prompt()
                send(r'''wait "$p"; printf 'stop-status=%s\n' "$?"; bg %+; jobs -r''')
                line("stop-status=147")
                expect(rb"\[1\]-\s+Running")
                prompt()
                # Windows cooked ReadConsole treats Ctrl+Z as data. Deliver
                # TSTP explicitly, without pretending to stop an external exe.
                send('kill -TSTP %1; wait "$p"; echo tstp=$?; jobs -s')
                line("tstp=148")
                expect(rb"\[1\]\+\s+Stopped")
                prompt()
                send("fg %+")
                line("read -r pending")
                c.interrupt()
                prompt()
                send(r'''printf 'fg-status=%s\n' "$?"; kill -TERM "$q"; wait -n -p got "$q"; printf 'wait=%s,%s\n' "$?" "$([[ $got == "$q" ]] && echo pid)"''')
                line("fg-status=130")
                line("wait=143,pid")
                prompt()
                send('read -r value && echo input-consumed && read -r pending & reader=$!; kill -STOP "$reader"; wait "$reader"; jobs -s')
                expect(rb"Stopped")
                prompt()
                send("bg %+")
                prompt()
                send("echo editor-owns-stdin")
                line("editor-owns-stdin")
                prompt()
                send("fg %+")
                expect(rb"read -r pending\r?\n")
                send("foreground-input")
                line("input-consumed")
                c.interrupt()
                prompt()
                send("echo resumed-status=$?")
                line("resumed-status=130")
                prompt()
                send(python + " input_probe.py & wait $!")
                line("NATIVE-READY")
                prompt()
                assert (root / "native-input").read_text() == "''"
                send(python + " input_probe.py hold > native.log & np=$!")
                prompt()
                log = root / "native.log"
                until(lambda: log.exists() and "NATIVE-READY" in log.read_text(), "native job startup")
                send(r'''kill -STOP "$np"; printf 'native-stop=%s\n' "$?"
                    kill -0 "$np" && printf 'native-%s\n' alive
                    kill -TERM "$np"; wait "$np"''')
                expect(rb"job does not support this stop or continue signal")
                line("native-stop=1")
                line("native-alive")
                prompt()

                log.unlink()
                send(python + " input_probe.py hold > native.log & np=$!")
                prompt()
                until(lambda: log.exists() and "NATIVE-READY" in log.read_text(), "native job startup")
                send("fg %+")
                expect(rb"stdin cannot be reattached")
                c.interrupt()
                prompt()
                send("echo fg-native=$?")
                line("fg-native=130")
                prompt()
                send("wait \"$p\" || :; sleep 30 & disown %+; jobs -p > detached; "
                     "[[ ! -s detached ]] && printf 'detached-%s\\n' ok")
                line("detached-ok")
                prompt()
                send('set +m; (exit 17) & delayed=$!; sleep 0.05')
                prompt()
                send(r'''wait -n -p got "$delayed"; printf 'silent-wait=%s,%s\n' "$?" "$([[ $got == "$delayed" ]] && echo pid)"''')
                line("silent-wait=17,pid")
                prompt()
                send("exit 0")
                assert c.exit_code() == 0
            except BaseException:
                failure = Path("target/interactive-v14-failure.txt")
                failure.parent.mkdir(parents=True, exist_ok=True)
                transcript = c.transcript()
                for path in [directory, exe, sys.executable]:
                    transcript = transcript.replace(path, "<path>").replace(Path(path).as_posix(), "<path>")
                failure.write_text(transcript, encoding="utf-8")
                raise
    print("Windows programmable completion, Readline keys, read editing and cooperative jobs passed.")


if __name__ == "__main__":
    main()
