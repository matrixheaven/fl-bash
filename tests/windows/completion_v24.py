"""Replay the same literal edit and argv checks on 2.3 and the new editor."""
import hashlib
import json
import subprocess
from pathlib import Path
import re
import shlex
import sys
import tempfile

from conpty import Console
from interactive_v16 import environment, prompt, send

HERE = Path(__file__).resolve().parents[1] / "completions"


def replay(exe, root, menu, mode):
    env = environment(root, "menu" if menu else "off")
    env.update(PATHEXT=".COM;.EXE;.BAT;.CMD", FSH_COMPLETIONS=mode, BASH_ENV="", ENV="")
    (root / "report.txt").touch()
    (root / "args.py").write_text(
        "import sys,json,pathlib\npathlib.Path('argv').write_text(json.dumps(sys.argv[1:]))\n")
    with Console.open([exe, "--noprofile", "--norc"], root, env, columns=160) as c:
        def run(cmd):
            send(c, cmd + "; echo MARK")
            c.expect(rb"\r?\nMARK\r?\n", plain=True)
            prompt(c)

        prompt(c)
        run('probe(){ ' + shlex.quote(Path(sys.executable).as_posix()) + ' args.py "$@"; }')
        for case in json.loads((HERE / "baseline.json").read_text(encoding="utf8")):
            run("complete -r; shopt -s progcomp progcomp_alias; " + case["setup"])
            raw = case["line"].encode()
            tail = raw[case["cursor"]:].decode()
            out = root / "argv"
            out.unlink(missing_ok=True)
            c.keys(raw + b"\x02" * len(tail) + b"\t")
            candidates = case["candidates"]
            if len(candidates) > 1:
                for item in candidates:
                    c.expect(re.escape(item.encode()), plain=True)
                if menu:
                    c.keys(b"\x1b")
            elif candidates and menu:
                # ConPTY may emit only the changed suffix after the cursor.
                before = raw[case["start"]:case["cursor"]].decode()
                changed = case["insert"].removeprefix(before).strip('" ')
                c.expect(re.escape(changed.encode()), plain=True)
            assert not out.exists()
            run("\x05")
            assert json.loads(out.read_bytes()) == case["argv"], (case, c.raw_output()[-600:])
            assert not (root / case["forbidden"]).exists()
        send(c, "exit 0")
        assert c.exit_code() == 0
    print("baseline OK", env["FSH_MODERN"], mode)


