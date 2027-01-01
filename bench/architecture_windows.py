"""Windows x64 local release measurements. Only installs into fresh portable roots."""

import argparse
import ctypes as c
import hashlib
import itertools
import json
import msvcrt
import os
import re
import shutil
import statistics
import struct
import subprocess as sp
import tempfile
import time
from pathlib import Path

kernel = c.WinDLL("kernel32", use_last_error=True)
kernel.OpenProcess.restype = c.c_void_p
selected = "awk,sed,grep,jq,cat,wc,cut,sort,find,xargs"
samples = 11


def pe(exe):
    b = exe.read_bytes()
    pos = struct.unpack_from("<I", b, 60)[0]
    start = pos + 24 + struct.unpack_from("<H", b, pos + 20)[0]
    sections = {}
    for i in range(struct.unpack_from("<H", b, pos + 6)[0]):
        name, size = struct.unpack_from("<8sI", b, start + 40 * i)
        sections[name.rstrip(b"\0").decode()] = size
    return {
        "bytes": len(b),
        "sha256": hashlib.sha256(b).hexdigest(),
        "text": sections[".text"],
        "rdata": sections[".rdata"],
    }


def disk(root):
    seen = set()
    allocated = logical = count = 0
    for f in root.rglob("*"):
        if not f.is_file():
            continue
        count += 1
        st = f.stat()
        k = st.st_dev, st.st_ino
        assert st.st_ino
        if k in seen:
            continue
        seen.add(k)
        with f.open("rb") as fp:
            buf = c.create_string_buffer(24)
            h = c.c_void_p(msvcrt.get_osfhandle(fp.fileno()))
            if not kernel.GetFileInformationByHandleEx(h, 1, buf, 24):
                raise c.WinError(c.get_last_error())
            allocated += struct.unpack_from("<q", buf)[0]
        logical += st.st_size
    return {
        "files": count,
        "unique": len(seen),
        "allocated": allocated,
        "logical": logical,
    }


def symbols(path):
    symbols = {}
    for line in path.read_text("utf8", errors="replace").splitlines():
        m = re.match(r" 0001:([0-9a-fA-F]+)\s+(\S+)\s+\w+ f ", line)
        if m:
            symbols.setdefault(int(m[1], 16), m[2])
    starts = sorted(symbols)
    rows = [
        (b - a, symbols[a])
        for a, b in itertools.pairwise(starts)
        if re.search(r"8flash_sh|9fsh_tools", symbols[a])
    ]
    assert rows
    return sorted(rows, reverse=True)[:8]


def idle(cmd, env, shell):
    with sp.Popen(cmd, stdin=sp.PIPE, stdout=sp.PIPE, env=env) as p:
        try:
            if shell:
                assert p.stdout.read(4) == b"FSHR"
            time.sleep(0.12)
            assert p.poll() is None
            buf = c.create_string_buffer(72)
            h = kernel.OpenProcess(0x410, False, p.pid)
            if not h:
                raise c.WinError(c.get_last_error())
            try:
                if not kernel.K32GetProcessMemoryInfo(c.c_void_p(h), buf, len(buf)):
                    raise c.WinError(c.get_last_error())
                return struct.unpack_from("<Q", buf, 16)[0]
            finally:
                kernel.CloseHandle(c.c_void_p(h))
        finally:
            p.communicate(timeout=5)


def run(cmd, env, data=b"", expected=b""):
    t = time.perf_counter_ns()
    r = sp.run(cmd, check=False, input=data, capture_output=True, env=env, timeout=20)
    ms = (time.perf_counter_ns() - t) / 1e6
    assert not r.returncode and r.stdout.strip() == expected and not r.stderr, (cmd, r)
    return round(ms, 3)


def profile(exe, shell, layout=False):
    root = exe.parent
    env = dict(
        os.environ,
        PATH=str(root / "bin") if layout else "",
        HOME=str(root),
        BASH_ENV="",
        ENV="",
        LC_ALL="C",
    )
    for key in ("FLASH_SH_ENCODED", "FLASH_SH_NO_INPROC", "FLASH_SH_SELF_SH"):
        env.pop(key, None)
    block = b"x" * 8388608
    if shell:
        start = lambda: run([exe, "-c", ":"], env)
        bulk = lambda: run(
            [exe, "-c", "i=0; while ((i<50000)); do ((++i)); done; echo $i"],
            env,
            expected=b"50000",
        )
        wait = [exe, "--standby"]
    else:
        start = lambda: run([exe, "-c"], env, expected=b"0")
        bulk = lambda: run([exe, "-c"], env, block, b"8388608")
        wait = [exe, "-c"]
    cases = {"start": start, "bulk": bulk}
    if layout:
        cases["child"] = lambda: run([exe, "-c", "bash -c ':'"], env)
        if (root / "bin/wc.exe").exists():
            cases["pipe"] = lambda: run(
                [exe, "-c", "printf abc | cat | wc -c"], env, expected=b"3"
            )
        else:
            r = sp.run(
                [exe, "-c", "wc -c"],
                check=False,
                capture_output=True,
                env=env,
                timeout=5,
            )
            assert r.returncode == 127
    out = {}
    for name, call in cases.items():
        call()
        out[name] = [call() for _ in range(samples)]
    out["ws"] = [idle(wait, env, shell) for _ in range(5)]
    return out


