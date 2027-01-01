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
    env = dict(os.environ, LC_ALL="zh_CN.UTF-8", HOME=str(root), USERPROFILE=str(root), PATHEXT=".CMD;.EXE",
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
    assert run("recommend").strip()=="暂无可新增的补全包"
    env["LC_ALL"]="fr_FR.UTF-8"
    assert run("recommend").strip()=="No new completions available"
    env["LC_ALL"]="zh_CN.UTF-8"
    for k in ["rg","bat","ansible"]:
        f=tools/(k+(".cmd" if os.name=="nt" else ""))
        f.write_text("echo called > marker\n")
        f.chmod(0o755)
    result=run("recommend","--json")
    data=json.loads(result)
    assert [r["command"] for r in data["recommendations"]]==["ansible","bat","rg"]
    assert len(data["skipped"])==4 and str(root) not in result and "工具" not in result
    details=run("recommend","--details")
    assert "网络共享" in details and "跳过" in details and "rg" in details
    report=run("recommend")
    assert report==run("recommend","--select")
    assert all(name in report for name in ("ansible","bat","rg","3 个命令","recommend --select"))
    assert all(s not in report for s in ("PATH","available","official","@","\x1b","仅核对"))
    if os.name=="nt":
        sys.path.insert(0,str(Path(__file__).resolve().parents[1]/"windows"))
        from conpty import Console
        with Console.open([str(exe),"--completions","recommend","--select"],root,env,columns=120) as c:
            c.expect("推荐补全".encode(),plain=True)
            for name in (b"ansible",b"bat",b"rg"):
                c.expect(name,plain=True)
            c.expect("Esc 取消".encode(),plain=True)
            assert b"PATH skipped" not in c.raw_output() and b"official" not in c.raw_output()
            c.keys(b"\x1b[B \x1b[B \r")
            c.expect("安装 2 项".encode(),plain=True)
            c.expect(b"bat",plain=True)
            c.expect(b"rg",plain=True)
            c.expect("确认安装".encode(),plain=True)
            c.keys(b"n")
            c.expect("已选 2".encode(),plain=True)
            c.keys(b"\x1b")
            assert c.exit_code()==0
            assert c.raw_output().count(b"\x1b[?1049h")==1
            assert b"\x1b[?1049l" in c.raw_output()
        with Console.open([str(exe),"--completions","recommend","--select"],root,env,columns=36,rows=4) as c:
            c.expect(b"1/3",plain=True)
            c.keys(b"\x1b[A")
            c.expect(b"3/3",plain=True)
            c.keys(b"\r")
            c.expect("下载及新增".encode(),plain=True)
            c.resize(18,4)
            c.keys(b"\x1b[B")
            c.expect("请放大".encode(),plain=True)
            c.keys(b"y\x1b")
            assert c.exit_code()==0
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
    assert all(s in run("recommend","--all") for s in ("自定义规则","已固定","已停用"))
    assert json.loads(run("query","--line","bat --sty","--json"))["source"]=="installed"
    print("S112–115 signed offline recommendation OK")
