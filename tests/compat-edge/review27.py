"""Local Windows review. Inputs come from fixtures, never from the review CSV."""

import csv
import hashlib
import json
import os
import re
import shutil
import subprocess as sp
import sys
import tempfile
import time
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from option_effects import DIFF, ROOT, SNAPSHOT, cases, env_for, observe

DOC = ROOT / "docs/compat"
BASH = Path(shutil.which("bash")).resolve()
GIT = BASH.parent.parent
EXE = Path(sys.argv[1]).resolve(strict=True)
ENV = GIT / "ucrt64/bin/envsubst.exe"
OLD = json.loads(DIFF.read_text("utf8"))
PINS = json.loads((DOC / "applet-v2.6-refs.json").read_text("utf8"))
REPORT = ROOT / "target/review27"
REPORT.mkdir(exist_ok=True)


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def save(name, obj):
    (REPORT / name).write_text(
        json.dumps(obj, ensure_ascii=False, sort_keys=True, indent=2) + "\n", "utf8"
    )


def matrix():
    assert digest(BASH) == PINS["runtime"]
    for name in {key.split()[0] for key in OLD if OLD[key] != "host"}:
        pin = PINS["tools"][name]
        if pin["path"].startswith("$GIT/"):
            assert digest(GIT / pin["path"][5:]) == pin["sha256"], name
    assert digest(ROOT / "target/s56-jq-ref/jq.exe") == PINS["tools"]["jq"]["sha256"]
    old = json.loads(SNAPSHOT.read_text("utf8"))
    suite = cases()
    assert old.keys() == suite.keys() == OLD.keys()

    def run(item):
        key, (command, data) = item
        actual = observe(EXE, item)
        ref = None if OLD[key] == "host" else observe(EXE, item, BASH)
        fields = (
            "host"
            if ref is None
            else ",".join(
                k for k, a, b in zip(["rc", "stdout", "stderr", "files"], actual, ref) if a != b
            )
            or "match"
        )
        record = {"command": command, "stdin": data.hex(), "fsh": actual, "ref": ref, "fields": fields}
        if key.startswith(("egrep ", "fgrep ")):
            flag = "-E" if key.startswith("egrep") else "-F"
            explicit = (key, ("grep " + flag + " " + command.split(" ", 1)[1], data))
            record["grep"] = observe(EXE, explicit, BASH)
            record["builtin_grep"] = observe(EXE, explicit)
            assert record["grep"] == record["builtin_grep"] == actual
            assert ref[2].split("\n", 1)[1] == actual[2] and "obsolescent" in ref[2].splitlines()[0]
        if key in ("ls -h", "ls -l", "ls --human-readable"):
            ref[1] = re.sub(r"^(\S+ +\d+ +)\S+ +\S+", r"\1$OWNER $GROUP", ref[1])
        return key, record

    with ThreadPoolExecutor(max_workers=5) as pool:
        result = dict(pool.map(run, suite.items()))
    save("all.json", result)
    print(Counter(x["fields"] for x in result.values()))
    reviewed = json.loads((DOC / "option-evidence-v2.7.json").read_text("utf8"))["records"]
    assert set(reviewed) == {k for k, v in OLD.items() if v != "match"}
    for k, v in result.items():
        if k in reviewed:
            assert v == reviewed[k], (k, v, reviewed[k])
        else:
            assert v["fields"] == "match" and v["fsh"] == old[k], (k, v)
    print("543 retained matches and 164 reviewed records checked")


def execute(p, script, data=b"", ref=False, **extra):
    env = env_for(p, str(GIT / "usr/bin") if ref else "")
    env.update(extra)
    r = sp.run(
        [BASH if ref else EXE, "--noprofile", "--norc", "-c", script],
        cwd=p,
        check=False,
        env=env,
        capture_output=True,
        input=data,
        timeout=8,
    )
    return r.returncode, r.stdout, r.stderr


