"""S89–93. No HTTP, profiles or external commands. A fresh process for every read."""
import concurrent.futures
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

exe = Path(sys.argv[1]).resolve(strict=True)


def data(name, ver, value):
    m = dict(id=name, command=name, version=ver, min_fsh="2.4.0", platform="all", license="MIT",
             author="fixture", tool="1.x", description="local fixture", example=name + " x",
             limits="static", group="examples", format=1)
    r = dict(schema=1, command=name, positions=[value],
             tests=[dict(line=name+" x", candidates=[value]), dict(line=name+" z", candidates=[])])
    return dict(manifest=m, rule=r)


def check(root):
    home = root / "home"
    home.mkdir()
    store = home / ".fsh/completions-store"
    other = root / "other"
    other.mkdir()
    src = root / "source.json"

    def run(*args, fail=False, dest=home):
        env = dict(os.environ, HOME=str(dest), USERPROFILE=str(dest), PATH="",
                   FSH_COMPLETIONS="auto", FSH_COMPLETIONS_DISABLE="")
        p = subprocess.run([exe, "--completions", *args], cwd=root, env=env, stdin=subprocess.DEVNULL,
                           timeout=8, capture_output=True)
        assert p.returncode == (2 if fail else 0), (args, p)
        return (p.stderr if fail else p.stdout).decode()

    def query(k="ship", dest=home):
        return json.loads(run("query", "--line", k+" x", "--json", dest=dest))

    def put(v, *extra, fail=False):
        body = v if isinstance(v, bytes) else json.dumps(v).encode()
        src.write_bytes(body)
        h = hashlib.sha256(body).hexdigest()
        run("install", "--file", src, "--sha256", h, *extra, fail=fail)
        return h

    a = data("ship", "1.0.0", "x one")
    b = data("ship", "2.0.0", "x two")
    for flags in [[], ["--json"], ["--select"]]:
        assert "catalog refresh" in run("recommend", *flags, fail=True)
    assert not store.exists()
    assert "catalog refresh" in run("list")
    assert "catalog refresh" in run("install", "ship", fail=True)
    put(a, "--dry-run")
    assert not store.exists()
    run("install", "--file", src, "--sha256", "0"*64, fail=True)
    run("install", "github:owner/repo/ship@1.0.0", fail=True)
    run("install", "github:owner/repo/ship@latest", "--sha256", "0"*64, fail=True)
    assert "owner/repo" in run("install", "github:owner/repo/ship@1.0.0", "--sha256", "a"*64, "--dry-run")
    for bad in [b"["*17+b"]"*17, b" " * 524289, data("CON","1.0.0","x"),
                data("../file","1.0.0","x"), data("Ship","1.0.0","x"),
                dict(a, manifest=dict(a["manifest"], min_fsh="99.0.0")),
                dict(a, manifest=dict(a["manifest"], platform="other")),
                dict(a, rule=dict(a["rule"], tests=[])), dict(a, rule=dict(a["rule"], positions=["wrong"])),
                dict(a, postinstall="touch marker"), dict(a, rule=dict(a["rule"], script="exit 1"))]:
        put(bad, fail=True)
    assert not store.exists() and not (root/"marker").exists()
    h1 = put(a)
    assert query()["source"] == "installed" and query()["candidates"] == ["x one"]
    idx = store / "index.json"
    old = idx.read_bytes()
    (store/".fsh-store.pending").write_bytes(b"incomplete")
    assert query()["version"] == "1.0.0"
    sig = root/"catalog.sig"
    sig.write_bytes(b"a"*128)
    run("catalog", "refresh", "--file", src, sig, fail=True)
    assert idx.read_bytes() == old
    h2 = put(b)
    assert query()["version"] == "2.0.0"
    run("rollback", "ship")
    assert query()["version"] == "1.0.0"
    run("pin", "ship")
    assert "skip" in run("update", "ship")
    assert "local fixture" in run("info", "ship")
    run("disable", "ship")
    assert query()["source"] is None
    run("export", "--lock", "versions.json")
    run("export", "--bundle", "bundle")
    bundle = root / "bundle"
    lock = (bundle/"lock.json").read_bytes()
    assert lock == (root/"versions.json").read_bytes() and str(root).encode() not in lock
    assert json.loads(lock)["packages"][0]["pinned"]
    (bundle/h1).write_bytes(b"damage")
    run("restore", "--offline", bundle, dest=other, fail=True)
    assert not (other/".fsh").exists()
    (bundle/h1).write_bytes((store/h1).read_bytes())
    run("restore", "--offline", bundle, dest=other)
    assert query(dest=other)["source"] is None
    run("enable", "ship", dest=other)
    assert query(dest=other)["version"] == "1.0.0"
    run("enable", "ship")
    run("unpin", "ship")

    def reader(_):
        for _ in range(8):
            q = query()
            assert (q["version"], q["candidates"]) in [("1.0.0", ["x one"]), ("2.0.0", ["x two"])]

    with concurrent.futures.ThreadPoolExecutor(max_workers=3) as pool:
        futures = [pool.submit(reader, i) for i in range(3)]
        for _ in range(8):
            run("rollback", "ship")
        for f in futures:
            f.result()
    (store/h1).write_bytes(b"bad")
    assert query()["source"] is None
    put(a)
    assert query()["version"] == "1.0.0"
    put(data("git", "1.0.0", "x custom"))
    assert query("git")["source"] == "installed"
    draft = home / ".fsh/completions-generated/git.json"
    draft.parent.mkdir(exist_ok=True)
    draft.write_text('{"schema":1,"command":"git","positions":["xdraft"]}')
    custom = home / ".fsh/completions/git.json"
    custom.parent.mkdir(exist_ok=True)
    custom.write_text('{"schema":1,"command":"git","positions":["xlocal"]}')
    assert query("git")["candidates"] == ["xlocal"]
    assert "installed=shadowed" in run("explain", "git")
    custom.unlink()
    assert "builtin=shadowed" in run("explain", "git")
    run("disable", "git")
    assert "generated=disabled" in run("explain", "git")
    assert "builtin=disabled" in run("explain", "git")
    assert query("git")["source"] is None
    run("remove", "git")
    assert query("git")["source"] == "builtin"
    hand = home / ".fsh/completions/ship.json"
    hand.parent.mkdir(exist_ok=True)
    hand.write_text('{"schema":1,"command":"ship","positions":["xyz"]}')
    put(b, fail=True)
    assert query()["source"] == "user"
    run("remove", "ship")
    assert hand.exists() and not (store/h1).exists() and not (store/h2).exists()
    orphan = store / ("a"*64)
    orphan.write_bytes(b"old")
    assert "3 bytes" in run("prune", "--dry-run") and orphan.exists()
    run("prune")
    assert not orphan.exists()


with tempfile.TemporaryDirectory() as tmp:
    check(Path(tmp).resolve())
print("S89-S93 local packages, transactions, offline restore and concurrent readers passed")
