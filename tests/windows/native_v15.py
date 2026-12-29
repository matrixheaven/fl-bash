#!/usr/bin/env python3
"""Exercise v1.5 with a temporary installation and no Git/MSYS/WSL in the candidate PATH."""

import argparse
import csv
import ctypes as c
from ctypes import wintypes as w
import json
import os
from pathlib import Path
import shlex
import shutil
import subprocess
import tempfile
import time


CORE = "mkdir printf grep sort jq stat cat cp mv rm chmod install ln".split()
SYSTEM = Path(os.environ["SystemRoot"]) / "System32"


def quoted(value):
    return shlex.quote(str(value))


def invoke(exe, args, cwd, env, **kwargs):
    return subprocess.run([str(exe), *args], cwd=cwd, env=env, capture_output=True,
                          timeout=35, **kwargs)


def checked(result, status=0, out=None, err=None):
    code, stdout, stderr = result.returncode, result.stdout, result.stderr
    if code != status or out is not None and stdout != out or err is not None and err not in stderr:
        raise AssertionError((result.args, code, stdout, stderr, status, out, err))
    if status == 0 and err is None and stderr:
        raise AssertionError((result.args, stderr))
    return stdout


def ps_script(path):
    path.write_text(
        "$ErrorActionPreference = 'Stop'\n"
        "foreach ($value in $args) { [Console]::WriteLine('<' + $value + '>') }\n"
        "exit 23\n", encoding="utf-8",
    )


def windows_system(name, *args):
    return subprocess.check_output([str(SYSTEM / name), *map(str, args)],
                                   stderr=subprocess.STDOUT, timeout=15)


def acl_setup(file):
    row = windows_system("whoami.exe", "/user", "/fo", "csv", "/nh")
    sid = next(csv.reader([row.decode("ascii", "replace").strip()]))[-1]
    assert sid.startswith("S-1-"), row
    windows_system("icacls.exe", file, "/inheritance:d", "/grant:r", f"*{sid}:(F)", "*S-1-5-11:(R)")
    return windows_system("icacls.exe", file)


def lock_file(path, data_lock=False):
    k = c.WinDLL("kernel32", use_last_error=True)
    k.CreateFileW.argtypes = [w.LPCWSTR, w.DWORD, w.DWORD, w.LPVOID, w.DWORD, w.DWORD, w.HANDLE]
    k.CreateFileW.restype = w.HANDLE
    k.CloseHandle.argtypes = [w.HANDLE]
    k.LockFile.argtypes = [w.HANDLE, w.DWORD, w.DWORD, w.DWORD, w.DWORD]
    handle = k.CreateFileW(str(path), 0x80000000, 7 if data_lock else 1, None, 3, 0, None)
    if handle == c.c_void_p(-1).value:
        raise c.WinError(c.get_last_error())
    if data_lock and not k.LockFile(handle, 0, 0, 1, 0):
        error = c.WinError(c.get_last_error())
        k.CloseHandle(handle)
        raise error
    return lambda: k.CloseHandle(handle)


def probe_out(name, args):
    return (name + "\n" + "".join(a.encode().hex() + "\n" for a in args)).encode()


