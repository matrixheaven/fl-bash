"""Offline Windows migration tests. Requires Python, Node, npm and Git Bash."""
import gzip
import json
import os
from pathlib import Path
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

def invoke(shell, cwd, env, code, mode="-c", data=b""):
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
    assert r.returncode == 0, (args, r)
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
    env.update(PATH=os.pathsep.join(map(str,[system,Path(sys.executable).parent,node,npm])),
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
    tools = dict(env, FLASH_SH_TOOLS=str(local))
    shutil.copyfile(system/"hostname.exe",local/"patch.exe")
    report = subprocess.check_output([exe,"--doctor","--tools"],cwd=root,env=tools).decode()
    assert "patch\texternal" in report and "gzip\tbuiltin" in report and "perl\tmissing" in report, report
    assert invoke(exe,root,tools,"patch") == ref
    # A downstream consumer such as Select-Object -First 1 can exit early.
    reader, writer = os.pipe()
    os.close(reader)
    try:
        closed = subprocess.run([exe, "--doctor", "--tools"], env=tools, cwd=root,
                                stdout=writer, stderr=subprocess.PIPE, timeout=10)
        assert closed.returncode in (0, 1, 141) and b"panicked" not in closed.stderr, closed
    finally:
        os.close(writer)
    for encoding in ("utf-16-le","utf-16-be"):
        raw = ("\ufeffecho 中文\n").encode(encoding)
        (root/"sample.sh").write_bytes(raw)
        for args, data_in in [(["sample.sh"], b""), (["-s"], raw)]:
            assert subprocess.check_output([exe,*args],cwd=root,env=env,input=data_in) == "中文\n".encode()
    mixed = r"/c/one:/d/two;C:\three;/c/one;//server/share"
    probe = """ "$PYEXE" -c "import os;print(os.environ['PATH'])" """.replace("$PYEXE",sys.executable.replace("\\","/"))
    assert invoke(exe, root, env, "PATH='"+mixed+"'"+probe).strip() == rb"C:\one;D:\two;C:\three;C:\one;\\server\share"
    for switch in ("MSYS_NO_PATHCONV=1", "MSYS2_ARG_CONV_EXCL='*'"):
        out = invoke(exe,root,env,switch + " PATH='/c/one:/d/two'" + probe)
        assert out.strip() == b"/c/one:/d/two", out
    data = bytes(range(256))*2000
    assert gzip.decompress(invoke(exe, root, env, "gzip -c", data=data)) == data
    assert invoke(exe, root, env, "gunzip -c", data=gzip.compress(data)*2) == data*2
    print("tool search and gzip interoperability passed")
    (root/"input.py").write_text("import os;os.write(1,b'alpha beta\\r\\n')")
    # grep agrees on the anchor and preserves the original CR in its output.
    grep = "python.exe input.py | grep 'beta$'"
    assert invoke(exe, root, env, grep) == b"alpha beta\r\n"
    assert invoke(bash, root, dict(env, PATH=str(bash.parent.parent/"usr/bin")+";"+env["PATH"]), grep) == b"alpha beta\n"
    for cmd in ["python.exe input.py | awk '{print length($2)}'",
                "python.exe input.py | sed 's/beta$/ok/'",
                "chmod +x test.js && echo ok",
                "PATH=\"$PWD/local bin:$PATH\"; export PATH; python.exe test.py",
                "PATH=\"$PWD/local bin:$PATH\"; export PATH; node.exe test.js"]:
        reference = invoke(bash,root,dict(env,PATH=str(bash.parent.parent/"usr/bin")+";"+env["PATH"]),cmd)
        candidate = invoke(exe,root,env,cmd)
        assert candidate == reference, (cmd,candidate,reference)
    print("5 Git Bash comparisons passed")
