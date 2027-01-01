"""Windows per-spelling behavior snapshots. Never execute commands from the CSV."""
import argparse
import codecs
import concurrent.futures
import gzip
import hashlib
import json
import os
import re
import shutil
import subprocess as sp
import tempfile
import time
from pathlib import Path

from applets26 import ROOT, env_for

HERE = Path(__file__).parent
SNAPSHOT = ROOT / "docs/compat/option-effects-v2.6.json"


DIFF = ROOT / "docs/compat/option-diffs-v2.6.json"


def cases():
    result = {}
    for line in (HERE / "option-cases.txt").read_text("utf8").splitlines():
        if not line or line.startswith("#"):
            continue
        names, flags, args, *data = line.split("|")
        assert "@" in args and len(data) <= 1, line
        for name in names.split():
            for flag in flags.split():
                key = name + " " + flag
                assert key not in result, key
                result[key] = (name + " " + args.replace("@", flag, 1),
                               codecs.escape_decode("".join(data).encode())[0])
    return result


def fixture(p, name, flag):
    for d in ("dir/deep", "out", "empty/sub", "zipped"):
        (p/d).mkdir(parents=True)
    items = dict(a=b"abc\nxyz\n", b=b"abc\nzzz\n", spaces=b"a bc\nx yz\n",
                 upper=b"ABC\nXYZ\n", pat=b"abc\n", unsorted=b"xyz\nabc\n",
                 csv=b'a,"b,c"\n', prog=b"{print $2,NR}", dates=b"@0\n@100\n",
                 cr=b"a\r\nb\n", big=b"abacadaba"*4096, zero=b"abc\0xyz\0",
                 j=b'{"z":"abc","a":2}', filter=b".a", nums=b"1\n2\n",
                 left=b"a 1\nb 2\nc 3\n", right=b"A 5\nb 6\nd 7\n",
                 revleft=b"1 a\n2 b\n3 c\n", sedprog=b"s/xyz/ok/",
                 repeat=b"0"*64, names=b"a\0b\0")
    items.update({"dir/x": b"abc\n", "dir/deep/y": b"abc123\n", "dir/.hide": b"hi"})
    if name in ("gzip", "gunzip"):
        import io
        buf = io.BytesIO()
        with gzip.GzipFile(filename="original", mode="wb", fileobj=buf, mtime=1234567890) as gz:
            gz.write(b"sample")
        items["z.gz"] = items["zipped/y.gz"] = buf.getvalue()
        items["a.gz"] = b"old"
        if name == "gunzip" and flag == "--force":
            items["z"] = b"old"
    if name in ("md5sum", "sha256sum"):
        check = hashlib.new(name[:-3], items["a"]).hexdigest().encode() + b"  a\n"
        items.update(checksum=check, invalidsum=check+b"bogus\n")
    for i, (file, content) in enumerate(items.items()):
        (p/file).write_bytes(content)
        t = 1600000000 + i
        os.utime(p/file, (t, t))
    if name in ("cp","mv","ln","gzip"):
        os.link(p/"a", p/"link")
    for d in ("dir", "dir/deep"):
        os.utime(p/d, (1600000100, 1600000100))


