#!/usr/bin/env python3
"""Windows-only tests for flash-sh: /c/ path conversion, PATHEXT (.cmd/.bat), Job Object
timeout + process-tree kill, Ctrl+C / Ctrl+Break, shebang scripts, UTF-8, big pipes.

usage: python wintest.py C:\\path\\to\\flash-sh.exe [--json out.json]
"""
import json, os, subprocess, sys, tempfile, time

FSH = os.path.abspath(sys.argv[1])
RESULTS = []


def rec(name, ok, detail=""):
    RESULTS.append({"name": name, "ok": bool(ok), "detail": str(detail)[:400]})
    print(("PASS " if ok else "FAIL ") + name + ("" if ok else "  :: " + str(detail)[:400]), flush=True)


def sh(script, timeout=60, cwd=None, args=(), extra_env=None, opts=()):
    env = dict(os.environ, HOME=TMP, USERPROFILE=TMP, TEMP=TMP, TMP=TMP)
    if extra_env:
        env.update(extra_env)
    t = time.perf_counter()
    p = subprocess.run([FSH, *opts, "-c", script, *args], capture_output=True, timeout=timeout, cwd=cwd or TMP, env=env)
    return p.returncode, p.stdout.decode("utf-8", "replace"), p.stderr.decode("utf-8", "replace"), time.perf_counter() - t


def guard(name, fn):
    try:
        fn()
    except Exception as e:  # a crash in one test must not hide the others
        rec(name, False, f"exception: {e!r}")


WORK = tempfile.TemporaryDirectory(prefix="fsh-win-")
TMP = WORK.name
TMP_POSIX = "/" + TMP[0].lower() + TMP[2:].replace("\\", "/")
PY = sys.executable


# ---------------------------------------------------------------- paths
def t_paths():
    rc, o, e, _ = sh("cd /c/Windows && pwd")
    rec("path-cd-posix-drive", rc == 0 and o.strip().lower() == "/c/windows", (rc, o, e))
    rc, o, e, _ = sh(r'cd "C:\Windows\System32" && pwd')
    rec("path-cd-native", rc == 0 and o.strip().lower() == "/c/windows/system32", (rc, o, e))
    rc, o, e, _ = sh("test -f /c/Windows/System32/drivers/etc/hosts && echo yes")
    rec("path-test-f-posix", o.strip() == "yes", (rc, o, e))
    rc, o, e, _ = sh('echo "$HOME" "$PWD"', cwd=TMP)
    parts = o.split()
    rec("path-home-pwd-posix", len(parts) == 2 and all(p.startswith("/") and "\\" not in p for p in parts) and parts[1].lower() == TMP_POSIX.lower(), (o, e))
    # argument conversion for native programs
    rc, o, e, _ = sh(f'"{PY.replace(chr(92), "/")}" -c "import sys; print(sys.argv[1]); print(sys.argv[2])" /c/Windows /tmp/fsh-x')
    lines = o.strip().splitlines()
    ok = len(lines) == 2 and lines[0].lower() == "c:\\windows" and lines[1].lower().endswith("\\fsh-x") and ":" in lines[1]
    rec("path-native-arg-conversion", ok, (rc, o, e))
    # $(pwd) output usable with native tools and back
    rc, o, e, _ = sh('cd /c/Windows; d=$(pwd); cd "$d/System32" && pwd')
    rec("path-roundtrip", o.strip().lower() == "/c/windows/system32", (rc, o, e))
    rc, o, e, _ = sh('echo hi > /tmp/fsh-wt.txt && cat /tmp/fsh-wt.txt && rm /tmp/fsh-wt.txt')
    rec("path-tmp-mapping", rc == 0 and o.strip() == "hi", (rc, o, e))
    rc, o, e, _ = sh("echo x > /dev/null; echo ok")
    rec("path-dev-null", o.strip() == "ok", (rc, o, e))