def packages(builds, stage, compiler):
    """Change one payload at a time. Never ship an analysis-only installer."""
    sizes = {}
    with tempfile.TemporaryDirectory(prefix="fsh-package-") as tmp:
        root = Path(tmp)
        shutil.copytree(stage, root, dirs_exist_ok=True)
        for name in ("full", "no-cli", "no-jq"):
            core = "core-omit" if name == "no-cli" else "core-full"
            tools = "tools-omit" if name == "no-jq" else "tools-full"
            shutil.copyfile(
                builds / core / "target/release/flash-sh.exe", root / "fsh.exe"
            )
            shutil.copyfile(
                builds / tools / "target/release/fsh-tools.exe", root / "fsh-tools.exe"
            )
            target = root / "cost.exe"
            sp.run(
                [
                    compiler,
                    "/V1",
                    "/INPUTCHARSET",
                    "UTF8",
                    f"/DOUT={target}",
                    root / "setup.nsi",
                ],
                check=True,
            )
            sizes[name] = target.stat().st_size
    return sizes


def measure(builds, setup, baseline):
    result = {
        "setup_bytes": setup.stat().st_size,
        "setup_sha256": hashlib.sha256(setup.read_bytes()).hexdigest(),
    }
    with tempfile.TemporaryDirectory(prefix="fsh-cost-") as tmp:
        for name, binary in [("core", "flash-sh.exe"), ("tools", "fsh-tools.exe")]:
            for variant in ["baseline", "full", "omit"]:
                label = name + "-" + variant
                source = builds / label
                info = (
                    {}
                    if variant == "baseline"
                    else json.loads((source / "build.json").read_text())
                )
                exe = (
                    baseline if variant == "baseline" else source / "target/release"
                ) / binary
                dest = Path(tmp) / label
                dest.mkdir()
                target = dest / ("fsh.exe" if name == "core" else "wc.exe")
                shutil.copyfile(exe, target)
                result[label] = dict(
                    **info, **pe(target), **profile(target, name == "core")
                )
            result[name + "-symbols"] = symbols(
                builds / (name + "-map") / "profile.map"
            )
        for label, choices in [
            ("minimal", "none"),
            ("selected", selected),
            ("all", ""),
        ]:
            root = Path(tmp) / label
            flags = "/TOOLS=" + choices if choices else ""
            sp.run(f'"{setup}" /S /PORTABLE {flags} /D={root}', check=True, timeout=60)
            try:
                n = len(list((root / "bin").glob("*.exe")))
                expected = {"minimal": 0, "selected": 11, "all": 72}[label]
                assert n == expected, (n, expected)
                assert pe(root / "fsh.exe")["sha256"] == result["core-full"]["sha256"]
                if n:
                    assert (
                        pe(root / "bin/fsh-tools.exe")["sha256"]
                        == result["tools-full"]["sha256"]
                    )
                result[label] = dict(
                    **disk(root), **profile(root / "fsh.exe", True, True)
                )
            finally:
                sp.run([root / "uninstall.exe", "/S"], check=True, timeout=60)
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("builds", type=Path)
    parser.add_argument("setup", type=Path)
    parser.add_argument("baseline", type=Path)
    parser.add_argument("report", type=Path)
    parser.add_argument("--makensis", type=Path)
    args = parser.parse_args()
    data = measure(args.builds, args.setup.resolve(), args.baseline)
    if args.makensis:
        data["package_probe"] = packages(
            args.builds, args.setup.parent.parent / "setup", args.makensis.resolve()
        )
    args.report.write_text(json.dumps(data, indent=2) + "\n", encoding="utf8")
    for k, v in data.items():
        if isinstance(v, dict):
            print(
                k,
                {
                    n: statistics.median(a) if isinstance(a, list) else a
                    for n, a in v.items()
                    if n not in ("sha256", "revision", "lock")
                },
            )
