"""S85-S88. Offline authoring with isolated HOME, empty PATH and no ship tool."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

exe = Path(sys.argv[1]).resolve(strict=True)


def run(*args, fail=False, disabled=""):
    env = dict(os.environ, PATH="", HOME=str(root), USERPROFILE=str(root),
               FSH_COMPLETIONS="static", FSH_COMPLETIONS_DISABLE=disabled)
    p = subprocess.run([exe, "--completions", *args], env=env, cwd=root,
                       capture_output=True, timeout=8)
    assert p.returncode == (2 if fail else 0), (args, p)
    return p


def query(line, *args, **kwargs):
    return json.loads(run("query", "--line", line, "--json", *args, **kwargs).stdout)


def check():
    assert json.loads(run("init", "ship").stdout)["command"] == "ship"
    assert not (root / ".fsh").exists()
    path = Path(run("init", "ship", "--save").stdout.decode().strip())
    assert path == root / ".fsh/completions/ship.json"
    run("init", "ship", "--save", fail=True)
    run("validate", path)
    run("test", path)
    valid = path.read_bytes()
    path.write_bytes(valid.ljust(65536))
    run("validate", path)
    for bad in [valid.ljust(65537), valid.replace(b"ship", b"sh\xffip", 1)]:
        path.write_bytes(bad)
        run("validate", path, fail=True)
    path.write_bytes(valid)
    for name in ["../a", "COM1", "nul.txt", ".test", "x:", "a" * 65]:
        run("init", name, fail=True)

    def put(data):
        path.write_text(json.dumps(data, ensure_ascii=False), encoding="utf8")

    basic = dict(schema=1, command="ship")
    row = dict(basic, subcommands=[
        dict(name="deploy", options=[dict(names=["--region", "-r"], values=["eu", "us"]),
             dict(name="--prod", requires=["--region"]), "--dev",
             dict(name="--log", repeatable=True)], exclusive=[["--prod", "--dev"]]),
        dict(name="status"), dict(name="env", subcommands=[
            dict(name="show", positions=["中文 项目"], files="directories")])],
        tests=[dict(line="ship deploy --region=e", candidates=["eu"]),
               dict(line="ship status --r", candidates=[])])
    put(row)
    run("validate", path)
    assert b"2 tests" in run("test", path).stdout
    q = query("ship deploy --region=e", "--file", path)
    assert q["inserts"] == ["eu "] and q["start"] == len("ship deploy --region=")
    assert query("ship deploy -re")["candidates"] == ["eu"]
    assert query("ship deploy --p")["candidates"] == []
    assert query("ship deploy -r eu --")["candidates"] == ["--dev", "--log", "--prod"]
    assert query("ship deploy -r eu --dev --log --")["candidates"] == ["--log"]
    assert query("ship env show 中")["candidates"] == ["中文 项目"]
    assert query("ship env show a")["fallback"] == "directories"
    put([dict(schema=1, command="base", options=["--shared"]), dict(row, extends="base")])
    assert query("ship --sh")["source"] == "user"
    assert query("ship --sh")["candidates"] == ["--shared"]
    put(dict(basic, positions=["~/literal"]))
    assert query("ship ~")["inserts"] == [r"\~/literal "]
    put(dict(basic, tests=[dict(line="ship x", candidates=["wrong"])]))
    run("test", path, fail=True)
    for bad in [dict(basic, schema=2), dict(basic, command="wrong"),
                dict(basic, extends="ship"), dict(basic, options=["--a", "--a"]),
                dict(basic, options=[dict(name="-a", requires=["-b"])]),
                dict(basic, options=[dict(name="-a", repeatable=1)]),
                dict(basic, exclusive=[["-a", "-b"]]), dict(basic, positions=["a"*257]),
                dict(basic, positions=["x\n"]), dict(basic, options=[dict(name="-a", description="\x1b[31m")]),
                dict(basic, source="https://invalid"), dict(basic, noquote=True),
                dict(basic, subcommands=[dict(name="a", function="touch marker")])]:
        put(bad)
        assert b"ship.json" in run("validate", path, fail=True).stderr
    path.write_bytes(b'{"command":"ship","command":"ship","schema":1}')
    assert b"byte" in run("validate", path, fail=True).stderr
    path.write_bytes(b'{"command":"ship","schema":01}')
    run("validate", path, fail=True)
    path.write_bytes(b" " * 65537)
    run("validate", path, fail=True)
    put(dict(command="ship", source="builtin", version="1"))
    run("query", "--file", path, "--line", "ship ", fail=True)
    path.unlink()
    (root / "ship.json").write_text(json.dumps(row))
    assert query("ship de")["source"] is None
    help_file = root / "old help.txt"
    data = ("  -v, \x1b[32m--verbose\x1b[0m  详细说明\r\n       second line\r\n"
            "  --color={auto,never}  颜色\r\n  -o, --output FILE  path\r\n  --partial={").encode()
    help_file.write_bytes(data)
    draft = run("generate", "ship", "--from-help", help_file)
    meta = json.loads(draft.stdout)
    assert b"warning" in draft.stderr
    assert meta["generator"]["sha256"] == hashlib.sha256(data).hexdigest()
    assert meta["options"][0] == dict(names=["-v", "--verbose"], description="详细说明 second line")
    assert meta["options"][2]["takes"] == "text"
    optional = root / "optional"
    optional.write_bytes(b"  --mode[={on,off}]  switch\n")
    assert json.loads(run("generate", "ship", "--from-help", optional).stdout)["options"][0]["attached"]
    assert query("ship --v")["source"] is None
    put(row)
    saved = Path(run("generate", "ship", "--from-help", help_file, "--save").stdout.decode().strip())
    run("validate", saved)
    assert query("ship de")["source"] == "user"
    assert query("ship --color=a", disabled="ship@user")["candidates"] == ["auto"]
    help_file.write_bytes(b"  -x, --e\x08example  manual\n")
    newer = json.loads(run("generate", "ship", "--from-man", help_file).stdout)
    assert newer["generator"]["sha256"] != meta["generator"]["sha256"]
    assert newer["options"][0]["names"] == ["-x", "--example"]
    run("generate", "ship", "--from-man", help_file, "--save", fail=True)
    assert json.loads(saved.read_bytes()) == meta and json.loads(path.read_bytes()) == row
    path.unlink()
    assert query("ship --v")["source"] == "generated"
    run("generate", "git", "--from-man", help_file, "--save")
    assert query("git che")["source"] == "builtin"
    assert query("git --ex", disabled="git@builtin")["source"] == "generated"
    assert not (root / "marker").exists()


with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp).resolve()
    check()
print("S85-S88 offline authoring passed")
