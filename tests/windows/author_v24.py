"""Local completion layers in both Windows editors, verified by a native argv probe."""
import json
import hashlib
from pathlib import Path
import subprocess
import tempfile
import time
import sys
from conpty import Console
from interactive_v16 import environment, prompt, send

exe = str(Path(sys.argv[1]).resolve(strict=True))


def check(root):
    subprocess.run(["rustc", Path(__file__).with_name("argv_v15.rs"), "-o", root / "ship.exe"],
                   cwd=root, check=True)
    home = root / "home"
    user = home / ".fsh/completions/ship.json"
    draft = home / ".fsh/completions-generated/ship.json"
    for p in (user, draft, root / ".fsh/completions/ship.json"):
        p.parent.mkdir(parents=True)
    (root / ".fsh/completions/ship.json").write_text('{"schema":1,"command":"ship","positions":["project"]}')
    (root / "destFolder").mkdir()
    (root / "destFile").touch()
    for mode in ("off", "menu"):
        env = environment(home, mode)
        env.update(PATH=str(root), PATHEXT=".EXE")
        draft.write_text('{"schema":1,"command":"ship","positions":["generated"]}')
        user.write_text("{")
        with Console.open([exe, "--noprofile"], root, env, columns=140) as c:
            prompt(c)

            def test(line, expected, match=None):
                c.keys(line.encode() + b"\t")
                if match:
                    c.expect(match.encode(), plain=True)
                time.sleep(.16)
                send(c, " >chosen; echo DONE")
                c.expect(rb"\r?\nDONE\r?\n", plain=True)
                prompt(c)
                actual = [bytes.fromhex(s).decode() for s in (root / "chosen").read_text().splitlines()[1:]]
                assert expected == actual, (line, expected, actual, c.raw_output()[-600:])

            test("ship ge", ["generated"], "ship.json")
            if mode == "menu":
                user.write_text(json.dumps(dict(schema=1, command="ship",
                    positions=[f"alpha{i:03}" for i in range(300)] + ["alpha 最后"])))
                c.keys(b"ship a\t")
                c.expect(b"1-5 / 301", plain=True)
                c.keys("最".encode())
                c.expect("> alpha 最后".encode(), plain=True)
                c.keys(b"\r")
                send(c, " >chosen; echo BIG25")
                c.expect(rb"\r?\nBIG25 *\r?\n", plain=True)
                prompt(c)
                assert bytes.fromhex((root / "chosen").read_text().splitlines()[1]).decode() == "alpha 最后"
            for value in ["eu", "es", "east $(touch marker) $HOME"]:
                row = dict(schema=1, command="ship", subcommands=[
                    dict(name="deploy", options=[dict(names=["--region", "-r"], values=[value])]),
                    dict(name="status"), dict(name="open", files="directories")])
                user.write_text(json.dumps(row))
                test("ship deploy --region=e", ["deploy", "--region=" + value])
            assert not (root / "marker").exists()
            test("ship status --r", ["status", "--r"])
            test("ship open dest", ["open", "destFolder/"])
            user.write_text('{"schema":1,"command":"ship","bad":0}')
            test("ship deploy -r e", ["deploy", "-r", value], "unknown field")
            user.unlink()
            test("ship ge", ["generated"])
            draft.unlink()
            test("ship proj", ["proj"])
            pkg = root / "package.json"
            manifest = dict(id="ship", command="ship", version="1.0.0", min_fsh="2.4.0", platform="all",
                            license="MIT", author="test", tool="1", description="test", example="ship x",
                            limits="static", group="example", format=1)
            rule = dict(schema=1, command="ship", positions=["x managed"],
                        tests=[dict(line="ship x", candidates=["x managed"])])
            pkg.write_bytes(json.dumps(dict(manifest=manifest, rule=rule)).encode())
            def manage(*flags):
                subprocess.run([exe, "--completions", *flags], check=True, cwd=root, env=env)
            manage("install", "--file", pkg, "--sha256", hashlib.sha256(pkg.read_bytes()).hexdigest())
            test("ship x", ["x managed"])
            manage("disable", "ship")
            test("ship x", ["x"])
            manage("enable", "ship")
            test("ship x", ["x managed"])
            user.write_text(json.dumps(dict(schema=1, command="ship", positions=["~/literal"])))
            test("ship ~", ["~/literal"])
            user.write_text(json.dumps(row))
            send(c, "complete -W 'direct' ship")
            prompt(c)
            test("ship di", ["direct"])
            send(c, "complete -W '$HOME' ship")
            prompt(c)
            test("ship $", ["$HOME"])
            send(c, "complete -W 'other' ship")
            prompt(c)
            test("ship de", ["de"])
            send(c, "complete -r ship")
            prompt(c)
            test("ship de", ["deploy"])
            send(c, "exit 0")
            assert c.exit_code() == 0
        with Console.open([exe, "--norc"], root, env) as c:
            prompt(c)
            test("ship dep", ["dep"])
            user.unlink()
            test("ship x", ["x"])
            manage("remove", "ship")
            send(c, "exit 0")
            assert c.exit_code() == 0
        print("S85-S88 Windows editor passed", mode)


with tempfile.TemporaryDirectory() as tmp:
    check(Path(tmp))