def branches(p):
    result = {}
    for key in ["cp --interactive", "ln -i", "mv -i", "mv --interactive"]:
        cmd = key + " a b"
        for ref in [False, True]:
            for data in [b"y\n", b"n\n", b""]:
                yes = data.startswith(b"y")
                status = int(not ref and not yes)
                for kind, code, rc, output in [
                    ("plain", cmd, status, b""),
                    ("set -e", "set -e; " + cmd + "; echo ok", status, b"" if status else b"ok\n"),
                    (
                        "if",
                        "if " + cmd + "; then echo ok; else echo no; fi",
                        0,
                        b"no\n" if status else b"ok\n",
                    ),
                    ("&&", cmd + " && echo ok", status, b"" if status else b"ok\n"),
                ]:
                    a, b = p / "a", p / "b"
                    for f in [a, b]:
                        f.unlink(missing_ok=True)
                    a.write_bytes(b"A")
                    b.write_bytes(b"B")
                    ids = [a.stat().st_ino, b.stat().st_ino]
                    r, out, err = execute(p, code, data, ref)
                    assert (r, out, err.count(b"?")) == (rc, output, 1), (
                        key,
                        ref,
                        data,
                        kind,
                        r,
                        out,
                        err,
                    )
                    assert b.read_bytes() == (b"A" if yes else b"B")
                    if not yes:
                        assert a.read_bytes() == b"A" and [a.stat().st_ino, b.stat().st_ino] == ids
                    elif key.startswith("ln"):
                        assert a.samefile(b)
                    elif key.startswith("mv"):
                        assert not a.exists()
                    assert not (p / "b~").exists()
                    result[f"{key}/{int(ref)}/{data.strip().decode() or 'EOF'}/{kind}"] = [
                        r,
                        out.decode(),
                        err.decode(),
                        b.read_text(),
                    ]
    for answer in [b"n\n", b""]:
        assert execute(p, "cp -ib a b", answer)[0] == 1 and not (p / "b~").exists()
    return result


def controls(p):
    import gzip

    rows = list(csv.DictReader((DOC / "applet-v2.6-options.csv").open(encoding="utf8")))
    assert len(rows) == 933
    result = {}
    (p / "a").write_bytes(b"abc\r\n")
    (p / "z.gz").write_bytes(gzip.compress(b"abc", mtime=0))
    cases = {
        "awk": "@ '{print $1}' a",
        "gawk": "@ '{print $1}' a",
        "cygpath": "@ -m /c/foo",
        "winpath": "@ /c/foo",
        "unixpath": r"@ 'C:\foo'",
        "timeout": "@ 2 echo ok",
        "tee": "@ dest",
        "mkdir": "@ 700 dest",
        "gunzip": "@ -c z.gz",
        "cp": "@ a dest",
        "install": "@ 700 a dest",
        "egrep": "@ abc a",
        "fgrep": "@ abc a",
        "ls": "@ a",
        "du": "@ a",
        "stat": "-c @ a",
        "dos2unix": "@ a dest",
        "unix2dos": "@ a dest",
    }

    def tree():
        return {x.name: ("dir" if x.is_dir() else x.read_bytes().hex()) for x in p.iterdir()}

    groups = {
        "recognized": [
            ("awk gawk", "--posix --traditional"),
            ("cygpath winpath unixpath", "-l"),
            ("gunzip", "--rsyncable"),
            ("mkdir", "-m --mode"),
            ("tee", "-i --ignore-interrupts"),
            ("timeout", "--foreground"),
        ],
        "unsupported": [
            ("cp", "--reflink --reflink=always"),
            ("dos2unix unix2dos", "-n"),
            ("du", "--time"),
            ("egrep", "-F --fixed-strings -G -P"),
            ("fgrep", "-E --extended-regexp -G -P"),
            ("install", "--mode -m"),
            ("jq", "--stream include import module"),
            ("ls", "--color --color=always -i"),
            ("stat", "%g %u"),
        ],
    }
    fixed = [
        (status, name, flag)
        for status, pairs in groups.items()
        for names, flags in pairs
        for name in names.split()
        for flag in flags.split()
    ]
    assert set(fixed) == {
        (r["status"], r["entry"], r["spelling"]) for r in rows if r["status"] in groups
    }
    for status, name, flag in fixed:
        template = cases.get(name)
        if name == "jq":
            template = {
                "--stream": "@ .",
                "include": """'@ "test"; .'""",
                "import": """'@ "test" as t; .'""",
                "module": """'@ {}; .'""",
            }[flag]
        before = tree()

        def probe(arg, name=name, before=before):
            code = name + " " + arg
            rc, out, err = execute(p, code, b"{}\n")
            state = tree()
            if (p / "dest").is_dir():
                (p / "dest").rmdir()
            else:
                (p / "dest").unlink(missing_ok=True)
            assert tree() == before, (code, state)
            return [rc, out.hex(), err.decode(), state.get("dest")]

        k = name + " " + flag
        on = probe(template.replace("@", flag))
        if status == "recognized":
            off = probe(template.replace("@ 700" if name == "mkdir" else "@", ""))
            assert on == off and on[0] == 0, (k, on, off)
        else:
            assert on[0] and on[2] and on[3] is None, (k, on)
            off = None
        result[k] = [on, off]
    assert len(result) == 37
    return result


