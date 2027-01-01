"""Offline Windows migration tests. Requires Python, Node, npm and Git Bash."""
import gzip
import json
import os
from pathlib import Path
import shlex
import shutil
import struct
import subprocess
import sys
import tempfile

exe = Path(sys.argv[1]).resolve(strict=True)
bash = Path(os.environ.get("GIT_BASH") or shutil.which("bash.exe")).resolve(strict=True)
system = Path(os.environ["SystemRoot"]) / "System32"
node = Path(shutil.which("node.exe")).parent
npm = Path(shutil.which("npm.cmd")).parent

def invoke(shell, cwd, env, code, mode="-c", data=b"", status=0, clean=False):
    args = [shell, "--noprofile", "--norc"]
    if mode == "file":
        (cwd / "entry.sh").write_bytes(code.encode())
        args.append("entry.sh")
    elif mode == "-c":
        args.extend(["-c", code])
    else:
        args = [shell, "--standby"]
        def field(s):
            b = str(s).encode()
            return struct.pack("<I", len(b)) + b
        data = b"FSH1" + struct.pack("<Q", 25000) + field(cwd) + field(code)
        data += struct.pack("<I", len(env)) + b"".join(field(k)+field(v) for k,v in env.items())
    r = subprocess.run(args, cwd=cwd, env=env, input=data, capture_output=True, timeout=35)
    assert r.returncode == status and (not clean or not r.stderr), (args, r)
    if mode == "standby":
        assert r.stdout.startswith(b"FSHR")
        return r.stdout[4:]
    return r.stdout

