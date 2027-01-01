"""S30-S34: check real argv, the recalled command and stderr geometry in ConPTY."""
import json
import os
from pathlib import Path
import sys
import tempfile

from classic_console import until
from conpty import Console
from interactive_v16 import environment, prompt, send, file_text
from interactive_v21 import run


def session(exe, root, flags, login=False):
    env = environment(root, flags)
    env["PATH"] = str(Path(sys.executable).parent) + os.pathsep + env["PATH"]
    args = [exe, "--noprofile", "--norc"]
    if login:
        args.append("--login")
    return Console.open(args, root, env, columns=150, rows=28)


def navigation(exe, root, flags):
    for name in ["Documents/中文", "two words", "Cuts", "Cats"]:
        (root / name).mkdir(parents=True)
    with session(exe, root, flags) as c:
        prompt(c)
        run(c, "root=$PWD; shopt -s autocd dirspell; shopt -u cdspell")
        run(c, "cd Documetns; echo $? > status")
        file_text(root / "status", "1\n")
        run(c, "shopt -s cdspell; shopt -u dirspell")
        run(c, "cd Documetns/文中")
        run(c, "echo ok > entered")
        file_text(root / "Documents/中文/entered", "ok\n")
        run(c, 'cd "$root"')
        run(c, "'two words'")
        run(c, 'echo "$OLDPWD" > old; cd ..')
        assert (root / "two words/old").is_file()
        run(c, "cd Cots")
        run(c, "echo stable > location")
        file_text(root / "location", "stable\n")
        send(c, "exit 0")
        assert c.exit_code() == 0


