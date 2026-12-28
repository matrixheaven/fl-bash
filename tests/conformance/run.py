#!/usr/bin/env python3
"""Compare flash-sh with an explicit GNU Bash executable in isolated directories."""

import argparse
from collections import Counter
import json
import os
from pathlib import Path
import re
import signal
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
WINDOWS = os.name == "nt"
PLATFORM_CASES = {
    "p3-defer-crlf-lines": ("read strips CR on Windows", "2\n2\n", "1\n1\n"),
}
# Recorded compatibility gaps. Scope each entry to the host and both full
# stdout strings, with zero status and empty stderr on both sides.
UMASK_FILE_MODES = "a 644\nd 755\nd/e 755\nr 644\nc 644\nt 644\next 644\nb 644\n"
KNOWN_CASES = {
    ("win32", "umask-subshell-applies"): (
        "an external sh does not inherit the subshell umask on Windows (C05)",
        "0077\n0077\n0022\n" + UMASK_FILE_MODES,
        "0022\n0077\n0022\n" + UMASK_FILE_MODES,
    ),
    ("win32", "umask-cp-new-and-existing"): (
        "native cp and Git Bash cp report different Windows file modes (W04)",
        "new 640\nold 640\n", "new 644\nold 644\n",
    ),
    ("linux", "p4-defer-test-t-and-p"): (
        "test -p /dev/stdin checks the inherited descriptor instead of the pipeline (C01)",
        "notty\npipe\n12\n", "notty\nnopipe\n12\n",
    ),
}
MISSING_STAT = {
    "umask-subshell-applies": ("0022\n0077\n0022\n", ("chmod", "stat")),
    "umask-cmdsubst-pipeline": ("0007\n0022\n", ("stat",)),
    "umask-cp-new-and-existing": ("", ("chmod", "chmod", "stat")),
}


def load_cases(path):
    cases, name, body = [], None, []
    for line in path.read_text(encoding="utf-8").splitlines(keepends=True):
        if line.startswith("### "):
            if name:
                cases.append((name, "".join(body).rstrip("\n")))
            name, body = line[4:].strip(), []
        else:
            body.append(line)
    if name:
        cases.append((name, "".join(body).rstrip("\n")))
    return cases


def environment(home):
    if WINDOWS:
        env = dict(os.environ)
    else:
        env = {"PATH": "/usr/local/bin:/usr/bin:/bin"}
    for key in ("BASH_ENV", "ENV", "FLASH_SH_NO_INPROC", "FLASH_SH_SELF_SH",
                "FLASH_SH_KEEP_DESCENDANTS", "FLASH_SH_APPLET", "FLASH_SH_ENCODED",
                "FLASH_SH_EXTRA_FDS"):
        env.pop(key, None)
    env.update(HOME=str(home), LC_ALL="C", LANG="C", TZ="UTC")
    return env


def run(shell, script, directory, mode, timeout):
    work = directory / "work"
    home = directory / "home"
    work.mkdir()
    home.mkdir()
    script_path = directory / "case.sh"
    argv = [str(shell), "-c", script]
    if mode == "file":
        script_path.write_text(script + "\n", encoding="utf-8", newline="\n")
        argv = [str(shell), str(script_path)]
    # Disk captures let the runner return on time even if a descendant still
    # holds one of the inherited streams open after termination.
    with tempfile.TemporaryFile() as stdout, tempfile.TemporaryFile() as stderr:
        with subprocess.Popen(argv, cwd=work, env=environment(home),
                              stdin=subprocess.DEVNULL, stdout=stdout, stderr=stderr,
                              start_new_session=not WINDOWS) as process:
            try:
                status = process.wait(timeout=timeout)
            except subprocess.TimeoutExpired:
                if WINDOWS:
                    process.kill()
                else:
                    try:
                        os.killpg(process.pid, signal.SIGKILL)
                    except ProcessLookupError:
                        pass
                process.wait()
                status = "TIMEOUT"
        stdout.seek(0)
        stderr.seek(0)
        raw = (status, stdout.read().decode("utf-8", "replace"),
               stderr.read().decode("utf-8", "replace"))
    if mode == "file":
        variants = {str(script_path), script_path.as_posix()}
        if WINDOWS and script_path.drive:
            variants.add("/" + script_path.drive[0].lower() + script_path.as_posix()[2:])
        normalized = []
        for stream in raw[1:]:
            for path in variants:
                stream = stream.replace(path, "<case.sh>")
            normalized.append(stream)
        return raw, (status, *normalized)
    return raw, raw