with tempfile.TemporaryDirectory(prefix="fsh 23 中文 ") as temp:
    root = Path(temp)
    local = root / "local bin"
    local.mkdir()
    shutil.copyfile(system/"hostname.exe", local/"local-only-probe.exe")
    ref = subprocess.check_output([system/"hostname.exe"])
    (root/"package.json").write_text(json.dumps({"scripts":{"probe":"local-only-probe"}}))
    (root/"test.py").write_text("import subprocess;subprocess.run(['local-only-probe'],check=True)")
    (root/"test.js").write_text("require('child_process').execFileSync('local-only-probe',{stdio:'inherit'})")
    env = {k:v for k,v in os.environ.items() if k.upper() in
           ("SYSTEMROOT","TEMP","TMP","PATHEXT","COMSPEC","APPDATA","LOCALAPPDATA","USERPROFILE","WINDIR")}
    env.update(PATH=os.pathsep.join(map(str,[os.environ["FSH_TEST_BIN"],system,Path(sys.executable).parent,node,npm])),
               HOME=temp, npm_config_offline="true", npm_config_cache=str(root/"cache"),
               npm_config_update_notifier="false")
    code = """set -e
PATH="$PWD/local bin:$PATH"
export PATH
local-only-probe
cmd.exe /d /c local-only-probe
python.exe test.py
node.exe test.js
npm.cmd --silent run probe
"""
    for sub in (False, True):
        if sub:
            env["FLASH_SH_NO_INPROC"]="1"
        for mode in ("file","-c","standby"):
            out = invoke(exe, root, env, code, mode)
            assert out.splitlines() == ref.splitlines()*5, (mode, sub, out)
            print("5 nested calls passed", mode, sub)
    tools = dict(env, PATH=str(local) + os.pathsep + env["PATH"])
    shutil.copyfile(system/"hostname.exe",local/"patch.exe")
    report = invoke(exe,root,tools,"type -a patch gzip").decode()
    assert "patch is " in report and "gzip is " in report, report
    assert invoke(exe,root,tools,"patch") == ref
    # A downstream consumer such as Select-Object -First 1 can exit early.
    reader, writer = os.pipe()
    os.close(reader)
    try:
        closed = subprocess.run([exe, "--doctor", "--json"], env=tools, cwd=root,
                                stdout=writer, stderr=subprocess.PIPE, timeout=10)
        assert closed.returncode in (0, 1, 2, 141) and b"panicked" not in closed.stderr, closed
    finally:
        os.close(writer)
    for encoding in ("utf-16-le","utf-16-be"):
        raw = ("\ufeffecho 中文\n").encode(encoding)
        (root/"sample.sh").write_bytes(raw)
        for args, data_in in [(["sample.sh"], b""), (["-s"], raw)]:
            assert subprocess.check_output([exe,*args],cwd=root,env=env,input=data_in) == "中文\n".encode()
    for child in (exe, bash, bash.parent.parent / "usr/bin/bash.exe"):
        script = 'export EXTRA="$PWD"; ' + shlex.quote(child.as_posix()) + """ --norc --noprofile -c 'printf "%s\\n" "$1" "$EXTRA" "$PWD"' _ "$PWD" """
        values = invoke(exe, root, env, script).decode().splitlines()
        assert values == ["/" + root.drive[0].lower() + root.as_posix()[2:]] * 3, (child, values)
    for prefix in ("unset HOME PWD OLDPWD; ", "env -i "):
        probe = prefix + shlex.quote(Path(sys.executable).as_posix()) + """ -c 'import os; assert not any(k in os.environ for k in ["HOME", "PWD", "OLDPWD"])' """
        assert invoke(exe, root, env, probe) == b""
    mixed = r"/c/one:/d/two;C:\three;/c/one;//server/share"
    probe = """ "$PYEXE" -c "import os;print(os.environ['PATH'])" """.replace("$PYEXE",sys.executable.replace("\\","/"))
    assert invoke(exe, root, env, "PATH='"+mixed+"'"+probe).strip() == rb"C:\one;D:\two;C:\three;C:\one;\\server\share"
    assert invoke(exe, root, env, "PATH=';/c/one::/c/one;'" + probe).strip() == rb";C:\one;;C:\one;"
    for switch in ("MSYS_NO_PATHCONV=1", "MSYS2_ARG_CONV_EXCL='*'"):
        out = invoke(exe,root,env,switch + " PATH='/c/one:/d/two'" + probe)
        assert out.strip() == b"/c/one:/d/two", out
    data = bytes(range(256))*2000
    assert gzip.decompress(invoke(exe, root, env, "gzip -c", data=data)) == data
    assert invoke(exe, root, env, "gunzip -c", data=gzip.compress(data)*2) == data*2
    print("tool search and gzip interoperability passed")
    (root/"input.py").write_text("import os;os.write(1,b'alpha beta\\r\\n')")
    # Current text mode matches Git Bash. Legacy keeps the original output CR.
    grep = "python.exe input.py | grep 'beta$'"
    assert invoke(exe, root, env, grep) == b"alpha beta\n"
    assert invoke(exe, root, dict(env, FLASH_SH_PIPE_TEXT="legacy"), grep) == b"alpha beta\r\n"
    assert invoke(bash, root, dict(env, PATH=str(bash.parent.parent/"usr/bin")+";"+env["PATH"]), grep) == b"alpha beta\n"
    for cmd in ["python.exe input.py | awk '{print length($2)}'",
                "python.exe input.py | sed 's/beta$/ok/'",
                "PATH=\"$PWD/local bin:$PATH\"; export PATH; python.exe test.py",
                "PATH=\"$PWD/local bin:$PATH\"; export PATH; node.exe test.js"]:
        reference = invoke(bash,root,dict(env,PATH=str(bash.parent.parent/"usr/bin")+";"+env["PATH"]),cmd)
        candidate = invoke(exe,root,env,cmd)
        assert candidate == reference, (cmd,candidate,reference)
    print("4 Git Bash comparisons passed")

