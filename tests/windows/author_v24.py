"""Local completion layers in both Windows editors, verified by a native argv probe."""
import json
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
            send(c, "exit 0")
            assert c.exit_code() == 0
        print("S85-S88 Windows editor passed", mode)


with tempfile.TemporaryDirectory() as tmp:
    check(Path(tmp))