def observe(exe, item, reference=None):
    key, (command, data) = item
    name, flag = key.split()
    with tempfile.TemporaryDirectory() as td:
        p = Path(td)/"work"
        p.mkdir()
        fixture(p, name, flag)
        env = dict(env_for(td, ""), TEST26="value", COMPUTERNAME="FSH-SAMPLE")
        if reference:
            exe = reference
            env["PATH"] = str(reference.parent.parent/"usr/bin")
            if name in ("winpath", "unixpath"):
                direction = "" if flag in ("-m", "-u", "-w", "--mixed", "--unix", "--windows") else (
                    "-w " if name == "winpath" else "-u ")
                if " -w " in command:
                    direction = ""
                command = "cygpath " + direction + command.split(" ",1)[1]
            elif name == "jq":
                env["PATH"] += os.pathsep + str(ROOT/"target/s56-jq-ref")
                command = command.replace("jq ", "jq -b ", 1)

        def clean(s):
            s = s.replace(str(p), "$PWD").replace(p.as_posix(), "$PWD")
            s = s.replace("/"+p.drive[0].lower()+p.as_posix()[2:], "$PWD")
            if reference:
                s = s.replace("/tmp/"+p.parent.name+"/work", "$PWD")
            if name == "mktemp":
                s = re.sub(r"tmp\.[A-Za-z0-9]{6}", "tmp.XXXXXX", s)
            return s

        def render(buf):
            if buf.startswith(b"\x1f\x8b"):
                meta = [buf[8], int.from_bytes(buf[4:8], "little"),
                        buf[10:].split(b"\0")[0].decode() if buf[3]&8 else ""]
                raw = gzip.decompress(buf)
                if len(raw) > 128:
                    assert raw == (p/"big").read_bytes()
                    return ["gzip", meta, "big", len(buf)]
                return ["gzip", meta, raw.decode()]
            if len(buf) > 256:
                return ["sha256",hashlib.sha256(buf).hexdigest()]
            return clean(buf.decode("utf8", "backslashreplace"))

        def tree():
            result = {}
            for path in p.rglob("*"):
                rel = clean(path.relative_to(p).as_posix())
                st = path.lstat()
                if path.is_symlink():
                    result[rel] = ["symlink", clean(os.readlink(path))]
                elif path.is_dir():
                    result[rel] = ["dir"]
                else:
                    # Reading data can itself advance access time.
                    content = st.st_size if name in ("stat", "touch") else render(path.read_bytes())
                    result[rel] = [content, st.st_nlink]
                    if name in ("touch", "cp", "mv", "ln", "gunzip"):
                        result[rel].append(st.st_mtime if st.st_mtime <= 1600000100 else "new")
                    if name == "touch":
                        result[rel].append(st.st_atime if st.st_atime <= 1600000100 else "new")
            return result
        before = tree()
        argv = [exe, "--noprofile", "--norc", "-c", command]
        if key in ("tail -f", "tail -F", "tail --follow", "tail --retry"):
            # Launch the actual applet directly so stopping it cannot orphan a child.
            with sp.Popen([exe, *command.split()],
                          env=dict(env, FLASH_SH_APPLET="tail"), cwd=p,
                          stdout=sp.PIPE, stderr=sp.PIPE, stdin=sp.DEVNULL) as proc:
                try:
                    time.sleep(.3)
                    with (p/command.split()[-1]).open("ab") as f:
                        f.write(b"appended\n")
                    time.sleep(1.4)
                    assert proc.poll() is None, key
                finally:
                    proc.kill()
                    out, err = proc.communicate()
                assert b"appended" in out, (key,out,err)
                return ["follow", "appended"]
        r = sp.run(argv, cwd=p, env=env, input=data, capture_output=True, timeout=8)
        out = render(r.stdout)
        if reference and r.returncode in (126,127):
            raise RuntimeError((key, r.stderr))
        if name == "ln" and flag in ("--symbolic", "-s", "--relative", "-r"):
            link = p/("sym" if flag in ("--symbolic", "-s") else "out/s")
            if not r.returncode:
                assert link.is_symlink() and link.samefile(p/"a")
                if link.name == "s":
                    assert not os.path.isabs(os.readlink(link))
            else:
                try:
                    link.symlink_to(p/"a")
                except OSError as e:
                    assert e.winerror == 1314 and b"failed to create link" in r.stderr
                else:
                    raise AssertionError((key, r.stderr))
            return ["symlink or verified Windows privilege denial"]
        if name == "uname" and r.returncode == 0:
            assert r.stdout.strip()
            if flag not in ("-m", "--machine", "--kernel-name", "-s"):
                if flag in ("--nodename", "-n"):
                    assert out.strip() == "FSH-SAMPLE", key
                elif flag in ("--all", "-a"):
                    assert "Windows_NT" in out and "x86_64" in out
                out = "nonempty"
        if key == "nproc --all" and not r.returncode:
            assert int(out) > 0
            out = "positive"
        if key in ("shuf -n", "shuf --head-count"):
            assert out in ("abc\n", "xyz\n")
            out = "one input line"
        if key == "xargs --max-procs":
            out = sorted(out.splitlines())
        if key in ("stat %w", "stat %W") and not r.returncode and not reference:
            assert out.strip()
            stamp = (p/"a").stat().st_ctime if not hasattr(os.stat_result,"st_birthtime") else (p/"a").stat().st_birthtime
            if flag == "%W":
                assert int(out) == int(stamp)
            else:
                assert out.startswith(time.strftime("%Y-%m-%d %H:%M:%S", time.gmtime(stamp)))
            out = "birth time"
        if flag == "--version" and not r.returncode and isinstance(out, str):
            assert out.strip(), (key, out)
            out = re.sub(r"\d+\.\d+\.\d+", "VERSION", out)
        after = tree()
        change = {k:after.get(k) for k in sorted(before.keys() | after.keys())
                  if before.get(k) != after.get(k)}
        return [r.returncode, out, render(r.stderr), change]


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("exe", type=Path)
    parser.add_argument("--id", action="append")
    parser.add_argument("--reviewed", action="store_true", help="apply the 164 reviewed 2.7 expectations")
    parser.add_argument("--compare", action="store_true", help="compare portable cases with Git Bash and target/s56-jq-ref/jq.exe")
    parser.add_argument("--report", type=Path, default=ROOT/"target/option-effects.json")
    args = parser.parse_args()
    exe = args.exe.resolve(strict=True)
    assert os.name == "nt", "Windows fixture"
    probes = cases()
    if args.id:
        probes = {k: probes[k] for k in args.id}
    args.report.parent.mkdir(parents=True, exist_ok=True)
    with concurrent.futures.ThreadPoolExecutor(max_workers=5) as pool:
        actual = dict(zip(probes, pool.map(lambda i: observe(exe, i), probes.items())))
    args.report.write_text("{\n"+",\n".join("  "+json.dumps(k)+": "+json.dumps(v,ensure_ascii=False)
                                        for k,v in sorted(actual.items()))+"\n}\n","utf8")
    expected = json.loads(SNAPSHOT.read_text("utf8"))
    baseline = json.loads(DIFF.read_text("utf8"))
    if args.reviewed:
        records = json.loads((ROOT/"docs/compat/option-evidence-v2.7.json").read_text("utf8"))["records"]
        assert set(records) == {k for k,v in baseline.items() if v != "match"}
        for k, record in records.items():
            expected[k] = record["fsh"]
            baseline[k] = record["fields"]
    if not args.id:
        assert actual.keys() == expected.keys(), "check coverage against reviewed snapshots"
    differences = [k for k in actual if actual[k] != expected[k]]
    for k in differences:
        print(k, expected[k], actual[k])
    print(len(actual), "probes,", len(differences), "changed")
    if args.compare:
        bash = Path(shutil.which("bash")).resolve()
        assert (bash.parent.parent/"usr/bin").is_dir()
        pins = json.loads((ROOT/"docs/compat/applet-v2.6-refs.json").read_text("utf8"))
        assert hashlib.sha256(bash.read_bytes()).hexdigest() == pins["runtime"]
        assert hashlib.sha256((ROOT/"target/s56-jq-ref/jq.exe").read_bytes()).hexdigest() == pins["tools"]["jq"]["sha256"]
        def compare(item):
            key, _ = item
            name = key.split()[0]
            if name in ("envsubst", "uname") or key in (
                "tail -f", "tail -F", "tail --follow", "tail --retry", "stat %w", "stat %W",
                "ln -s", "ln -r", "ln --symbolic", "ln --relative"):
                return "host"
            ref = observe(exe, item, bash)
            return ",".join(field for field,x,y in zip(("rc","stdout","stderr","files"), actual[key], ref)
                            if x != y) or "match"
        with concurrent.futures.ThreadPoolExecutor(max_workers=4) as pool:
            compared = dict(zip(probes, pool.map(compare, probes.items())))
        args.report.with_suffix(".diff.json").write_text(json.dumps(compared,sort_keys=True,indent=2)+"\n","utf8")
        from collections import Counter
        print(Counter(compared.values()))
        for key, fields in compared.items():
            if baseline[key] != fields:
                print(key, baseline[key], "->", fields)
                differences.append(key)
    raise SystemExit(bool(differences))


if __name__ == "__main__":
    main()