def windows_27():
    # Each invocation starts in a private home. Only fixture paths and selected
    # environment fields enter the assertions, never the parent's full environment.
    desktop = system / "WindowsPowerShell" / "v1.0"
    pwsh = shutil.which("pwsh.exe")
    core = Path(pwsh).parent if pwsh else None
    cases = ["paths"]
    if core:
        cases.append("pwsh")
    else:
        print("SKIP real PowerShell 7 launch (pwsh.exe missing)")
    if (desktop / "powershell.exe").is_file():
        cases.append("desktop")
    else:
        print("SKIP Windows PowerShell 5.1 (powershell.exe missing)")
    base = {k: os.environ[k] for k in ("SystemRoot", "WINDIR", "TEMP", "TMP", "COMSPEC")}
    base.update(PATHEXT=".EXE;.CMD;.BAT;.PS1", LANG="C", LC_ALL="C", PYTHONUTF8="1",
                BASH_ENV="", ENV="", POWERSHELL_TELEMETRY_OPTOUT="1")
    for sub in (False, True):
        for mode in ("file", "-c", "standby"):
            for case in cases:
                with tempfile.TemporaryDirectory(prefix="fsh 27 中文 ") as d:
                    cwd = Path(d)
                    home = cwd / "home"
                    home.mkdir()
                    env = dict(base, HOME=str(home), USERPROFILE=str(home))
                    if sub:
                        env["FLASH_SH_NO_INPROC"] = "1"
                    if case == "paths":
                        env["PATH"] = os.environ["FSH_TEST_BIN"] + os.pathsep + str(Path(sys.executable).parent)
                        (cwd / "sub dir").mkdir()
                        (cwd / "sub dir" / "文件").write_bytes(b"ok")
                        (cwd / "probe.py").write_text(
                            "import json, os, sys\n"
                            "with open('seen','a') as f:\n"
                            " json.dump([os.getcwd(),sys.argv[1:]] + [os.getenv(k) for k in "
                            "('PWD','OLDPWD','HOME','TMPDIR','MY_TMP','UNSENT')], f); f.write('\\n')\n")
                        code = r"""set -e
cd 'sub dir'
export MY_TMP="$PWD" TMPDIR="$PWD"
UNSENT=hidden
python.exe -c 'import sys; assert open(sys.argv[1], encoding="utf-8").read() == "ok"' "$PWD/文件"
MY_TMP="$PWD" python.exe -c 'import os; assert open(os.path.join(os.environ["MY_TMP"], "文件")).read() == "ok"'
python.exe ../probe.py "$PWD" 'print("/c/file")'
env python.exe ../probe.py "$PWD"
printf '%s\0' "$PWD" | xargs -0 python.exe ../probe.py
find . -maxdepth 0 -exec python.exe ../probe.py "$PWD" \;
MSYS_NO_PATHCONV=1 python.exe ../probe.py "$PWD"
MSYS2_ARG_CONV_EXCL='*' python.exe ../probe.py "$PWD"
shopt -s posix_path
exec python.exe ../probe.py "$PWD"
"""
                        assert invoke(exe, cwd, env, code, mode, clean=True) == b""
                        subdir = cwd / "sub dir"
                        rows = [json.loads(line) for line in (subdir/"seen").read_text().splitlines()]
                        assert len(rows) == 7, rows
                        for n, (actual, args, *values) in enumerate(rows):
                            assert Path(actual).samefile(subdir)
                            def form(p):
                                if n in (4, 5):
                                    return "/" + p.drive[0].lower() + p.as_posix()[2:]
                                return str(p)
                            assert args == [form(subdir)] + (['print("/c/file")'] if n == 0 else []), (n, args)
                            assert values == [form(p) for p in (subdir,cwd,home,subdir,subdir)] + [None], (n,values)
                        assert {p.name for p in subdir.iterdir()} == {"seen", "文件"}
                    else:
                        env["PATH"] = os.environ["FSH_TEST_BIN"] + os.pathsep + (str(desktop) if case == "desktop" else os.pathsep.join(map(str,[core, desktop])))
                        (cwd / "测试 hello.ps1").write_text(
                            "[IO.File]::AppendAllText((Join-Path $PWD 'seen'), '1')\n"
                            "[Console]::WriteLine($PSVersionTable.PSVersion.Major)\n"
                            "if ($args.Count -ne 2 -or $args[1] -ne '中文 x') { exit 41 }\n"
                            "exit ([int]$args[0])\n", encoding="utf-8-sig")
                        status = 23 if case == "desktop" else (1, 126, 127)[("file", "-c", "standby").index(mode)]
                        out = invoke(exe, cwd, env, f"'./测试 hello.ps1' {status} '中文 x'", mode,
                                     status=status, clean=True)
                        assert out == (b"5\r\n" if case == "desktop" else b"7\r\n"), out
                        assert (cwd / "seen").read_bytes() == b"1"
                    expected = {"home", "sub dir", "probe.py"} if case == "paths" else {"home", "测试 hello.ps1", "seen"}
                    if mode == "file":
                        expected.add("entry.sh")
                    assert {p.name for p in cwd.iterdir()} == expected
            print("2.7 native paths and PowerShell single-launch checks passed", mode, sub)

windows_27()