def completion(exe, root, flags):
    for name in ["Documents", "Cats", "Cuts", "中 文"]:
        (root / name).mkdir()
        (root / name / "报告 one.txt").touch()
    (root / "报告 one.txt").touch()
    (root / "argv.py").write_text(
        "import json, pathlib, sys\npathlib.Path('args').write_text(json.dumps(sys.argv[1:]))\n")
    with session(exe, root, flags) as c:
        prompt(c)
        run(c, """probe(){ python.exe argv.py "$@"; }; shopt -s cdspell; shopt -u dirspell""")

        def check(prefix, expected, *, extra="", wait=None):
            # Prevent an old inline suggestion from satisfying the Tab wait.
            if flags:
                run(c, " history -c")
            out = root / "args"
            out.unlink(missing_ok=True)
            c.keys(("probe " + prefix + "\t").encode())
            if wait:
                c.expect(wait.encode(), plain=True)
            send(c, extra)
            until(lambda: out.exists() and out.stat().st_size > 0, "argv not captured")
            prompt(c)
            actual = json.loads(out.read_bytes())
            assert actual == [expected], (flags, prefix, actual, expected, c.transcript()[-600:])

        run(c, "(shopt -s dirspell direxpand)")
        check("Documetns/报", "Documetns/报")
        run(c, "shopt -u cdspell; shopt -s dirspell")
        check("Documetns/报", "Documents/报告 one.txt", wait="one")
        check("Documetns/报", "Documetns/报", wait="one", extra="\x1f")
        if flags:
            c.keys("probe Cots/报\t".encode())
            c.expect(rb"Cuts/", plain=True)
            c.keys(b"\x1b")
            send(c, "")
            file_text(root / "args", json.dumps(["Cots/报"]))
            prompt(c)
            assert json.loads((root / "args").read_bytes()) == ["Cots/报"]
            c.keys("probe Cots/报\t".encode())
            c.expect(rb"Cuts/", plain=True)
            c.keys(b"\x1b[B\r\r")
            file_text(root / "args", json.dumps(["Cuts/报告 one.txt"]))
            prompt(c)
            assert json.loads((root / "args").read_bytes()) == ["Cuts/报告 one.txt"]

        run(c, """V="$PWD/中 文"; shopt -u direxpand""")
        for expand in (False, True):
            run(c, "shopt " + ("-s" if expand else "-u") + " direxpand")
            for token in ["$HOME", "${HOME}", "~", "$V"]:
                folder = root / "中 文" if token == "$V" else root
                check(token + "/报", str(folder / "报告 one.txt"), wait="one")
                run(c, " history -w snapshot")
                last = (root / "snapshot").read_bytes().decode().splitlines()[-1]
                # A Windows 8.3 path can contain a literal tilde inside a component.
                preserved = last.startswith("probe ~/") if token == "~" else token in last
                assert preserved == (not expand), (token, expand, last)
        check('"$V/报', str(root / "中 文/报告 one.txt"), wait="one")
        run(c, "unset FSH_ABSENT_22")
        check('"$FSH_ABSENT_22/报', "/报", extra='"')
        for option in ("-s", "-u"):
            run(c, f"shopt {option} direxpand")
            check('"$V/报.txt"' + "\x02" * 5, str(root / "中 文/报告 one.txt"), wait="one")
            check('"$V\\报', str(root / "中 文/报告 one.txt"), wait="one")
            check('"$HOME\\Doc', str(root / "Documents") + "\\", wait="uments")
        run(c, "shopt -s direxpand")
        run(c, "complete -f probe")
        check("Documetns/报", "Documents/报告 one.txt", wait="one")
        check("$V/报", str(root / "中 文/报告 one.txt"), wait="one")
        c.keys(b"probe $(touch side-effect)/x\t\x03")
        prompt(c)
        assert not (root / "side-effect").exists()
        run(c, "complete -r probe; shopt -u direxpand; VAR=expanded")
        for name in ["cash$VAR one.txt", "safe$(touch marker).txt", "mixed.o",
                     "mixed.tmp", "mixed.txt", "alone.o", "single'file"]:
            (root / name).touch()
        (root / "folder.tmp").mkdir()
        for full in (True, False, True):
            run(c, "shopt " + ("-s" if full else "-u") + " complete_fullquote")
            expected = "cash$VAR one.txt" if full else "cashexpanded one.txt"
            check("cas", expected, wait="one")
            run(c, " history -w snapshot")
            last = (root / "snapshot").read_text(encoding="utf8").splitlines()[-1]
            assert (r"\$VAR" in last) == full, last
            check('"cas.txt"' + "\x02" * 5, expected, wait="one")
            check("'cas", "cash$VAR one.txt", wait="one")
            check(r"cash\$V", "cash$VAR one.txt", wait="one")
            check("single", "single'file", wait="file")
            check("safe", "safe$(touch marker).txt", wait="marker")
            assert not (root / "marker").exists()
            for switch in ("-u", "-s"):
                run(c, f"shopt {switch} direxpand")
                check("$HOME/cas", str(root / expected), wait="one")
                run(c, " history -w snapshot")
                last = (root / "snapshot").read_text(encoding="utf8").splitlines()[-1]
                assert ("$HOME" in last) == (switch == "-u"), last
        run(c, "FIGNORE=.o:.tmp::.o")
        for mode in ("", "complete -f probe"):
            if mode:
                run(c, mode)
            for force in (True, False, True):
                run(c, "shopt " + ("-s" if force else "-u") + " force_fignore")
                check("mix", "mixed.txt", wait="txt")
                check("alo", "alo" if force else "alone.o", wait=None if force else "ne.o")
                check("nomatch", "nomatch")
                check("fold", "folder.tmp/", wait="tmp")
        run(c, """_custom(){ echo "$COMP_LINE" > context; COMPREPLY=(answer.o); }; complete -F _custom probe""")
        check("ans", "answer.o", wait="wer.o")
        file_text(root / "context", "probe ans\n")
        run(c, "shopt -u complete_fullquote; complete -o fullquote -f probe")
        check("cas", "cash$VAR one.txt", wait="one")
        run(c, "shopt -s complete_fullquote; complete -F _custom probe")
        run(c, """_custom(){ echo "$COMP_LINE" > context; compopt -o noquote; COMPREPLY=('cash$VAR'); }""")
        check("cas", "cashexpanded", wait="VAR")
        file_text(root / "context", "probe cas\n")
        run(c, "echo ok > here")
        file_text(root / "here", "ok\n")
        send(c, "exit 0")
        assert c.exit_code() == 0