def classify(name, bash, flash, raw_match, platform):
    windows = platform == "win32"
    if "TIMEOUT" in (bash[0], flash[0]):
        return "timeout", "one or both shells reached the deadline"
    if bash[:2] == flash[:2]:
        return ("match", "") if raw_match else ("normalized-match", "runner script paths differ")
    known = KNOWN_CASES.get((platform, name))
    if known:
        reason, before, after = known
        if bash == (0, before, "") and flash == (0, after, ""):
            return "known-difference", reason
    if windows and bash[0] == flash[0] == 0:
        if name in PLATFORM_CASES:
            reason, before, after = PLATFORM_CASES[name]
            if (bash[1], flash[1]) == (before, after):
                return "platform-difference", reason
        if name in ("b2-md5", "sums-check"):
            marker = r"^([a-f0-9]{32}(?:[a-f0-9]{32})?) \*"
            if re.sub(marker, r"\1  ", bash[1], flags=re.M) == flash[1]:
                return "platform-difference", "Git Bash checksum output uses the binary marker"
    if name == "p4-defer-applets-consume-rest" and bash[0] == flash[0] == 0:
        bash_tail = "[jq -c .] a=1 b=[2] rc=0\n"
        flash_tail = "2\n3\n4\n[jq -c .] a=1 b=[] rc=1\n"
        if ("jq: command not found" in bash[2] and bash[1].endswith(bash_tail)
                and flash[1] == bash[1][:-len(bash_tail)] + flash_tail):
            return "missing-reference", "reference has no jq"
    if windows and name in MISSING_STAT and (bash[0], flash[0]) == (0, 127):
        out, tools = MISSING_STAT[name]
        missing = tuple(re.findall(r": (\w+): command not found$", flash[2], re.M))
        if flash[1] == out and missing == tools and len(flash[2].splitlines()) == len(tools):
            return "missing-candidate", "missing Windows tools: " + ", ".join(dict.fromkeys(tools))
    return "behavior-difference", "exit status or standard output differs"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("flash", type=Path)
    parser.add_argument("--ref", type=Path, default=Path(
        r"C:\Program Files\Git\bin\bash.exe" if WINDOWS else "/bin/bash"))
    parser.add_argument("--mode", choices=("file", "c"), default="file")
    parser.add_argument("--only")
    parser.add_argument("--json", type=Path)
    parser.add_argument("--timeout", type=float, default=20)
    parser.add_argument("--cases", type=Path, default=HERE / "cases.txt")
    parser.add_argument("--strict", action="store_true", help="fail on unexpected differences or timeouts")
    args = parser.parse_args()
    flash, ref = args.flash.resolve(), args.ref.resolve()
    if not flash.is_file() or not ref.is_file() or flash.samefile(ref):
        parser.error("candidate and reference must be different existing executables")
    if not 0 < args.timeout <= 600:
        parser.error("--timeout must be in (0,600]")
    cases = [case for case in load_cases(args.cases) if not args.only or args.only == case[0]]
    if not cases:
        parser.error("no matching cases")

    results = []
    for name, script in cases:
        raw, normalized = {}, {}
        for label, shell in (("bash", ref), ("flash", flash)):
            with tempfile.TemporaryDirectory(prefix=f"fs-{label}-") as directory:
                raw[label], normalized[label] = run(shell, script, Path(directory), args.mode, args.timeout)
        bash, candidate = normalized["bash"], normalized["flash"]
        raw_match = raw["bash"][:2] == raw["flash"][:2] and raw["bash"][0] != "TIMEOUT"
        category, reason = classify(name, bash, candidate, raw_match, sys.platform)
        ok = category in ("match", "normalized-match")
        results.append(dict(name=name, ok=ok, raw_match=raw_match, category=category,
                            reason=reason, stderr_match=bash[2] == candidate[2],
                            normalized=normalized, **raw))
        if category != "match":
            print(f"{category} {name}: {reason}")
        if category in ("timeout", "behavior-difference"):
            for label in ("bash", "flash"):
                rc, out, err = normalized[label]
                print(f"  {label} rc={rc} out={out[:300]!r} err={err[:300]!r}")
    counts = dict(sorted(Counter(result["category"] for result in results).items()))
    passed = sum(result["ok"] for result in results)
    raw_passed = sum(result["raw_match"] for result in results)
    print(f"conformance ({args.mode}): {passed}/{len(results)} matched, {raw_passed} raw")
    print(counts)
    if args.json:
        report = dict(passed=passed, raw_passed=raw_passed, total=len(results),
                      counts=counts, results=results)
        args.json.write_text(json.dumps(report, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    return int(args.strict and bool(counts.get("behavior-difference") or counts.get("timeout")))


if __name__ == "__main__":
    sys.exit(main())
