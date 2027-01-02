"""S255. Windows local publication regression for a supplied, standalone oc-rsync."""

import ctypes
import os
import subprocess as sp
import sys
import tempfile
import time
from pathlib import Path


def exercise(exe, root):
    env = {
        "PATH": "",
        "HOME": str(root),
        "USERPROFILE": str(root),
        "SYSTEMROOT": os.environ["SYSTEMROOT"],
    }

    def run(*args, ok=True):
        p = sp.run(
            [exe, *args],
            check=False,
            cwd=root,
            env=env,
            capture_output=True,
            timeout=15,
        )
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
    run("-rt", "src/", "dst/")
    assert target.read_bytes() == f.read_bytes()
    for existing in (False, True):
        interrupt(exe, root, env, run, existing)
    race(exe, root, env)
    # Keep the original recursive transfer scenario and explicit opt-outs.
    for i, flags in enumerate(([], ["--partial"], ["--inplace"], ["--delay-updates"])):
        f.write_bytes(os.urandom(4097 + i))
        run("-rt", *flags, "src/", "dst/")
        assert target.read_bytes() == f.read_bytes()
    print("recursive and explicit modes passed")


def start_copy(exe, root, env, name):
    return sp.Popen(
        [
            exe,
            "-rt",
            "--bwlimit=512",
            "src/" + name if name else "src/",
            "dst/" + name if name else "dst/",
        ],
        env=env,
        cwd=root,
        stdout=sp.PIPE,
        stderr=sp.PIPE,
    )


def wait_for_write(proc, dst, before):
    # Observe actual writes rather than killing a process still starting up.
    # Windows may report size zero until the last write handle closes.
    counters = (ctypes.c_uint64 * 6)()
    deadline = time.monotonic() + 6
    while time.monotonic() < deadline and proc.poll() is None:
        if not ctypes.windll.kernel32.GetProcessIoCounters(
            ctypes.c_void_p(int(proc._handle)), ctypes.byref(counters)
        ):
            raise ctypes.WinError()
        for entry in dst.iterdir():
            if entry.name not in before and counters[4] >= 65536:
                return entry
        time.sleep(0.01)
    raise AssertionError(("no transfer in progress", proc.poll(), list(dst.iterdir())))


def interrupt(exe, root, env, run, existing):
    name = "覆盖 旧" if existing else "新 文件"
    src, dst = root / "src" / name, root / "dst"
    final = dst / name
    src.write_bytes(os.urandom(4 << 20))
    if existing:
        final.write_bytes(b"preserve me")
    before = {p.name for p in dst.iterdir()}
    original = (final.read_bytes(), final.stat().st_mtime_ns) if existing else None
    with start_copy(exe, root, env, name if existing else "") as proc:
        try:
            active = wait_for_write(proc, dst, before)
            assert active != final, ("writing directly", active, active.stat().st_size)
            assert final.exists() == existing
            if existing:
                assert final.read_bytes() == original[0]
        finally:
            proc.terminate()
            proc.communicate(timeout=5)
    assert proc.returncode != 0
    assert {p.name for p in dst.iterdir()} == before, list(dst.iterdir())
    if existing:
        assert (final.read_bytes(), final.stat().st_mtime_ns) == original
    run("-rt", "src/" + name, "dst/" + name)
    assert final.read_bytes() == src.read_bytes()
    assert final.stat().st_mtime_ns == src.stat().st_mtime_ns
    print(name, "interrupt and restart passed")


def race(exe, root, env):
    name = "race"
    dst = root / "dst"
    final = dst / name
    (root / "src" / name).write_bytes(os.urandom(512 << 10))
    before = {p.name for p in dst.iterdir()}
    with start_copy(exe, root, env, name) as proc:
        try:
            assert wait_for_write(proc, dst, before) != final
            with final.open("xb") as winner:
                winner.write(b"other writer")
            _, err = proc.communicate(timeout=10)
            assert proc.returncode == 23, (proc.returncode, err)
        finally:
            if proc.poll() is None:
                proc.kill()
    assert final.read_bytes() == b"other writer"
    assert {p.name for p in dst.iterdir()} == before | {name}
    print("concurrent create preserved")


if __name__ == "__main__":
    assert __debug__
    with tempfile.TemporaryDirectory(prefix="同步 ") as temp:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(temp))
