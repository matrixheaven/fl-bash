"""S255. Local-only observations for a supplied, standalone oc-rsync."""

import os
from pathlib import Path
import subprocess as sp
import sys
import tempfile
import time


def exercise(exe, root):
    env = dict(
        PATH="",
        HOME=str(root),
        USERPROFILE=str(root),
        SYSTEMROOT=os.environ["SYSTEMROOT"],
    )

    def run(*args, ok=True):
        p = sp.run([exe, *args], cwd=root, env=env, capture_output=True, timeout=15)
        if ok:
            assert not p.returncode, (args, p.stderr)
        return p

    def snap(d):
        return {
            p.relative_to(d).as_posix(): (p.read_bytes(), p.stat().st_mtime_ns)
            for p in d.rglob("*")
            if p.is_file()
        }

    print(run("--version").stdout.splitlines()[0])
    src, dst = root / "src", root / "dst"
    src.mkdir()
    dst.mkdir()
    f = src / "中文 file"
    f.write_bytes(b"x\r\n\0")
    os.utime(f, ns=(1700000000123456700,) * 2)
    (src / "a.tmp").write_text("skip")
    (dst / "b.tmp").write_text("keep")
    (dst / "old").write_text("stale")
    initial = snap(dst)
    opts = ["-rti", "--omit-dir-times", "--exclude=*.tmp", "--delete", "src/", "dst/"]
    plan = run("-n", *opts)
    assert snap(dst) == initial and b"old" in plan.stdout
    actual = run(*opts)
    assert actual.stdout == plan.stdout, (actual, plan)
    target = dst / f.name
    assert target.read_bytes() == f.read_bytes() and set(snap(dst)) == {f.name, "b.tmp"}
    assert not run(*opts).stdout
    assert target.stat().st_mtime_ns == f.stat().st_mtime_ns
    assert (dst / "b.tmp").read_text() == "keep"
    assert b"file" in plan.stdout and plan.stdout.count(b"\n") == 2
    print(
        "delete plan",
        plan.stdout,
        "mtime delta ns",
        target.stat().st_mtime_ns - f.stat().st_mtime_ns,
    )
    nested = root / "nested"
    nested.mkdir()
    run("-rt", "src", "nested/")
    assert (nested / "src" / f.name).read_bytes() == f.read_bytes()
    f.write_bytes(b"changed")
    target.chmod(0o444)
    try:
        p = run("-rt", "src/", "dst/", ok=False)
        assert p.returncode == 23 and target.read_bytes() == b"x\r\n\0"
        print("read-only", p.returncode, target.read_bytes())
    finally:
        target.chmod(0o666)
    outside = root / "outside"
    outside.mkdir()
    (outside / "marker").write_bytes(b"guard")
    sp.run(
        [
            str(Path(os.environ["SystemRoot"]) / "System32/cmd.exe"),
            "/d",
            "/c",
            "mklink",
            "/J",
            r"src\link",
            str(outside),
        ],
        cwd=root,
        check=True,
        capture_output=True,
    )
    try:
        p = run("-rtni", "src/", "dst/", ok=False)
        assert b"skipping non-regular" in p.stdout and b"marker" not in p.stdout
        print("junction preview", p.returncode, p.stdout, p.stderr[:180])
        assert (outside / "marker").read_bytes() == b"guard"
    finally:
        (src / "link").rmdir()
    large = src / "large"
    large.write_bytes(os.urandom(4 << 20))
    with sp.Popen(
        [exe, "-rt", "--bwlimit=512", "src/", "dst/"],
        env=env,
        cwd=root,
        stdout=sp.PIPE,
        stderr=sp.PIPE,
    ) as p:
        time.sleep(0.35)
        interrupted = p.poll() is None
        assert interrupted
        if interrupted:
            p.terminate()
        print(
            "interrupted",
            interrupted,
            p.communicate(timeout=5)[1][:120],
            sorted(x.name for x in dst.iterdir()),
        )
    print(
        "partial size",
        (dst / "large").stat().st_size if (dst / "large").exists() else None,
    )
    run("-rt", "src/", "dst/")
    assert (dst / "large").read_bytes() == large.read_bytes()
    assert target.read_bytes() == f.read_bytes()
    print("restart complete", sorted(x.name for x in dst.iterdir()))


if __name__ == "__main__":
    assert __debug__
    with tempfile.TemporaryDirectory(prefix="同步 ") as temp:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(temp))
