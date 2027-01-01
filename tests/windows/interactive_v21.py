"""S26-S28: real interactive sessions with isolated files and child processes."""
import json
import os
from pathlib import Path
import _winapi as win
import sys
import tempfile

from classic_console import until
from conpty import Console
from interactive_v16 import environment, prompt, send, file_text, line
from job_control import sentinel, signalled


def session(exe, root):
    env = environment(root, "")
    env.update(PS2="more> ", HISTCONTROL="ignorespace", HISTSIZE="100", HISTFILESIZE="200",
               PATH=str(Path(sys.executable).parent) + os.pathsep + env["PATH"])
    return Console.open([exe, "--norc"], root, env, columns=160)


def run(c, cmd):
    send(c, cmd)
    prompt(c)


def multiline(c, lines):
    for part in lines[:-1]:
        send(c, part)
        c.expect(rb"more>", plain=True)
    run(c, lines[-1])


def history(exe, root):
    (root / "argv.py").write_text("import json, pathlib, sys\npathlib.Path('args').write_text(json.dumps(sys.argv[1:]))\n")
    for reverse in (False, True):
        hist = root / "history"
        hist.write_text("echo seed\n")
        with session(exe, root) as a, session(exe, root) as b:
            prompt(a)
            prompt(b)
            run(a, " shopt -s cmdhist lithist histappend")
            run(b, " shopt -u histappend; history -d 1")
            multiline(a, ["if true; then", "# replay-args", "python.exe argv.py '中 文' '' 'x y'", "fi"])
            run(a, " history -a")
            run(b, " history -n; history -n; history > seen")
            assert (root / "seen").read_bytes().count(b"replay-args") == 1
            multiline(b, ["cat > replay-doc <<'END'", "中文 $HOME", "# literal", "END"])
            run(a, "echo late-A > late-a")
            run(b, "echo late-B > late-b")
            for c in ((b, a) if reverse else (a, b)):
                send(c, " exit 0")
                assert c.exit_code() == 0
        data = hist.read_bytes()
        for needle in [b"late-A", b"late-B", b"replay-args", b"replay-doc"]:
            assert data.count(needle) == 1, data
        expected = [(root / "args").read_bytes(), (root / "replay-doc").read_bytes()]
        assert json.loads(expected[0]) == ["中 文", "", "x y"]
        assert expected[1] == "中文 $HOME\n# literal\n".encode(), expected
        (root / "args").unlink()
        (root / "replay-doc").unlink()
        with session(exe, root) as c:
            prompt(c)
            for term, filename, original in zip(["replay-args", "replay-doc"], ["args", "replay-doc"], expected):
                send(c, "\x12" + term)
                file_text(root / filename, original.decode())
                prompt(c)
            send(c, " exit 0")
            assert c.exit_code() == 0

    # A stale deletion cannot erase a concurrent append, even when both
    # sessions started with byte-identical duplicates.
    hist.write_bytes(b"echo same\r\necho same\r\n")
    with session(exe, root) as a, session(exe, root) as b:
        prompt(a)
        prompt(b)
        run(a, " history -d 1")
        run(b, " history -s echo peer; history -a")
        for c in (a, b):
            send(c, " exit 0")
            assert c.exit_code() == 0
    assert hist.read_bytes() == b"echo same\r\necho same\r\necho peer\n", hist.read_bytes()
    for append in (True, False):
        hist.write_text("echo seed\n")
        with session(exe, root) as c:
            prompt(c)
            run(c, " shopt " + ("-s" if append else "-u") + " histappend; history -d 1")
            for opts, tag in [("-s cmdhist; shopt -u lithist", "folded"),
                              ("-s lithist", "literal"), ("-u cmdhist", "split")]:
                run(c, " shopt " + opts)
                multiline(c, ["for i in 1; do", "echo " + tag, "done"])
            multiline(c, [" if true; then", "echo hidden", "fi"])
            send(c, " exit 0")
            assert c.exit_code() == 0
        rows = hist.read_bytes().decode().splitlines()
        assert rows == (["echo seed"] if append else []) + [
            "for i in 1; do echo folded; done", r"for i in 1; do\necho literal\ndone",
            "for i in 1; do", "echo split", "done"], rows
    print("history: both exit orders, multiline replay, flags, append and merge passed")