def routing(exe, root, menu):
    env = environment(root, "menu" if menu else "off")
    env.update(LC_ALL="zh_CN.UTF-8", PATH=str(root), PATHEXT=".EXE;.CMD", BASH_ENV="", ENV="")
    subprocess.run(["rustc", str(HERE.parent / "windows/argv_v15.rs"), "-o", str(root / "git.exe")],
                   cwd=root, check=True)
    (root / "cargo.exe").write_bytes((root / "git.exe").read_bytes())
    (root / "gzip.exe").write_bytes((root / "git.exe").read_bytes())
    (root / "jq.exe").write_bytes((root / "git.exe").read_bytes())
    (root / "checkout-file").touch()
    (root / "--raw-fixture").touch()
    (root / "--decomp-file").touch()
    with Console.open([exe, "--norc", "--noprofile"], root, env, columns=160) as c:
        # ConPTY may replay older output when the viewport changes. Only
        # the current command's marker proves its redirected file is ready.
        sequence = 0

        def run(text):
            nonlocal sequence
            sequence += 1
            marker = f"END24_{sequence}"
            send(c, text + "; echo " + marker)
            # ConPTY pads repainted lines to the full viewport width.
            c.expect(rb"\r?\n" + marker.encode() + rb" *\r?\n", plain=True)
            prompt(c)

        def probe(line, expected, visible=None):
            dest = root / "chosen"
            dest.unlink(missing_ok=True)
            left, _, right = line.partition("│")
            c.keys((left+right).encode() + b"\x02"*len(right) + b"\t")
            if visible and menu:
                c.expect(re.escape(visible.encode()), plain=True)
            run("\x05 >chosen")
            actual = [bytes.fromhex(v).decode() for v in dest.read_text().splitlines()[1:]]
            assert actual == expected, (line, expected, actual, c.raw_output()[-700:])

        prompt(c)
        probe("git chec", ["checkout"], "checkout")
        probe("jq --raw", ["--raw-fixture"], "--raw-fixture")
        probe("gzip --decomp", ["--decomp-file"], "--decomp-file")
        # Explicit local rules take precedence for arbitrary programs.
        run("complete -W '--raw-own' jq")
        probe("jq --raw", ["--raw-own"], "--raw-own")
        run("complete -r jq")
        if menu:
            for keys, selection, expected in [
                (b"cargo \t\t\t", b"build", "build"),
                (b"git ch\x1b[Z", b"cherry-pick", "cherry-pick"),
            ]:
                c.keys(keys)
                c.expect(b"> " + selection, plain=True)
                c.keys(b"\r")
                run(" >chosen")
                assert bytes.fromhex((root / "chosen").read_text().splitlines()[1]).decode() == expected

            c.keys(b"git ch\t")
            c.expect(b"> checkout", plain=True)
            c.keys(b"er")
            c.expect(b"> cherry ", plain=True)
            c.keys(b"\x1b[Z")
            c.expect(b"> cherry-pick", plain=True)
            c.keys(b"\r\x1f")
            run(" >chosen")
            assert bytes.fromhex((root / "chosen").read_text().splitlines()[1]).decode() == "cher"

            c.keys(b"cargo \t")
            c.expect(b"1-5 / 19", plain=True)
            c.keys(b"b")
            c.expect(b"> bench", plain=True)
            c.keys(b"\x7f")
            c.expect(b"1-5 / 19", plain=True)
            c.keys(b"cl")
            c.expect(b"> clean", plain=True)
            c.keys(b"\x1b")
            run(" >chosen")
            assert bytes.fromhex((root / "chosen").read_text().splitlines()[1]).decode() == "cl"

            for action, expected in [(b"\x1b", "ch"), (b"\r\x1f", "ch"), (b"\x1b[B\r", "cherry")]:
                dest = root / "chosen"
                dest.unlink(missing_ok=True)
                c.keys(b"git ch\t")
                c.expect("切换分支或恢复路径".encode(), plain=True)
                c.keys(action)
                assert not dest.exists()
                run(" >chosen")
                assert bytes.fromhex(dest.read_text().splitlines()[1]).decode() == expected
            c.keys(b"git ch\t")
            c.expect("应用选定的提交".encode(), plain=True)
            c.resize(13, 18)
            c.keys(b"\x1b[B\x1b[B")
            # Wait for the selected row, then for the accepted text to wrap.
            # Otherwise the second resize can race the first Enter in ConPTY.
            c.expect(b"> cherry-pi", plain=True)
            c.keys(b"\r")
            c.expect(b"ry-pick", plain=True)
            c.resize(100, 20)
            run(" >chosen")
            argv = [bytes.fromhex(v).decode() for v in dest.read_text().splitlines()[1:]]
            assert argv == ["cherry-pick"], (argv, c.raw_output()[-700:])
        probe("git.exe chec", ["checkout"], "checkout")
        c.keys(b"git -C $(touch side-effect) chec\t")
        if menu:
            c.expect(b"checkout", plain=True)
        c.interrupt()
        prompt(c)
        assert not (root / "side-effect").exists()
        probe("git che│out after", ["checkout", "after"], "checkout")
        probe("git -C '项目 A' chec", ["-C", "项目 A", "checkout"], "checkout")
        probe("git -C '项目 A\\' che│out '尾 部\\'", ["-C", "项目 A\\", "checkout", "尾 部\\"], "checkout")
        probe("cargo build --message-format=hu", ["build", "--message-format=human"], "human")
        # Last item lies outside both display limits and changes the common prefix.
        (root / "many").write_text("complete -W '" + " ".join(f"za{i:03}" for i in range(257)) + " zb' git")
        run("source ./many")
        c.keys(b"git z\t")
        c.expect("继续输入缩小范围".encode(), plain=True)
        if menu:
            c.keys(b"\x1b")
        run(" >chosen")
        assert bytes.fromhex((root / "chosen").read_text().splitlines()[1]).decode() == "z"
        run("complete -r git")
        run("alias g='git -Cdir'")
        probe("g chec", ["-Cdir", "checkout"], "checkout")
        run("shopt -u progcomp_alias")
        probe("g chec", ["-Cdir", "checkout-file"], "checkout-file")
        run("shopt -s progcomp_alias; complete -W checkmine git")
        probe("git chec", ["checkmine"], "checkmine")
        run("complete -W other git")
        probe("git chec", ["chec"])
        for option in ("default", "bashdefault"):
            run("complete -o " + option + " -W other git")
            probe("git chec", ["checkout-file"], "checkout-file")
        run("complete -r; complete -D -W checkdefault")
        probe("git chec", ["checkdefault"], "checkdefault")
        run("complete -r; FSH_COMPLETIONS=off")
        probe("git chec", ["checkout-file"], "checkout-file")
        run("FSH_COMPLETIONS=static; FSH_COMPLETIONS_DISABLE=git@builtin")
        probe("git chec", ["checkout-file"], "checkout-file")
        run("unset FSH_COMPLETIONS_DISABLE; shopt -u progcomp")
        probe("git chec", ["checkout-file"], "checkout-file")
        run("shopt -s progcomp; git(){ git.exe \"$@\"; }")
        probe("git chec", ["checkout-file"], "checkout-file")
        run("unset -f git; alias a=b; alias b=a")
        c.keys(b"a chec\t")
        if menu:
            c.expect(b"checkout-file", plain=True)
        c.interrupt()
        prompt(c)
        probe("git chec", ["checkout"], "checkout")
        send(c, "exit 0")
        assert c.exit_code() == 0
    print("static routing OK", env["FSH_MODERN"])


if __name__ == "__main__":
    exe = str(Path(sys.argv[1]).resolve(strict=True))
    print(hashlib.sha256(Path(exe).read_bytes()).hexdigest())
    for menu in (False, True):
        with tempfile.TemporaryDirectory() as tmp:
            replay(exe, Path(tmp), menu, "off")
        if "--baseline-only" not in sys.argv:
            with tempfile.TemporaryDirectory() as tmp:
                routing(exe, Path(tmp), menu)