def files(p):
    import stat

    a, b = p / "a", p / "b"
    a.write_bytes(b"src")
    b.write_bytes(b"dst")
    times = (1500000000123456700, 1600000000123456700)
    os.utime(a, ns=times)

    def stamps(f):
        s = f.stat()
        return s.st_atime_ns, s.st_mtime_ns

    assert execute(p, "touch --reference a b") == (0, b"", b"")
    assert stamps(a) == stamps(b) == times
    assert execute(p, "touch --reference missing absent")[0] and not (p / "absent").exists()
    for flag in ["-p", "-a", "--preserve=timestamps", "--reflink=never", "--reflink=auto", "-f", "-b"]:
        os.utime(a, ns=times)
        assert execute(p, "cp " + flag + " a b")[0] == 0
        if flag in ("-p", "-a", "--preserve=timestamps"):
            assert stamps(b) == times
        else:
            assert stamps(b)[1] > times[1]
        assert (
            stamps(a)[1] == times[1] and a.read_bytes() == b.read_bytes() == b"src" and not a.samefile(b)
        )
    b.write_bytes(b"keep")
    for flag in ["--reflink", "--reflink=always"]:
        assert execute(p, "cp " + flag + " a b")[0] and b.read_bytes() == b"keep"
    os.link(a, p / "alias")
    assert execute(p, "cp a alias")[0] and a.read_bytes() == b"src"
    (p / "out").mkdir()
    assert execute(p, "cp -d a alias out")[0] == 0
    assert (p / "out/a").samefile(p / "out/alias") and not a.samefile(p / "out/a")
    assert execute(p, "cp -b a b")[0] == 0 and (p / "b~").read_bytes() == b"keep"
    assert execute(p, "cp -b missing b")[0] and (p / "b~").read_bytes() == b"keep"
    b.write_bytes(b"keep")
    b.chmod(stat.S_IREAD)
    try:
        assert execute(p, "cp a b")[0] and b.read_bytes() == b"keep"
    finally:
        b.chmod(stat.S_IWRITE)
    (p / "nested/sub").mkdir(parents=True)
    (p / "nested/sub/item").write_text("source")
    (p / "to/nested").mkdir(parents=True)
    (p / "to/nested/sub").write_text("block")
    assert execute(p, "cp -R nested to")[0] and (p / "to/nested/sub").read_text() == "block"
    junction = p / "nested/sub/cycle"
    sp.run(
        [os.environ["COMSPEC"], "/d", "/c", "mklink", "/J", junction, p / "nested"],
        check=True,
        capture_output=True,
    )
    try:
        rc, _, err = execute(p, "cp -RL nested copied")
        assert rc and b"cyclic" in err, (rc, err)
    finally:
        junction.rmdir()
    for key in ["mkdir -m", "mkdir --mode"]:
        assert execute(p, key + " bad denied")[0] and not (p / "denied").exists()
    for key, expected in [("dos2unix", b"x\ny\n"), ("unix2dos", b"x\r\ny\r\n")]:
        data = b"x\r\ny\n"
        a.write_bytes(data)
        assert execute(p, key + " --stdout a") == (0, expected, b"")
        assert execute(p, key + " --stdout missing")[0] and a.read_bytes() == data
    return {
        "reference_ns": times,
        "copy": "preserved vs new",
        "negative": "same file, readonly, nested conflict, junction cycle",
    }


