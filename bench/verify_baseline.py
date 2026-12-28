"""Record build identity and paired non-interactive resource measurements."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import shlex
import statistics
import subprocess
import sys
import tempfile

from readme_bench import bench_cmd, bench_standby, measure_peak_memory_mb

ROOT = Path(__file__).resolve().parent.parent
WINDOWS = os.name == "nt"


def command(argv, cwd=ROOT, env=None):
    return subprocess.check_output(argv, cwd=cwd, env=env, timeout=10).decode("utf-8", "replace").strip()


def identify(exe, directory, *, flash):
    env = dict(os.environ, HOME=str(directory), LC_ALL="C", LANG="C", TZ="UTC")
    for name in ("BASH_ENV", "ENV", "FLASH_SH_APPLET", "FLASH_SH_ENCODED",
                 "FLASH_SH_EXTRA_FDS", "FLASH_SH_NO_INPROC", "FLASH_SH_SELF_SH"):
        env.pop(name, None)
    script = 'printf "%s\\n" "$BASH" "$BASH_VERSION"'
    version = command([str(exe), "--version"], directory, env).splitlines()[0]
    path, bash_version = command([str(exe), "-c", script], directory, env).splitlines()
    if flash:
        if WINDOWS and len(path) > 2 and path[0] == "/" and path[2] == "/":
            path = path[1] + ":" + path[2:]
        if "-flash" not in bash_version or not exe.samefile(path):
            raise ValueError(f"unexpected flash-sh identity: {path} {bash_version}")
    elif not (version.startswith("GNU bash, version ") and "-flash" not in bash_version):
        raise ValueError(f"expected GNU Bash: {version} {bash_version}")
    with exe.open("rb") as binary:
        digest = hashlib.sha256(binary.read()).hexdigest()
    return dict(version=version, bash_path=path, bash_version=bash_version,
                bytes=exe.stat().st_size, sha256=digest)


def check_system_path(exe, cwd):
    env = dict(os.environ, HOME=str(cwd), LC_ALL="C", LANG="C")
    root = Path(os.environ["SystemRoot"])
    env["PATH"] = os.pathsep.join(map(str, (root / "System32", root)))
    for name in ("BASH_ENV", "FLASH_SH_SELF_SH", "FLASH_SH_NO_INPROC"):
        env.pop(name, None)
    script = """set -eo pipefail
seq 1 3 | awk '{s+=$1} END{print s}'
bash -c 'echo nested-ok'"""
    for native_only in (False, True):
        if native_only:
            env["FLASH_SH_NO_INPROC"] = "1"
        result = command([str(exe), "-c", script], cwd, env)
        if result.splitlines() != ["6", "nested-ok"]:
            raise ValueError(f"unexpected system-only PATH result: {result!r}")


def benchmark(exe, cwd, warmup, runs):
    qpython = shlex.quote(Path(sys.executable).as_posix())
    workloads = {
        "command": ("-c", "echo hi", b"hi\n"),
        "login_command": ("-lc", "echo hi", b"hi\n"),
        "pipeline": ("-c", "set -o pipefail; seq 1 10000 | grep -c '0$'", b"1000\n"),
        "external": ("-c", f"""{qpython} -I -S -c 'import sys; sys.stdout.buffer.write(b"child\\n")'""", b"child\n"),
    }
    result = {}
    for name, (flag, script, expected) in workloads.items():
        argv = [str(exe), flag, script]
        result[name] = bench_cmd(argv, cwd, warmup, runs, expected=expected, samples=True)
        if WINDOWS:
            result[name]["peak_memory"] = measure_peak_memory_mb(argv, cwd, samples=True)
    result["standby"] = bench_standby(str(exe), "echo hi", cwd, warmup, runs,
                                     expected=b"hi\n", samples=True)
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("flash", type=Path)
    parser.add_argument("--ref", required=True, type=Path)
    parser.add_argument("--target", required=True, help="the Cargo target used to build the candidate")
    parser.add_argument("--installed", type=Path, help="an independently installed fsh.exe")
    parser.add_argument("--against", type=Path, help="another build; default measures the candidate twice")
    parser.add_argument("--environment-only", action="store_true")
    parser.add_argument("--runs", type=int, default=21)
    parser.add_argument("--warmup", type=int, default=3)
    parser.add_argument("--json", type=Path, required=True)
    args = parser.parse_args()
    if args.runs < 1 or args.warmup < 0:
        parser.error("runs must be positive and warmup cannot be negative")
    exe, ref = args.flash.resolve(strict=True), args.ref.resolve(strict=True)
    against = args.against.resolve(strict=True) if args.against else exe
    with tempfile.TemporaryDirectory(prefix="fsh-baseline-") as directory:
        cwd = Path(directory)
        report = dict(commit=command(["git", "rev-parse", "HEAD"]),
                      dirty=bool(command(["git", "status", "--porcelain"])),
                      os=platform.platform(), machine=platform.machine(), cpu=platform.processor(),
                      python=platform.python_version(), rustc=command(["rustc", "-Vv"]),
                      target=args.target, candidate=identify(exe, cwd, flash=True),
                      reference=identify(ref, cwd, flash=False))
        if args.installed:
            report["installed"] = identify(args.installed.resolve(strict=True), cwd, flash=True)
        if WINDOWS:
            check_system_path(exe, cwd)
            report["system_path_smoke"] = "passed with in-process execution enabled and disabled"
        if not args.environment_only:
            report["comparison"] = identify(against, cwd, flash=True)
            report["runs"], report["warmup"] = args.runs, args.warmup
            report["rounds"] = []
            for n in range(3):
                order = [("comparison", against), ("candidate", exe)]
                if n % 2:
                    order.reverse()
                round_results = {label: benchmark(binary, cwd, args.warmup, args.runs)
                                 for label, binary in order}
                round_results["change_pct"] = {
                    name: round((statistics.median(row["ms_samples"]) /
                                 statistics.median(round_results["comparison"][name]["ms_samples"]) - 1) * 100, 2)
                    for name, row in round_results["candidate"].items()
                }
                report["rounds"].append(round_results)
                print(f"Round {n + 1} change (%): {round_results['change_pct']}", flush=True)
    args.json.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print(f"Wrote {args.json}")


if __name__ == "__main__":
    main()
