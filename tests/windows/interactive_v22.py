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


def session(exe, root, flags):
    env = environment(root, flags)
    env["PATH"] = str(Path(sys.executable).parent) + os.pathsep + env["PATH"]
    return Console.open([exe, "--norc"], root, env, columns=150, rows=28)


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
                assert (token in last) == (not expand), (token, expand, last)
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
        run(c, "echo ok > here")
        file_text(root / "here", "ok\n")
        send(c, "exit 0")
        assert c.exit_code() == 0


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
    for test in (navigation, completion, size):
        if len(sys.argv) > 2 and test.__name__ not in sys.argv[2:]:
            continue
        for flags in ("", "all"):
            with tempfile.TemporaryDirectory(prefix="fsh-v22-") as tmp:
                test(exe, Path(tmp), flags)
                print(test.__name__, flags or "default", "passed")