def probes(names):
    for name in names:
        with tempfile.TemporaryDirectory() as td:
            result = globals()[name](Path(td))
            save(name + ".json", result)
            print("PASS", name, flush=True)


def diagnostics(p):
    a = p / "a"
    a.write_bytes(b"abc\n")
    result = {}
    for key in ["egrep", "fgrep"]:
        for flags, pattern, file, expected in [
            ("-q", "abc", "a", 0),
            ("-s", "xyz", "a", 1),
            ("-q", "abc", "absent", 2),
            ("-s", "abc", "absent", 2),
            ("", "abc", "absent", 2),
        ]:
            script = f"{key} {flags} {pattern} {file}"
            rc, out, err = execute(p, script)
            assert rc == expected and not out and bool(err) == (file == "absent" and flags != "-s"), (
                script,
                rc,
                out,
                err,
            )
            result[script] = [rc, err.decode()]
    for name in ["md5sum", "sha256sum"]:
        (p / "list").write_bytes(hashlib.new(name[:-3], b"bad").hexdigest().encode() + b"  a\n")
        for flag in ["--quiet", "--status", "-w"]:
            rc, out, err = execute(p, name + " -c " + flag + " list")
            assert rc == 1 and (not out and not err if flag == "--status" else b"FAILED" in out and err)
            result[name + " " + flag] = [rc, out.decode(), err.decode()]
    for flag in ["-q", "--quiet"]:
        assert execute(p, "mktemp " + flag + " -p a name.XXXXXX") == (1, b"", b"")
        assert execute(p, "mktemp " + flag + " -p missing name.XXXXXX") == (1, b"", b"")
    assert execute(p, "sort -C", b"x\na\n") == (1, b"", b"")
    assert execute(p, "sort -c", b"a\nx\n") == (0, b"", b"")
    assert execute(p, "ln -T a hard")[0] == 0 and a.samefile(p / "hard")
    for name in ("gzip", "gunzip"):
        rc, out, err = execute(p, name + " -v missing")
        assert rc and not out and b"missing" in err
    return result


