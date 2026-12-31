"""Optional production-key rehearsal with a current signed release, no network."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

exe, catalog = (Path(s).resolve(strict=True) for s in sys.argv[1:])
with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp).resolve()
    tools = root / "工具 A"
    tools.mkdir()
    env = dict(os.environ, HOME=str(root), USERPROFILE=str(root), PATHEXT=".CMD;.EXE",
               PATH=os.pathsep.join([str(tools), "", ".", str(tools), str(root/"missing"), "//invalid/share"]))
    def run(*args, fail=False):
        p = subprocess.run([exe, "--completions", *args], env=env, cwd=root, capture_output=True,
                           timeout=8, stdin=subprocess.DEVNULL)
        assert p.returncode == (2 if fail else 0), (args, p)
        return (p.stderr if fail else p.stdout).decode()

    assert "catalog refresh" in run("recommend",fail=True)
    run("catalog","refresh","--file",catalog/"catalog.json",catalog/"catalog.sig")
    idx=root/".fsh/completions-store/index.json"
    snap=idx.read_bytes()
    assert not json.loads(run("recommend","--json"))["recommendations"]
    for k in ["rg","bat","ansible"]:
        f=tools/(k+(".cmd" if os.name=="nt" else ""))
        f.write_text("echo called > marker\n")
        f.chmod(0o755)
    result=run("recommend","--json")
    data=json.loads(result)
    assert [r["command"] for r in data["recommendations"]]==["ansible","bat","rg"]
    assert len(data["skipped"])==4 and str(root) not in result and "工具" not in result
    assert "rg@" in run("recommend","--select")
    if os.name=="nt":
        sys.path.insert(0,str(Path(__file__).resolve().parents[1]/"windows"))
        from conpty import Console
        with Console.open([str(exe),"--completions","recommend","--select"],root,env,columns=120) as c:
            c.expect(b"Esc cancel",plain=True)
            c.keys(b"\x1b[B \x1b[B \r")
            c.expect(b"Total download",plain=True)
            c.keys(b"\x1b")
            assert c.exit_code()==0
            assert b"install bat@" in c.raw_output() and b"install rg@" in c.raw_output()
    assert idx.read_bytes()==snap and not (root/"marker").exists()
    run("install","rg","bat","--offline",catalog,"--yes")
    run("pin","bat")
    run("disable","rg")
    user=root/".fsh/completions/ansible.json"
    user.parent.mkdir(exist_ok=True)
    user.write_text('{"schema":1,"command":"ansible","positions":["one"]}')
    assert not json.loads(run("recommend","--json"))["recommendations"]
    rows=json.loads(run("recommend","--all","--json"))["recommendations"]
    assert [r["reason"] for r in rows]==["user","pinned","disabled"]
    assert json.loads(run("query","--line","bat --sty","--json"))["source"]=="installed"
    print("S112–115 signed offline recommendation OK")
