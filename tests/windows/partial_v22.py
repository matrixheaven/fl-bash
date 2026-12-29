"""S50-S53. Exercise the real editor, shared history and foreground job boundary."""
import json
from pathlib import Path
import sys
import tempfile
import time

from classic_console import until
from interactive_v16 import file_text, line, prompt, send
from interactive_v21 import multiline, run
from interactive_v22 import session
from job_control import sentinel


def editing(exe, root, flags):
    with session(exe, root, flags) as c:
        prompt(c)
        run(c, "set -o vi")
        c.keys("echo 中éXY\x1b".encode())
        time.sleep(.15)  # ConPTY interprets an immediate Esc+h as Alt+h.
        send(c, "hxxA!")
        line(c, "中é!")
        prompt(c)
        run(c, "set -o emacs")
        send(c, "echo é中Z\x02\x02X")
        line(c, "éX中Z")
        prompt(c)
        send(c, "tag=once; PS1='$tag> '; PROMPT_COMMAND='echo p >> calls'")
        c.expect(rb"once>", plain=True)
        send(c, "shopt -u promptvars")
        c.expect(rb"\$tag>", plain=True)
        send(c, "shopt -s promptvars")
        c.expect(rb"once>", plain=True)
        run(c, "unset PROMPT_COMMAND; PS1='v16> '; IGNOREEOF=2; set -o ignoreeof")
        file_text(root / "calls", "p\n" * 3)
        for count in (1, 2):
            for _ in range(count):
                c.keys(b"\x04")
                c.expect(rb'Use "exit"', plain=True)
                prompt(c)
            if count == 1:
                run(c, ":")
        c.keys(b"\x04")
        assert c.exit_code() == 0


def shared(exe, root, flags):
    hist = root / "history"
    hist.write_bytes(b"echo old\necho twin\necho twin\n")
    (root / "argv.py").write_text("import json,pathlib,sys\npathlib.Path('args').write_text(json.dumps(sys.argv[1:]))\n")
    with session(exe, root, flags) as a, session(exe, root, flags) as b, session(exe, root, flags) as c:
        for con in (a, b, c):
            prompt(con)
            run(con, " HISTCONTROL=ignorespace; HISTFILESIZE=5; PS2='more> '; shopt -s cmdhist lithist histappend")
        run(a, " shopt -u histappend; history -d 2")
        multiline(b, ["if true; then", """python.exe argv.py "a 'b'" '中 "文"' ''""", "fi"])
        run(b, " history -a")
        run(c, "echo twin")
        multiline(c, ["cat > replay <<'END'", "$HOME '中 文'", "END"])
        run(c, " history -a")
        run(a, " history -n; history -n; history > seen")
        assert (root / "seen").read_bytes().count(b"argv.py") == 1
        run(a, "echo late")
        run(b, " set +o history")
        run(b, "echo private-marker")
        for con in (c, a, b):
            send(con, " exit 0")
            assert con.exit_code() == 0
    rows = hist.read_bytes().splitlines()
    assert len(rows) == 5 and rows.count(b"echo twin") == 2 and rows[-1] == b"echo late", rows
    assert b"private-marker" not in hist.read_bytes() and b"history -n" not in hist.read_bytes()
    expected = [path.read_bytes() for path in (root / "args", root / "replay")]
    assert json.loads(expected[0]) == ["a 'b'", '中 "文"', ""] and expected[1] == "$HOME '中 文'\n".encode()
    with session(exe, root, flags) as c:
        prompt(c)
        for term, name, data in zip(("argv.py", "replay"), ("args", "replay"), expected):
            (root / name).unlink()
            send(c, "\x12" + term)
            file_text(root / name, data.decode())
            prompt(c)
        run(c, " set -H; shopt -s histverify; history -s 'echo cancelled > cancelled'")
        send(c, "!!")
        c.expect(rb"cancelled > cancelled", plain=True)
        c.interrupt()
        prompt(c)
        assert not (root / "cancelled").exists()
        send(c, " exit 0")
        assert c.exit_code() == 0