def measurements(p):
    import ctypes as c
    import stat
    import zlib

    result = {}
    for loc in ["C", "C.UTF-8"]:
        for data in ["a b 中文\nxyz".encode(), b"x \xff y", b"x\x00z\n", b""]:
            for flag in ["-w", "--words"]:
                values = []
                for ref in [False, True]:
                    rc, out, err = execute(p, "wc " + flag, data, ref, LC_ALL=loc)
                    assert rc == 0 and not err
                    values.append(int(out))
                assert values[0] == len(data.split()), (loc, data, values)
                if loc == "C.UTF-8" and b"\xff" not in data:
                    assert values[0] == values[1]
                result[loc + flag + data.hex()] = values
    assert execute(p, "wc --files0-from=missing")[0]
    a = p / "a"
    a.write_bytes(b"abc\nxyz\n")
    os.link(a, p / "link")
    assert execute(p, "du -bc a link")[1].splitlines()[-1] == b"8\ttotal"
    assert execute(p, "du -blc a link")[1].splitlines()[-1] == b"16\ttotal"
    assert execute(p, "du -bs .")[1] == b"8\t.\n"
    # Windows sparse control on a private file, no volume changes.
    import msvcrt

    with (p / "sparse").open("wb") as f:
        returned = c.c_ulong()
        ok = c.windll.kernel32.DeviceIoControl(
            c.c_void_p(msvcrt.get_osfhandle(f.fileno())),
            0x900C4,
            None,
            0,
            None,
            0,
            c.byref(returned),
            None,
        )
        assert ok
        f.seek(8 * 1024**2)
        f.write(b"z")
    for name in ["sparse", "a"]:
        import struct

        with (p / name).open("rb") as f:
            buf = c.create_string_buffer(24)
            assert c.windll.kernel32.GetFileInformationByHandleEx(
                c.c_void_p(msvcrt.get_osfhandle(f.fileno())), 1, buf, 24
            )
            size, logical = struct.unpack_from("<qq", buf)
        values = [
            int(execute(p, "du " + flag + " " + name)[1].split()[0]) for flag in ["-B1", "-b", "-k"]
        ]
        assert values == [size, logical, (size + 1023) // 1024], (name, size, logical, values)
        result["du " + name] = values
    for mode in [stat.S_IREAD, stat.S_IWRITE]:
        a.chmod(mode)
        values = [
            execute(p, code)[1].decode()
            for code in ["stat -c %a a", "ls -l a", "test -w a; echo $?", "test -x a; echo $?"]
        ]
        result["mode " + str(mode)] = values
        assert values[2:] == (["1\n", "1\n"] if mode == stat.S_IREAD else ["0\n", "1\n"])
        assert values[1].split()[0] == ("-r--r--r--" if mode == stat.S_IREAD else "-rw-rw-rw-")
        assert int(values[0], 8) == (0o444 if mode == stat.S_IREAD else 0o666)
        assert values[1].split()[1] == "2" and values[1].split()[4] == "8", values
    (p / "b").write_bytes(b"abc\nzzz\n")
    for flag in ["-c", "-C 0"]:
        rc, out, err = execute(p, "diff " + flag + " a b")
        assert rc == 1 and not err
        # Apply this single context hunk independently, checking range and old lines.
        lines = out.splitlines(keepends=True)
        i = next(i for i, l in enumerate(lines[4:], 4) if l.startswith(b"--- "))
        old, new = lines[4:i], lines[i + 1 :]
        src = a.read_bytes().splitlines(keepends=True)
        for header, body in [(lines[3], old), (lines[i], new)]:
            bounds = list(map(int, re.findall(rb"\d+", header)))
            assert bounds[-1] - bounds[0] + 1 == len(body)
        start = int(lines[3].split()[1].split(b",")[0]) - 1
        assert src[start : start + len(old)] == [l[2:] for l in old]
        src[start : start + len(old)] = [l[2:] for l in new]
        assert b"".join(src) == (p / "b").read_bytes()
        assert execute(p, "diff " + flag + " a a") == (0, b"", b"")
    raw = b"abacadaba" * 4096
    (p / "big").write_bytes(raw)
    os.utime(p / "big", (1600000010,) * 2)
    for flag in ["--fast", "-2", "-3"]:
        lengths = []
        for ref in [False, True]:
            rc, buf, err = execute(p, "gzip " + flag + " -c big", ref=ref)
            assert not rc and not err and buf[:4] == b"\x1f\x8b\x08\x08"
            assert int.from_bytes(buf[4:8], "little") == 1600000010 and buf[10:14] == b"big\0"
            assert struct.unpack("<II", buf[-8:]) == (zlib.crc32(raw), len(raw))
            assert execute(p, "gzip -dc", buf, not ref) == (0, raw, b"")
            assert execute(p, "gzip -dc", buf[:-1], not ref)[0]
            lengths.append(len(buf))
        result["gzip " + flag] = lengths
    import tomllib

    version = tomllib.loads((ROOT / "Cargo.toml").read_text("utf8"))["package"]["version"].encode()
    for name in ["awk", "gawk", "gzip", "gunzip", "sleep", "nproc", "whoami"]:
        r, out, err = execute(p, name + " --version")
        assert not r and not err and (b"flash-sh" in out or b"fsh" in out) and version in out, (
            name,
            out,
        )
        result[name] = out.decode()
    return result


def host(p):
    import ctypes as c

    a = p / "a"
    a.write_bytes(b"sample")
    result = {}
    kernel = c.windll.kernel32
    system = c.create_string_buffer(64)
    kernel.GetNativeSystemInfo(system)
    arch = {9: "x86_64", 12: "aarch64"}[system.raw[0]]
    fields = ["Windows_NT", "FSH-SAMPLE", "10.0", "Windows", arch, "Msys"]
    for k in OLD:
        if k.startswith("uname "):
            f = k.split()[1]
            idx = {
                "-s": 0,
                "--kernel-name": 0,
                "-n": 1,
                "--nodename": 1,
                "-r": 2,
                "--kernel-release": 2,
                "-v": 3,
                "-m": 4,
                "--machine": 4,
            }
            expected = " ".join(fields) if f in ("--all", "-a") else fields[idx[f]]
            assert execute(p, k, COMPUTERNAME=fields[1]) == (0, (expected + "\n").encode(), b"")
            result[k] = expected
    assert execute(p, "uname --invalid")[0]
    birth = a.stat().st_birthtime_ns
    sec, ns = divmod(birth, 10**9)
    for flag, expected in [
        ("%W", str(sec)),
        ("%w", time.strftime("%Y-%m-%d %H:%M:%S", time.gmtime(sec)) + f".{ns:09d} +0000"),
    ]:
        cmd = "stat -c " + flag + " a"
        for ref in [True, False]:
            assert execute(p, cmd, ref=ref) == (0, (expected + "\n").encode(), b"")
        assert execute(p, "stat -c " + flag + " absent")[0]
        result[flag] = "birth time agrees at 100ns resolution"
    for flag in ["-s", "--symbolic", "-r", "--relative"]:
        cmd = "ln " + ("-s " if flag in ("-r", "--relative") else "") + flag + " a sym"
        rc, _out, err = execute(p, cmd)
        sym = p / "sym"
        if rc:
            assert not os.path.lexists(sym) and b"failed to create link" in err
            try:
                sym.symlink_to(a)
            except OSError as e:
                assert e.winerror == 1314
                result["ln " + flag] = "1314"
            else:
                raise AssertionError(err)
        else:
            assert sym.is_symlink() and sym.samefile(a) and not os.path.isabs(os.readlink(sym))
            assert execute(p, "cp -d sym sym-copy")[0] == 0
            copy = p / "sym-copy"
            assert copy.is_symlink() and os.readlink(copy) == os.readlink(sym)
            copy.unlink()
            sym.unlink()
            result["ln " + flag] = "created"
    env = dict(env_for(p, ""), ONE="a", TWO="b")
    assert digest(ENV) == "9de1e739c472a8394a60a813c5bdbaaa026c8860d94fa14e459cf038924f2084"
    for flag in ["-v", "--variables", ""]:
        for fmt in [r"$ONE $ONE \$TWO $9 $_x", "$ONE", ""]:
            args = ([flag] if flag else []) + [fmt]
            data = b"$ONE $TWO\n"
            actual = sp.run(
                [EXE, "envsubst", *args],
                check=False,
                timeout=5,
                env=dict(env, FLASH_SH_APPLET="1"),
                cwd=p,
                input=data,
                capture_output=True,
            )
            ref = sp.run(
                [ENV, *args], check=False, timeout=5, env=env, cwd=p, input=data, capture_output=True
            )
            assert (
                actual.returncode == ref.returncode == 0
                and actual.stdout == (ref.stdout if flag else ref.stdout.replace(b"\r\n", b"\n"))
                and not actual.stderr + ref.stderr
            ), (actual, ref)
            result["envsubst " + flag + " " + fmt] = [actual.stdout.decode(), ref.stdout.decode()]
        if flag:
            assert execute(p, "envsubst " + flag)[0]
            assert sp.run(
                [ENV, flag], check=False, timeout=5, cwd=p, env=env, capture_output=True, input=b""
            ).returncode
    return result


def terminal(p):
    sys.path.insert(0, str(ROOT / "tests/windows"))
    from conpty import Console

    result = {}
    (p / "a").write_text("sample")
    for flag in ["--color", "--color=always", "--color=auto", "--color=never"]:
        rc, out, err = execute(p, "ls " + flag + " a")
        assert rc == (2 if flag in ("--color", "--color=always") else 0)
        with Console.open(
            [str(EXE), "ls", flag, "a"], p, dict(env_for(p, ""), FLASH_SH_APPLET="1")
        ) as console:
            assert console.exit_code() == rc
        data = console.raw_output()
        assert b"unsupported" in data if rc else b"a" in data, data
        result[flag] = [rc, out.decode(), err.decode(), console.transcript().strip()]
    for key in ["cp --interactive", "mv -i", "mv --interactive", "ln -i"]:
        b = p / "b"
        b.write_text("unchanged")
        with Console.open(
            [str(EXE), *key.split(), "a", "b"], p, dict(env_for(p, ""), FLASH_SH_APPLET="1")
        ) as console:
            console.expect(rb"\?", plain=True)
            console.keys(b"n\r")
            assert console.exit_code() == 1
        assert b.read_text() == "unchanged"
        result[key] = console.transcript().strip()
    return result


def lifetime(p):
    import ctypes as c
    import threading

    result = {}
    for key in ["tail -f", "tail --follow", "tail -F", "tail --retry"]:
        by_name = key in ["tail -F", "tail --retry"]
        args = key.split() + (["--follow=name"] if key == "tail --retry" else [])
        a = p / "log"
        old = p / "old"
        if a.exists():
            a.unlink()
        if key != "tail --retry":
            a.write_bytes(b"start\n")
        lines = []
        with sp.Popen(
            [EXE, *args, "-s", "0.025", "log"],
            cwd=p,
            env=dict(env_for(p, ""), FLASH_SH_APPLET="1"),
            stdout=sp.PIPE,
            stderr=sp.PIPE,
            stdin=sp.DEVNULL,
        ) as proc:
            thread = threading.Thread(target=lines.extend, args=(proc.stdout,))
            thread.start()

            def wait(n, lines=lines, key=key):
                end = time.monotonic() + 3
                while len(lines) < n and proc.poll() is None and time.monotonic() < end:
                    time.sleep(0.02)
                assert len(lines) == n, (key, lines, n, proc.poll())

            try:
                if key == "tail --retry":
                    time.sleep(0.15)
                    a.write_bytes(b"start\n")
                wait(1)
                with a.open("ab") as f:
                    f.write(b"append\n")
                wait(2)
                a.write_bytes(b"t\n")
                wait(3)
                a.rename(old)
                a.write_bytes(b"rotate\n")
                if not by_name:
                    with old.open("ab") as f:
                        f.write(b"old\n")
                wait(4)
                a.unlink()
                time.sleep(0.15)
                a.write_bytes(b"recreate\n")
                if not by_name:
                    with old.open("ab") as f:
                        f.write(b"descriptor\n")
                wait(5)
                time.sleep(0.12)
                assert proc.poll() is None
            finally:
                proc.kill()
                proc.wait(timeout=3)
                thread.join(3)
                assert not thread.is_alive()
        old.unlink()
        expected = ["start", "append", "t"] + (
            ["rotate", "recreate"] if by_name else ["old", "descriptor"]
        )
        assert lines == [(x + "\n").encode() for x in expected], (key, lines)
        result[key] = expected
    kernel = c.windll.kernel32
    kernel.OpenProcess.restype = c.c_void_p
    (p / "sleeper.py").write_text(
        "import os,subprocess,sys,time\n"
        "child=subprocess.Popen([sys.executable,'-c','import time;time.sleep(4)'])\n"
        "open('pid','w').write(f'{os.getpid()} {child.pid}')\n"
        "time.sleep(4)\n"
    )
    for key in ["timeout -s", "timeout --signal"]:
        start = time.monotonic()
        rc, out, err = execute(
            p, key + " KILL 0.6 python.exe sleeper.py", PATH=str(Path(sys.executable).parent)
        )
        elapsed = time.monotonic() - start
        assert rc == 137 and 0.45 < elapsed < 3 and not out, (rc, err, elapsed)
        ids = (p / "pid").read_text().split()
        assert len(ids) == 2
        for pid in ids:
            h = kernel.OpenProcess(0x100000, False, int(pid))
            if h:
                try:
                    assert kernel.WaitForSingleObject(c.c_void_p(h), 1000) == 0
                finally:
                    kernel.CloseHandle(c.c_void_p(h))
            else:
                assert kernel.GetLastError() == 87
        (p / "pid").unlink()
        for ref in [False, True]:
            assert execute(p, key + " KILL 0.05 sleep 3; echo $?", ref=ref)[1] == b"137\n"
            assert execute(p, key + " KILL 2 sleep 0", ref=ref)[0] == 0
        result[key] = {"killed": 2, "status": rc, "ms": round(elapsed * 1000)}
    return result


def ledger():
    rows = list(csv.DictReader((DOC / "option-review-v2.7.csv").open(encoding="utf8")))
    assert len(rows) == 164 and {r["样例ID"] for r in rows} == {
        k for k, v in OLD.items() if v != "match"
    }
    source = (Path(__file__).parent / "option-cases.txt").read_text("utf8").splitlines()
    evidence = json.loads((DOC / "option-evidence-v2.7.json").read_text("utf8"))
    assert Counter(r["任务"] for r in rows) == {
        "S175": 11,
        "S176": 14,
        "S177": 28,
        "S178": 88,
        "S179": 23,
    }
    for row in rows:
        k = row["样例ID"]
        assert k in evidence["records"] and f"records[{k}]" in row["证据"]
        assert row["证据"].startswith(evidence["candidate"][:7])
        assert (row["处理状态"] == "已修复") == (evidence["records"][k]["fields"] == "match")
        assert all(part in evidence for part in row["证据"].split(" + ")[1].split("/"))
        name, flag = k.split()
        names, flags, *_ = source[int(row["用例表行号"]) - 1].split("|")
        assert name in names.split() and flag in flags.split() and row["2.6观察字段"] == OLD[k], k
        assert row["处理状态"] in ("已修复", "确认保留", "受阻")
        assert row["结论"] in (
            "compatible",
            "equivalent",
            "platform-specific",
            "partial",
            "recognized",
            "unsupported",
            "unverified",
        )
        assert (
            row["迁移或回退"]
            and row["证据"]
            and (row["处理状态"] == "受阻") == (row["结论"] == "unverified")
        )
    print(Counter(r["结论"] for r in rows))


if __name__ == "__main__":
    if not __debug__ or os.name != "nt" or set(sys.argv[2:]) - {"matrix", "extra", "ledger"}:
        raise SystemExit("Run on Windows without -O. Usage: review27.py EXE [matrix extra ledger]")
    if len(sys.argv) == 2 or "matrix" in sys.argv:
        matrix()
    if len(sys.argv) == 2 or "extra" in sys.argv:
        probes(
            [
                "controls",
                "files",
                "branches",
                "diagnostics",
                "measurements",
                "host",
                "terminal",
                "lifetime",
            ]
        )
    if len(sys.argv) == 2 or "ledger" in sys.argv:
        ledger()
