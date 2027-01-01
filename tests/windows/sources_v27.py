"""S216 / S222. Compare three local sources. Pass trusted, intact installations."""

import argparse
import json
import os
import shlex
import struct
import subprocess as sp
import sys
import tempfile
from pathlib import Path

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("flash", type=Path)
parser.add_argument("--git-bin", type=Path, required=True)
parser.add_argument("--jq", type=Path, required=True)
opt = parser.parse_args()
exe = opt.flash.resolve(strict=True)
tools = Path(os.environ["FSH_TEST_BIN"]).resolve(strict=True)
git = opt.git_bin.resolve(strict=True)
jq = opt.jq.resolve(strict=True)


def quoted(p):
    return shlex.quote(p.as_posix())


def field(s):
    raw = str(s).encode()
    return struct.pack("<I", len(raw)) + raw


def invoke(root, mode, sub, code, path, status=0):
    env = {
        k: v
        for k, v in os.environ.items()
        if k.upper() in ("SYSTEMROOT", "TEMP", "TMP", "PATHEXT", "COMSPEC", "WINDIR")
    }
    env.update(
        PATH=path, HOME=str(root), USERPROFILE=str(root), LC_ALL="C.UTF-8", TZ="UTC"
    )
    if sub:
        env["FLASH_SH_NO_INPROC"] = "1"
    args = [exe, "--noprofile", "--norc"]
    data = b""
    entry = root / "entry.sh"
    if mode == "file":
        entry.write_bytes(code.encode())
        args.append(entry)
    elif mode == "-c":
        args.extend(["-c", code])
    else:
        args = [exe, "--standby"]
        data = (
            b"FSH1"
            + struct.pack("<Q", 20000)
            + field(root)
            + field(code)
            + struct.pack("<I", len(env))
        )
        data += b"".join(field(k) + field(v) for k, v in env.items())
    p = sp.run(
        args,
        check=False,
        input=data,
        cwd=root,
        env=env,
        capture_output=True,
        timeout=25,
    )
    entry.unlink(missing_ok=True)
    assert p.returncode == status, (mode, sub, p)
    if mode == "standby":
        assert p.stdout.startswith(b"FSHR")
        p.stdout = p.stdout[4:]
    if status == 0:
        assert not p.stderr, p
    return p


def check(root, mode, sub):
    def run(code, path=str(tools), status=0):
        return invoke(root, mode, sub, code, path, status)

    assert run("printf ok", "").stdout == b"ok"
    assert b"not found" in run("gzip -c", "", 127).stderr
    raw = bytes(range(256)) * 64 + b"\r\n\0"
    originals = {
        "中文 file.bin": raw,
        "data.csv": b'a,"b,c"\r\nd,e\r\n',
        "util.jq": b"def twice: . * 2;\n",
    }
    for name, data in originals.items():
        (root / name).write_bytes(data)
    # Command resolution must follow expansion, including a PATH change.
    switch = "cat ${ PATH=" + quoted(git) + "; printf . >> switch; } <(printf abc)"
    assert run(switch).stdout == b"abc"
    assert (root / "switch").read_bytes() == b"."
    (root / "switch").unlink()
    g = quoted(git / "gzip.exe")
    ga = quoted(git / "gawk.exe")
    native = sp.run(
        [jq, "-bn", "-L", ".", 'include "util"; 21 | twice'],
        cwd=root,
        check=False,
        capture_output=True,
        timeout=5,
    )
    via_shell = run(
        f"""{quoted(jq)} -bn -L . 'include "util"; 21 | twice'""",
        status=native.returncode,
    )
    assert (native.stdout, native.stderr) == (via_shell.stdout, via_shell.stderr)
    assert native.stdout == b"42\n" or (
        native.returncode == 3 and b"module not found" in native.stderr
    )
    module_dir = quoted(lib)
    script = f"""set -e
gzip -nc '中文 file.bin' > local.gz
{g} -dc local.gz > from-local
{g} -nc '中文 file.bin' > git.gz
gzip -dc git.gz > from-git
awk --csv '{{print NF, $2}}' data.csv > local.csv
{ga} --csv '{{print NF, $2}}' data.csv > git.csv
{quoted(jq)} -bn -L {module_dir} 'include "util"; 21 | twice' > module
"""
    assert not run(script).stdout
    assert (root / "from-local").read_bytes() == (root / "from-git").read_bytes() == raw
    assert (
        (root / "local.csv").read_bytes()
        == (root / "git.csv").read_bytes()
        == b"2 b,c\n2 e\n"
    )
    assert (root / "module").read_bytes() == b"42\n"
    rejected = run("""jq -n 'include "util"; 21 | twice'""", status=3)
    assert not rejected.stdout and b"modules require external jq" in rejected.stderr
    # Change just jq for one invocation. Other package tools stay first.
    assert (
        run(
            f"""jq -bn -L {module_dir} 'include "util"; 21 | twice'""",
            f"{jq.parent};{tools}",
        ).stdout
        == b"42\n"
    )
    assert (
        run("""awk --csv '{print NF, $2}' data.csv""", f"{git};{tools}").stdout
        == b"2 b,c\n2 e\n"
    )
    own = root / "自用 bin"
    own.mkdir()
    user = own / "gzip.cmd"
    user.write_bytes(b"@echo off\r\necho first>>calls\r\n")
    assert run("gzip", f"{own};{tools}").stdout == b""
    user.write_bytes(b"@echo off\r\necho second>>calls\r\n")
    assert run("gzip", f"{own};{tools}").stdout == b""
    moved = own.rename(root / "moved")
    assert run("gzip -dc local.gz", f"{own};{tools}").stdout == raw
    assert run("gzip", f"{moved};{tools}").stdout == b""
    (moved / "gzip.cmd").unlink()
    assert run("gzip -dc git.gz", f"{moved};{tools}").stdout == raw
    assert (root / "calls").read_bytes().splitlines() == [
        b"first",
        b"second",
        b"second",
    ]
    code = """import json,os,sys;print(json.dumps([os.getcwd(),sys.argv[1:]]))"""
    out = run(
        f"""{quoted(Path(sys.executable))} -c {shlex.quote(code)} '中文 file.bin' '-S' '.gz'"""
    )
    cwd, args = json.loads(out.stdout)
    assert Path(cwd).samefile(root) and args == ["中文 file.bin", "-S", ".gz"]
    for name, data in originals.items():
        assert (root / name).read_bytes() == data
    tree = {p.name: p.read_bytes() if p.is_file() else None for p in root.rglob("*")}
    assert tree.keys() == originals.keys() | {
        "local.gz",
        "git.gz",
        "from-local",
        "from-git",
        "local.csv",
        "git.csv",
        "module",
        "calls",
        "moved",
    }, tree.keys()
    return tree, rejected.stderr


for p in (git / "gzip.exe", git / "gawk.exe", jq):
    print(p.name, sp.check_output([p, "--version"], timeout=5).decode().splitlines()[0])
with tempfile.TemporaryDirectory(prefix="fsh-lib-") as directory:
    lib = Path(directory)
    (lib / "util.jq").write_bytes(b"def twice: . * 2;\n")
    baseline = None
    for mode in ["file", "-c", "standby"]:
        for sub in (False, True):
            with tempfile.TemporaryDirectory(prefix="fsh 工程 中文 ") as tmp:
                actual = check(Path(tmp), mode, sub)
                if baseline is None:
                    baseline = actual
                assert actual == baseline, (mode, sub)
                print(
                    mode,
                    sub,
                    "local/PortableGit/native, switch, argv, files and status OK",
                )