def run_suite(exe, root, base, probe, pwsh, unc_root):
    env = dict(base)
    cwd = root / "work root"
    cwd.mkdir()
    install_dir = root / "native bin"
    first = root / "first bin"
    second = root / "second bin"
    for directory in (install_dir, first, second):
        directory.mkdir()
    installed = install_dir / "fsh.exe"
    shutil.copyfile(exe, installed)
    for path in (first / "argprobe.exe", second / "argprobe.exe", first / "bash.exe",
                 second / "native.exe", first / "查找🪟.exe", cwd / "cp936.exe"):
        shutil.copyfile(probe, path)
    shutil.copyfile(exe, second / "fsh.exe")

    def sh(code, **overrides):
        return invoke(installed, ["-c", code], cwd, dict(env, **overrides))

    # W10 runs with an empty PATH, including child applets, xargs and find.
    tools = checked(sh("command -V " + " ".join(CORE))).decode().splitlines()
    assert len(tools) == len(CORE), tools
    for name, line in zip(CORE, tools, strict=True):
        assert line.startswith(name + " is ") and ("applet" in line or "builtin" in line), line
    checked(sh(r"""
set -e -o pipefail
mkdir -p work/results
printf 'bob\nalice\nalice\n' > work/input
grep '^a' work/input | sort -u > work/results/names
printf '%s\n' '{"people":[{"name":"alice","active":true},{"name":"bob","active":false}]}' |
  jq -c '.people[] | select(.active) | .name' > work/results/data
cat work/results/names work/results/data
stat -c '%s %h' work/results/names
find work/results -type f -exec stat -c '%n' {} \; | sort
printf '%s\n' work/results/data | xargs stat -c %s
rm -rf work
test ! -e work
"""), out=b'alice\n"alice"\n6 1\nwork/results/data\nwork/results/names\n8\n')

    # Metadata, time, hard links, checked permissions and ACL-preserving replacement.
    checked(sh("set -e; : > empty; mkdir folder; printf abc > data; ln data alias;"
               "stat -c '%n %s %F %h %%' data empty; stat -c %F folder"),
            out=b"data 3 regular file 2 %\nempty 0 regular empty file 1 %\ndirectory\n")
    mtime = int(checked(sh("stat -c %Y data")))
    assert mtime == int((cwd / "data").stat().st_mtime), mtime
    checked(sh("stat -c %s data absent empty"), 1, b"3\n0\n", b"absent")
    checked(sh("stat -c %Q data"), 1, b"", b"unsupported format")
    checked(sh("chmod 600 data"), 1, b"", b"Windows ACLs")
    checked(sh("chmod a-w data && stat -c %a alias && chmod a+w alias && stat -c %a data"),
            out=b"444\n666\n")
    checked(sh("chmod a-w folder"), 1, b"", b"regular")
    checked(sh("umask 077; (umask 027; fsh -c 'umask'); sh -c 'umask'; umask"),
            out=b"0027\n0077\n0077\n")
    checked(sh("install -d dist/sub && install data dist/sub/out && printf old > old-alias"
               " && ln old-alias dist/sub/old"), out=b"")
    target = cwd / "dist/sub/out"
    acl = acl_setup(target)
    checked(sh("printf new > new; install new dist/sub/out && install new dist/sub/old"),
            out=b"")
    assert target.read_bytes() == b"new" and (cwd / "old-alias").read_bytes() == b"old"
    assert windows_system("icacls.exe", target) == acl
    checked(sh("install -m 600 data dist/sub/out"), 1, b"", b"cannot enforce")
    checked(sh("install alias data"), 1, b"", b"same file")
    checked(sh("install missing dist/sub/out"), 1, b"", b"install:")
    release = lock_file(cwd / "data", data_lock=True)
    try:
        checked(sh("install data dist/sub/out"), 1, b"", b"install:")
    finally:
        release()
    release = lock_file(target)
    try:
        checked(sh("install data dist/sub/out"), 1, b"", b"install:")
    finally:
        release()
    assert target.read_bytes() == b"new" and windows_system("icacls.exe", target) == acl
    assert not list(target.parent.glob(".fsh-*")), list(target.parent.iterdir())

    # Pure text tools, Unicode clusters, BOM, CRLF and unterminated final lines.
    checked(sh(r"printf '你e\u0301👩‍💻a\r\nz' | rev"), out="a👩‍💻é你\r\nz".encode())
    checked(sh(r"printf '\xef\xbb\xbfa\r\nb\nc' | dos2unix | unix2dos"),
            out=b"\xef\xbb\xbfa\r\nb\r\nc")
    checked(sh(r"printf '\0' | dos2unix"), 1, b"", b"NUL")
    checked(sh(r"printf '\xff' | rev"), 1, b"", b"UTF-8")
    checked(sh("dos2unix data"), 1, b"", b"--stdout")
    checked(sh("dos2unix --stdout data"), out=b"abc")
    assert (cwd / "data").read_bytes() == b"abc"
    large = b"\xef\xbb\xbf" + b"line\r\n" * 250_000 + b"end"
    checked(invoke(installed, ["-c", "dos2unix"], cwd, env, input=large),
            out=b"\xef\xbb\xbf" + b"line\n" * 250_000 + b"end")
    assert checked(sh("hostname")).strip().decode().casefold() == \
        windows_system("hostname.exe").strip().decode().casefold()

    # Full names, cached extension order, absolute paths and all execution front ends.
    (first / "argprobe.cmd").write_bytes(b"@echo batch\r\n@exit /b 19\r\n")
    (first / "plain").write_bytes(b"#!/usr/bin/env -S fsh -e\r\nprintf 'script:<%s>\\n' \"$@\"\n")
    (first / "native-script").write_bytes(b"#!/usr/bin/env -S native 'prefix value'\n")
    (first / "missing-script").write_bytes(b"#!/usr/bin/no-v15-interpreter\n")
    paths = os.pathsep.join(map(str, (install_dir, first, second)))
    env["PATH"] = paths
    env["PATHEXT"] = ".EXE;.CMD;.BAT"
    version = checked(invoke(exe, ["--version"], cwd, env))
    assert version.startswith(b"flash-sh "), version
    for command, expected in [("fsh --version", version), ("bash.exe", b"bash\n")]:
        observed = checked(invoke(SYSTEM / "cmd.exe", ["/d", "/c", command], cwd, env))
        assert observed == expected, observed
    cmdline = f"{quoted((SYSTEM / 'cmd.exe').as_posix())} /d /c echo nested"
    checked(sh(cmdline), out=b"nested\r\n")
    if pwsh:
        query = ("(Get-Command fsh -CommandType Application | Select-Object -First 1).Source; "
                 "(Get-Command bash -CommandType Application | Select-Object -First 1).Source")
        hits = checked(invoke(pwsh, ["-NoProfile", "-NonInteractive", "-Command", query], cwd, env))
        assert list(map(Path, hits.decode().splitlines())) == [installed, first / "bash.exe"], hits
    out = checked(sh("command -v argprobe; type -a argprobe; argprobe;"
                     ":")).decode().splitlines()
    assert out[0].lower().endswith("/first bin/argprobe.exe"), out
    assert out[1].lower().endswith("/first bin/argprobe.exe"), out
    assert out[2].lower().endswith("/second bin/argprobe.exe") and out[3] == "argprobe", out
    checked(sh("argprobe; PATHEXT=.CMD; argprobe; echo $?; argprobe.exe; PATHEXT=.EXE; argprobe"),
            out=b"argprobe\nbatch\r\n19\nargprobe\nargprobe\n")
    checked(sh("argprobe; PATHEXT=.CMD; PATHEXT='.EXE;.CMD;.BAT'; "
               "hash -t argprobe 2>/dev/null || echo cold"), out=b"argprobe\ncold\n")
    checked(sh("PATHEXT=.CMD argprobe"), 19, b"batch\r\n")
    hits = checked(sh("argprobe; hash -t argprobe; PATHEXT=.CMD argprobe; hash -t argprobe; "
                      "PATHEXT='.CMD;.EXE'; argprobe; hash -t argprobe; "
                      "PATHEXT='.EXE;.CMD'; argprobe; hash -t argprobe")).decode().lower().splitlines()
    assert hits[::2] == ["argprobe", "batch", "batch", "argprobe"], hits
    assert [Path(p).suffix for p in hits[1::2]] == [".exe", ".exe", ".cmd", ".exe"], hits
    checked(sh(f"env -i PATH={quoted(first)} PATHEXT=.CMD argprobe"), 19, b"batch\r\n")
    checked(sh("env -i PATH= argprobe"), 127, b"", b"command not found")
    checked(sh("printf '\\n' | xargs argprobe; find data -exec argprobe {} \\;"),
            out=b"argprobe\nargprobe\n64617461\n")
    checked(sh("plain 'a b'; env plain '😀'; find data -exec plain {} \\;"),
            out="script:<a b>\nscript:<😀>\nscript:<data>\n".encode())
    checked(sh("native-script '--value=中'"), out=probe_out(
        "native", ["prefix value", str(first / "native-script"), "--value=中"]))
    checked(sh("missing-script"), 126, b"", b"interpreter")
    checked(sh("fsh -c 'echo fsh'; sh -c 'echo sh'; bash -c 'echo bash'; bash.exe"),
            out=b"fsh\nsh\nbash\nbash\n")
    checked(sh("FLASH_SH_SELF_SH=0 bash a; env FLASH_SH_SELF_SH=0 bash a; bash -c 'echo own'"),
            out=b"bash\n61\nbash\n61\nown\n")
    checked(sh("FLASH_SH_SELF_SH=0 sh"), 127, b"", b"command not found")
    checked(sh("FLASH_SH_SELF_SH=0 fsh -c 'echo own'"), out=b"own\n")
    checked(sh("查找🪟 a"), out=probe_out("查找🪟", ["a"]))
    values = ["", 'a"b', "tail \\", "a&b|c<d>e^f!g", "%PATH%", "中文🪟", ""]
    argline = " ".join(map(quoted, values))
    checked(sh(f"argprobe {argline}", PROBE_EXIT="31"), 31, probe_out("argprobe", values))
    checked(sh(f"env {quoted(first / 'argprobe.exe')} {argline}"),
            out=probe_out("argprobe", values))
    checked(sh(f"{quoted(first / 'argprobe.exe')} {argline}"),
            out=probe_out("argprobe", values))

    # Batch scripts see cmd tokens (%1 includes any quoting and can be distinguished from a missing token).
    batch = b"@echo token=[%1]\r\n@exit /b 19\r\n"
    for suffix in ("bat", "cmd"):
        (first / f"batch-{suffix}.{suffix}").write_bytes(batch)
        for value, token in [("", '""'), ('a"b', '"a""b"'), ("tail \\", '"tail \\\\"'),
                             ("%PATH%", '"%PATH%"'), ("!x!&|<>^", '"!x!&|<>^"')]:
            checked(sh(f"batch-{suffix} {quoted(value)}"), 19, f"token=[{token}]\r\n".encode())
        checked(sh(f"batch-{suffix}"), 19, b"token=[]\r\n")

    ps_script(first / "sample.ps1")
    checked(sh("command -v sample"), 1, b"")
    checked(sh("sample.ps1"), 126, b"", b"PowerShell 7")
    checked(sh("PATHEXT=.PS1 sample"), 126, b"", b"pwsh.exe not found")
    if pwsh:
        native_ps_path = paths + os.pathsep + str(pwsh.parent)
        checked(sh("sample.ps1 'hello world' '中文'", PATH=native_ps_path),
                23, "<hello world>\r\n<中文>\r\n".encode())
        checked(sh(f"env -i PATH={quoted(native_ps_path)} PATHEXT=.PS1 sample sample",
                   SystemRoot=base["SystemRoot"]), 23, b"<sample>\r\n")
    else:
        print("SKIP real .ps1 execution (no PowerShell 7 available to the test parent)")

    # Diagnostic only. Both copies are valid programs but the doctor never executes them.
    report = json.loads(checked(invoke(installed, ["--doctor", "--json"], cwd, env), 1))
    assert report["schema"] == 1 and report["fsh_conflict"] and not report["fsh_shadowed"], report
    assert Path(report["executable"]) == installed
    assert list(map(Path, report["path_hits"]["fsh"])) == [installed, second / "fsh.exe"]
    assert report["path_hits"]["git.exe"] == report["path_hits"]["pwsh.exe"] == [], report
    assert not any(report["terminal"].values()), report
    shadow = json.loads(checked(invoke(installed, ["--doctor=json"], cwd,
                                     dict(env, PATH=str(second) + os.pathsep + paths)), 1))
    assert shadow["fsh_shadowed"] and shadow["fsh_conflict"]
    empty = json.loads(checked(invoke(installed, ["--doctor=json"], cwd, base)))
    assert not empty["fsh_conflict"] and all(not v for v in empty["path_hits"].values())
    checked(invoke(installed, ["--doctor"], cwd, base), err=None)
    checked(invoke(installed, ["--doctor", "bad"], cwd, base), 2, err=b"Usage:")
    checked(invoke(installed, ["--doctor", "-c", "touch unwanted"], cwd, base), 2, err=b"Usage:")
    assert not (cwd / "unwanted").exists()

    # Paths and encoding, including option and path-list conversion at native launch.
    checked(sh("mkdir sub; cd sub; printf yes > drive; cat " + quoted(cwd.drive + "drive")
               + "; stat -c %s " + quoted(cwd.drive + "drive")), out=b"yes3\n")
    (cwd / "合并.txt").write_bytes(b"cp936")
    code = r"""file=$(printf '\272\317\262\242.txt'); cat "$file"; stat -c %s "$file" """
    checked(invoke(cwd / "cp936.exe", [str(installed), "-c", code], cwd, env,
                   creationflags=subprocess.CREATE_NEW_CONSOLE), out=b"cp9365\n")
    native = str(cwd / "合并🪟.txt")
    posix = f"/{cwd.drive[0].lower()}/" + (cwd / "合并🪟.txt").as_posix()[3:]
    checked(sh(f"printf abc > {quoted(posix)}; cat {quoted(native)}"), out=b"abc")
    values = ["/c/a:/d/b", "--root=/c/dir", "https://host/c/x", "/[abc]/", "/flag", "//c"]
    checked(sh("argprobe " + " ".join(map(quoted, values))),
            out=probe_out("argprobe", ["C:\\a;D:\\b", "--root=C:\\dir", *values[2:-1], "/c"]))
    checked(sh("MSYS_NO_PATHCONV=1 argprobe " + " ".join(map(quoted, values))),
            out=probe_out("argprobe", values))
    checked(sh("MSYS2_ARG_CONV_EXCL='--root=;/c/a' argprobe " + " ".join(map(quoted, values))),
            out=probe_out("argprobe", values[:2] + values[2:-1] + ["/c"]))
    checked(sh(r"winpath -p /c/foo:/d/bar; unixpath -p 'C:\foo;D:\bar'; unixpath '\\server\share\dir';"
               r"unixpath '\\?\UNC\server\share\dir'"),
            out=b"C:\\foo;D:\\bar\n/c/foo:/d/bar\n//server/share/dir\n//server/share/dir\n")
    long_name = ("0123456789" * 7 + "/") * 4 + "🪟.txt"
    long_dir = Path(long_name).parent
    try:
        checked(sh(f"mkdir -p {quoted(long_dir)}; printf z > {quoted(long_name)};"
                   f"stat -c '%s %h' {quoted(long_name)}; install data {quoted(long_name)};"
                   f"stat -c '%s %h' {quoted(long_name)}"), out=b"1 1\n3 1\n")
    finally:
        checked(sh(f"rm -rf {quoted(long_dir.parts[0])}"))
    checked(sh("printf normal > trailing; printf d > trailing.; printf ss > 'trailing ';"
               "stat -c %s trailing trailing. 'trailing '; rm trailing. 'trailing '; cat trailing"),
            out=b"6\n1\n2\nnormal")
    # mklink /J does not require enabling developer mode or granting symlink privilege.
    subprocess.run([str(SYSTEM / "cmd.exe"), "/d", "/c", "mklink", "/J", "junction", "folder"],
                   cwd=cwd, check=True, capture_output=True, timeout=15)
    try:
        checked(sh("printf j > junction/from-link; cat folder/from-link; stat -L -c %F junction"),
                out=b"jdirectory\n")
    finally:
        (cwd / "junction").rmdir()
    try:
        (cwd / "symbol").symlink_to("data")
    except OSError as exc:
        symlink_tested = False
        if exc.winerror != 1314:
            raise
        print("SKIP symbolic link (host does not grant symlink creation)")
    else:
        symlink_tested = True
        checked(sh("stat -c %F symbol; stat -L -c '%F %s' symbol"),
                out=b"symbolic link\nregular file 3\n")
    if unc_root:
        with tempfile.TemporaryDirectory(prefix="fsh-v15-", dir=unc_root) as shared:
            remote_file = Path(shared) / "test.txt"
            escaped = quoted(remote_file)
            checked(sh(f"printf unc > {escaped}; cat {escaped}; stat -c %s {escaped}"),
                    out=b"unc3\n")
    else:
        print("SKIP real UNC I/O (pass --unc-root to use an existing writable network share)")
    return {"tools": tools, "symlink_tested": symlink_tested,
            "unc_tested": unc_root is not None, "powershell_tested": pwsh is not None}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("flash", type=Path)
    parser.add_argument("--json", type=Path)
    parser.add_argument("--unc-root", type=Path)
    parser.add_argument("--pwsh", type=Path)
    args = parser.parse_args()
    if os.name != "nt":
        parser.error("Windows only")
    exe = args.flash.resolve(strict=True)
    pwsh = args.pwsh or shutil.which("pwsh.exe")
    pwsh = Path(pwsh).resolve(strict=True) if pwsh else None
    base = {k: os.environ[k] for k in ("SystemRoot", "WINDIR", "TEMP", "TMP", "COMSPEC") if k in os.environ}
    base.update(PATH="", PATHEXT=".EXE;.CMD;.BAT", FLASH_SH_JQ="builtin", TERM="dumb")
    results = []
    with tempfile.TemporaryDirectory(prefix="fsh-v15-") as directory:
        root = Path(directory)
        probe = root / "argprobe.exe"
        subprocess.run(["rustc", "--edition", "2021", str(Path(__file__).with_name("argv_v15.rs")),
                        "-o", str(probe)], check=True, timeout=90)
        for mode in ("in-process", "subprocess"):
            folder = root / mode
            folder.mkdir()
            env = dict(base, HOME=str(folder), USERPROFILE=str(folder))
            if mode == "subprocess":
                env["FLASH_SH_NO_INPROC"] = "1"
            start = time.perf_counter()
            coverage = run_suite(exe, folder, env, probe, pwsh, args.unc_root)
            results.append({"mode": mode, "seconds": time.perf_counter() - start, **coverage})
            print(f"PASS {mode} ({len(coverage['tools'])} verified tool sources)")
    if args.json:
        args.json.write_text(json.dumps(results, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