# ------------------------------------------------------------- PATHEXT
def t_pathext():
    d = os.path.join(TMP, "bin")
    os.makedirs(d, exist_ok=True)
    open(os.path.join(d, "hellocmd.cmd"), "w").write("@echo cmd-ok %1\r\n")
    open(os.path.join(d, "hellobat.bat"), "w").write("@echo bat-ok\r\n@exit /b 3\r\n")
    dp = "/" + d[0].lower() + d[2:].replace("\\", "/")
    rc, o, e, _ = sh(f'export PATH="{dp}:$PATH"; hellocmd arg1; hellobat; echo "rc=$?"; command -v hellocmd')
    lines = [l.strip() for l in o.strip().splitlines()]
    rec("pathext-cmd", len(lines) > 0 and lines[0] == "cmd-ok arg1", (rc, o, e))
    rec("pathext-bat-exitcode", "bat-ok" in lines and "rc=3" in lines, (rc, o, e))
    rec("pathext-command-v", len(lines) >= 4 and lines[3].lower().endswith("hellocmd.cmd"), (rc, o, e))
    rc, o, e, _ = sh("cmd //c echo via-cmd")
    rec("native-exe-in-path", "via-cmd" in o, (rc, o, e))


# Process-tree and isolated console-signal coverage lives in job_control.py.

# ------------------------------------------------------------ misc
def t_misc():
    s = os.path.join(TMP, "sb.sh")
    open(s, "w", newline="\n").write("#!/bin/bash\necho shebang-ok \"$1\"\n")
    rc, o, e, _ = sh("./sb.sh arg", cwd=TMP)
    rec("shebang-script", o.strip() == "shebang-ok arg", (rc, o, e))
    s2 = os.path.join(TMP, "crlf.sh")
    open(s2, "wb").write(b"x=1\r\necho \"crlf-$x\"\r\n")
    p = subprocess.run([FSH, s2], capture_output=True)
    rec("crlf-script-file", p.stdout.decode().strip() == "crlf-1", (p.returncode, p.stdout, p.stderr[:200]))
    rc, o, e, _ = sh("echo 中文 > 中文.txt; cat 中文.txt; ls 中文.txt", cwd=TMP)
    rec("utf8-names-and-content", o.splitlines() == ["中文", "中文.txt"], (rc, o, e))
    rc, o, e, _ = sh("seq 1 200000 | cat | wc -l")
    rec("big-pipe", o.strip() == "200000", (rc, o, e))
    rc, o, e, _ = sh("cmd //c echo hello | tr a-z A-Z")
    rec("native-output-pipe", o.strip() == "HELLO", (rc, o, e))
    rc, o, e, _ = sh("echo out; echo err >&2; exit 7")
    rec("streams-and-exit", o.strip() == "out" and e.strip() == "err" and rc == 7, (rc, o, e))
    rc, o, e, _ = sh("nonexistent_cmd_q")
    rec("not-found-127", rc == 127, (rc, e))
    rc, o, e, _ = sh(f'"{PY.replace(chr(92), "/")}" -c "import os; print(os.getcwd())"', cwd=TMP)
    rec("child-cwd", o.strip().lower() == TMP.lower(), (rc, o, e))
    rc, o, e, _ = sh('X=fromsh "' + PY.replace("\\", "/") + '" -c "import os; print(os.environ.get(\'X\'))"')
    rec("child-env-temp-assign", o.strip() == "fromsh", (rc, o, e))
    rc, o, e, _ = sh('git --version >/dev/null && echo git-ok')
    rec("git-from-path", o.strip() == "git-ok", (rc, o, e))


for name, fn in (("paths", t_paths), ("pathext", t_pathext), ("misc", t_misc)):
    guard(name, fn)

passed = sum(r["ok"] for r in RESULTS)
print(f"\nwindows tests: {passed}/{len(RESULTS)} passed")
if "--json" in sys.argv:
    json.dump({"passed": passed, "total": len(RESULTS), "results": RESULTS}, open(sys.argv[sys.argv.index("--json") + 1], "w", encoding="utf-8"), indent=1, ensure_ascii=False)
sys.exit(0 if passed == len(RESULTS) else 1)