def hosts(exe, root, flags):
    (root / "hosts one").write_text(
        "# comment\n127.0.0.1 db.local db-alias db-alias # db-hidden\n"
        "::1 server.local db-alias\nbad invalid\n", encoding="utf8")
    (root / "second").write_text("192.0.2.1 db-other\n")
    (root / "notes@local.txt").touch()
    with session(exe, root, flags) as c:
        prompt(c)
        run(c, """HOSTFILE='hosts one'; probe(){ echo "$1" > result; }""")

        def check(prefix, expected, wait=None):
            (root / "result").unlink(missing_ok=True)
            if flags:
                run(c, " history -c")
            c.keys(("probe " + prefix + "\t").encode())
            if wait:
                c.expect(wait.encode(), plain=True)
            send(c, "")
            file_text(root / "result", expected + "\n")
            prompt(c)

        check("user@db-a", "user@db-alias", "lias")
        check("@ser", "@server.local", "ver.local")
        check("@db-h", "@db-h")
        check("@inv", "@inv")
        check("notes@lo", "notes@local.txt", "cal.txt")
        run(c, "shopt -u hostcomplete")
        check("user@db-a", "user@db-a")
        check("notes@lo", "notes@local.txt", "cal.txt")
        run(c, "shopt -s hostcomplete; HOSTFILE=second")
        check("user@db-", "user@db-other", "other")
        check("user@", "user@db-other", "other")
        run(c, "HOSTFILE=absent")
        check("@db-", "@db-")
        run(c, "HOSTFILE=second; complete -W 'user@db-custom' probe")
        check("user@db-", "user@db-custom", "custom")
        run(c, "shopt -u hostcomplete")
        check("user@db-", "user@db-custom", "custom")
        send(c, "exit 0")
        assert c.exit_code() == 0


def mail(exe, root, flags):
    box = root / "box"
    box.write_bytes(b"old")
    other = root / "other"
    other.write_bytes(b"old")
    base = 1700000000
    os.utime(box, (base, base))
    os.utime(other, (base, base))
    with session(exe, root, flags) as c:
        prompt(c)

        def check(cmd=":", expected=None):
            before = len(c.transcript())
            run(c, cmd)
            output = c.transcript()[before:]
            count = output.count("has been read") + output.count("You have new mail")
            assert count == int(expected is not None), (cmd, output, expected)
            if expected:
                assert expected in output, (expected, output)

        check("unset MAILPATH; MAIL=box MAILCHECK=0")
        os.utime(box, (base+10, base))
        check()
        check("shopt -s mailwarn")
        os.utime(box, (base+20, base))
        check(expected="The mail in box has been read")
        check()
        with box.open("ab") as out:
            out.write(b"new")
        os.utime(box, (base+20, base+30))
        check(expected="You have new mail in box")
        check("unset MAILCHECK")
        os.utime(box, (base+35, base+30))
        check()
        check("MAILCHECK=600")
        os.utime(box, (base+40, base+30))
        check()
        check("MAILCHECK=0", "The mail in box has been read")
        check("shopt -u mailwarn")
        os.utime(box, (base+50, base+30))
        check()
        check("shopt -s mailwarn; MAILPATH=other:other:absent")
        os.utime(box, (base+60, base+30))
        check()
        os.utime(other, (base+10, base))
        check(expected="The mail in other has been read")
        # Deny sharing without editing ACLs. Restoring access must not
        # make the same mailbox look like a new delivery.
        import _winapi as win
        lock = win.CreateFile(str(other), win.GENERIC_READ, 0, 0, win.OPEN_EXISTING, 0, 0)
        try:
            check()
        finally:
            win.CloseHandle(lock)
        check()
        other.rename(root / "rotated")
        other.write_bytes(b"new")
        os.utime(other, (base+20, base))
        check(expected="You have new mail in other")
        check()
        other.unlink()
        other.mkdir()
        check()
        send(c, "exit 0")
        assert c.exit_code() == 0