def completion(exe, root):
    (root / "argv.py").write_text("import json, pathlib, sys\npathlib.Path('args').write_text(json.dumps(sys.argv[1:]))\n")
    with session(exe, root) as c:
        prompt(c)
        run(c, "alias pa=\"python.exe argv.py 'fixed arg'\"")
        run(c, r"""_p(){ printf '%s\n' "$COMP_CWORD" "$3" "$COMP_LINE" > ctx; COMPREPLY=('中 文\'); }; complete -F _p python.exe""")
        def probe(keys, value):
            output = root / "args"
            output.unlink(missing_ok=True)
            send(c, keys)
            until(lambda: output.exists() and output.stat().st_size > 0, "no argv probe")
            prompt(c)
            assert json.loads(output.read_bytes()) == ["fixed arg", value], c.transcript()
        run(c, "shopt -s progcomp_alias")
        probe("pa 中\t", "中 文\\")
        file_text(root / "ctx", "3\nfixed arg\npython.exe argv.py 'fixed arg' 中\n")
        probe("pa 中\t\x1f", "中")
        (root / "args").unlink()
        c.keys("pa 中\t\x03".encode())
        prompt(c)
        assert not (root / "args").exists()
        run(c, "shopt -u progcomp_alias")
        probe("pa 中\t", "中")
        run(c, "shopt -s progcomp_alias; complete -W direct pa")
        probe("pa d\t", "direct")
        run(c, "complete -E -W touch; shopt -s no_empty_cmd_completion")
        run(c, "\tblocked")
        assert not (root / "blocked").exists(), c.transcript()
        run(c, "shopt -u no_empty_cmd_completion")
        run(c, "\tfrom_empty")
        assert (root / "from_empty").is_file(), c.transcript()
        send(c, " exit 0")
        assert c.exit_code() == 0
    print("completion: fixed arguments, callback, quoting, undo, cancellation and empty Tab passed")


def jobs(exe, root):
    with sentinel() as peer:
        for native, eof, enabled in [(False, False, True), (True, True, True), (True, False, False)]:
            with session(exe, root) as c:
                prompt(c)
                run(c, "shopt " + ("-s" if enabled else "-u") + " checkjobs")
                marker = root / "active"
                marker.unlink(missing_ok=True)
                if native:
                    run(c, """python.exe -c 'import pathlib,time,os; pathlib.Path("active").write_text(str(os.getpid())); time.sleep(30)' &""")
                else:
                    run(c, "{ echo ready > active; sleep 30; } &")
                until(lambda: marker.exists() and marker.stat().st_size > 0, "job did not start")
                handle = win.OpenProcess(0x100000, False, int(marker.read_text())) if native else None
                try:
                    key = b"\x04" if eof else b"exit 17\r"
                    c.keys(key)
                    if enabled:
                        c.expect(rb"There are active jobs", plain=True)
                        c.expect(rb"\[1\] Running", plain=True)
                        prompt(c)
                        if native:
                            assert not signalled(handle)
                        run(c, "echo reset")
                        c.keys(key)
                        c.expect(rb"There are active jobs", plain=True)
                        prompt(c)
                        c.keys(key)
                    assert c.exit_code() == (0 if eof else 17), c.transcript()
                    if native:
                        assert signalled(handle, 3000)
                finally:
                    if handle:
                        win.CloseHandle(handle)
        with session(exe, root) as c:
            prompt(c)
            run(c, "shopt -s checkjobs; set +m; (exit 23) &")
            run(c, "p=$!; sleep .2")
            send(c, "wait $p; echo waited:$?")
            line(c, "waited:23")
            prompt(c)
            run(c, "(exit 24) &")
            run(c, "sleep .2")
            send(c, "exit 19")
            assert c.exit_code() == 19
        with session(exe, root) as c:
            prompt(c)
            run(c, 'shopt -s checkjobs; read -r pending & p=$!; kill -STOP "$p"; wait "$p"')
            send(c, "exit 9")
            c.expect(rb"\[1\] Stopped", plain=True)
            prompt(c)
            send(c, 'wait "$p"; echo stopped:$?')
            line(c, "stopped:147")
            prompt(c)
            send(c, "exit 9")
            c.expect(rb"There are active jobs", plain=True)
            prompt(c)
            c.keys(b"exit 9\r")
            assert c.exit_code() == 9
        assert peer.poll() is None
    print("jobs: exit, Ctrl+D, reset, wait, completed jobs and sentinel passed")


if __name__ == "__main__":
    exe = str(Path(sys.argv[1]).resolve(strict=True))
    for test in (history, completion, jobs):
        if len(sys.argv) > 2 and test.__name__ not in sys.argv[2:]:
            continue
        with tempfile.TemporaryDirectory(prefix="fsh-v21-") as folder:
            test(exe, Path(folder))