def aliases(exe, root, flags):
    (root / "probe dir").mkdir()
    (root / "probe dir/argv.py").write_text(
        "import json,pathlib,sys\npathlib.Path('args').write_text(json.dumps(sys.argv[1:]))\n")
    with session(exe, root, flags) as c:
        prompt(c)
        run(c, """alias mid="python.exe 'probe dir/argv.py' '中 文'"; alias chain='mid fixed'""")
        run(c, r"""_cb(){ printf '%s\n' "$COMP_CWORD" "${COMP_WORDS[@]}" > ctx; COMPREPLY=(unique); }; complete -F _cb python.exe""")
        for action in ("", "\x1f", "\x03"):
            run(c, " history -c; shopt -s progcomp progcomp_alias")
            (root / "args").unlink(missing_ok=True)
            (root / "ctx").unlink(missing_ok=True)
            c.keys(b"chain u\t")
            c.expect(rb"unique", plain=True)
            file_text(root / "ctx", "4\npython.exe\nprobe dir/argv.py\n中 文\nfixed\nu\n")
            if action == "\x03":
                c.interrupt()
            else:
                send(c, action)
            prompt(c)
            if action == "\x03":
                assert not (root / "args").exists()
            else:
                assert json.loads((root / "args").read_bytes()) == ["中 文", "fixed", "u" if action else "unique"]
        if flags:
            # Release the worker only after Ctrl+C discarded its draft.
            run(c, "_slow(){ touch started; until test -f release; do sleep .02; done; COMPREPLY=(outdated); touch finished; }; complete -F _slow python.exe")
            c.keys(b"chain out\t")
            until((root / "started").exists, "callback did not start")
            c.interrupt()
            prompt(c)
            (root / "release").touch()
            until((root / "finished").exists, "callback did not finish")
            run(c, "echo intact > draft")
            file_text(root / "draft", "intact\n")
            assert not (root / "args").exists()
            run(c, "complete -F _cb python.exe")
        run(c, "shopt -u progcomp; history -c")
        run(c, "chain u\t")
        assert json.loads((root / "args").read_bytes())[-1] == "u"
        run(c, "shopt -s progcomp no_empty_cmd_completion; alias cyc=loop; alias loop=cyc")
        c.keys(b"cyc u\t\x03")
        prompt(c)
        run(c, "complete -E -W touch; complete -I -W echo")
        run(c, "   \tblocked")
        assert not (root / "blocked").exists()
        run(c, "shopt -u no_empty_cmd_completion; history -c")
        c.keys(b"   \t")
        c.expect(rb"touch", plain=True)
        run(c, "from_empty")
        assert (root / "from_empty").exists()
        run(c, "shopt -s no_empty_cmd_completion")
        c.keys(b"echo input | ec\t")
        c.expect(rb"\| echo", plain=True)
        send(c, "pipe-ok")
        line(c, "pipe-ok")
        prompt(c)
        send(c, " exit 0")
        assert c.exit_code() == 0


def jobs(exe, root, flags):
    with sentinel() as peer, session(exe, root, flags) as c:
        prompt(c)
        run(c, "shopt -s lastpipe checkjobs; set +m; echo keep | read x; set -mb; echo lost | read x; echo $x > result")
        file_text(root / "result", "keep\n")
        run(c, "{ until test -f go; do sleep .02; done; exit 37; } & p=$!")
        send(c, "echo started > ready; sleep 30")
        file_text(root / "ready", "started\n")
        (root / "go").touch()
        c.interrupt()
        c.expect(rb"Exit 37 ", plain=True)
        run(c, "echo $? > status; wait -n $p; echo $? >> status; wait -n; echo $? >> status")
        file_text(root / "status", "130\n37\n127\n")
        assert c.transcript().count("Exit 37 ") == 1, c.transcript()
        run(c, "sleep 30 &")
        c.keys(b"\x04")
        c.expect(rb"There are active jobs", plain=True)
        prompt(c)
        c.keys(b"\x04")
        assert c.exit_code() == 0 and peer.poll() is None


if __name__ == "__main__":
    exe = str(Path(sys.argv[1]).resolve(strict=True))
    for test in (editing, shared, aliases, jobs):
        if len(sys.argv) > 2 and test.__name__ not in sys.argv[2:]:
            continue
        for flags in ("", "all"):
            with tempfile.TemporaryDirectory(prefix="fsh-partial-") as tmp:
                test(exe, Path(tmp), flags)
                print(test.__name__, flags or "default", "passed")