def nolog(exe, root, flags):
    with session(exe, root, flags) as c:
        prompt(c)
        for switch, token in [("+o", "before"), ("-o", "during"), ("+o", "after")]:
            run(c, "set " + switch + " nolog")
            run(c, "echo " + token)
        run(c, "history > saved")
        send(c, "exit 0")
        assert c.exit_code() == 0
    for filename in ("saved", "history"):
        data = (root / filename).read_text(encoding="utf8").splitlines()
        for token in ("before", "during", "after"):
            assert sum(s.endswith("echo " + token) for s in data) == 1, data


def hangup(exe, root, flags):
    import _winapi as win
    from job_control import sentinel, signalled
    with sentinel() as peer, session(exe, root, flags, login=True) as c:
        prompt(c)
        run(c, "shopt -s huponexit checkjobs")
        run(c, "{ trap 'echo running >> hup' HUP; echo ready > ready; read -r running; } &")
        file_text(root / "ready", "ready\n")
        run(c, "{ trap 'echo stopped >> paused' HUP; echo armed; read -r pending; } &")
        # A prompt can precede the asynchronous echo. Wait for a separate
        # command to verify the job installed its handler before stopping it.
        run(c, "p=$!; sleep .2; kill -STOP $p; wait $p; echo $? > state")
        file_text(root / "state", "147\n")
        run(c, """python.exe -c 'import pathlib,time,os; pathlib.Path("native").write_text(str(os.getpid())); time.sleep(30)' &""")
        marker = root / "native"
        until(lambda: marker.exists() and marker.stat().st_size > 0, "native did not start")
        handle = win.OpenProcess(0x100000, False, int(marker.read_text()))
        try:
            send(c, "exit 17")
            c.expect(rb"There are active jobs", plain=True)
            prompt(c)
            assert not signalled(handle)
            assert not any((root / name).exists() for name in ("hup", "paused"))
            send(c, "exit 17")
            assert c.exit_code() == 17, c.transcript()
            file_text(root / "hup", "running\n")
            file_text(root / "paused", "stopped\n")
            assert signalled(handle, 3000)  # Job cleanup only, no POSIX trap claim.
            assert peer.poll() is None
        finally:
            win.CloseHandle(handle)


def size(exe, root, flags):
    (root / "pause.py").write_text(
        "from pathlib import Path\nimport time\nPath('ready').touch()\n"
        "for i in range(500):\n if Path('go').exists(): break\n time.sleep(.01)\n")
    with session(exe, root, flags) as c:
        prompt(c)
        for setup, redirect, columns, rows, expected in [
            ("", "", 93, 24, "24:93"),
            ("shopt -u checkwinsize; ", "", 76, 21, "8:9"),
            ("shopt -s checkwinsize; ", " 2>err", 83, 22, "8:9"),
            ("", "", 108, 26, "26:108"),
        ]:
            for name in ("ready", "go", "result"):
                (root / name).unlink(missing_ok=True)
            run(c, setup + "LINES=8 COLUMNS=9")
            send(c, "python.exe pause.py" + redirect + "; echo $LINES:$COLUMNS > result")
            until((root / "ready").exists, "child not ready")
            c.resize(columns, rows)
            (root / "go").touch()
            file_text(root / "result", expected + "\n")
            prompt(c)
        run(c, "LINES=5; (LINES=7; python.exe -V; echo $LINES > child); echo $LINES > parent")
        file_text(root / "child", "26\n")
        file_text(root / "parent", "5\n")
        send(c, "exit 0")
        assert c.exit_code() == 0


if __name__ == "__main__":
    exe = str(Path(sys.argv[1]).resolve(strict=True))
    for test in (navigation, completion, size, hangup, hosts, mail, nolog):
        if len(sys.argv) > 2 and test.__name__ not in sys.argv[2:]:
            continue
        for flags in ("", "all"):
            with tempfile.TemporaryDirectory(prefix="fsh-v22-") as tmp:
                test(exe, Path(tmp), flags)
                print(test.__name__, flags or "default", "passed")
