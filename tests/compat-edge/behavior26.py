"""S132-S143 integration probes. Run against a built binary in disposable directories."""
import argparse
import concurrent.futures
import gzip
import json
import os
from pathlib import Path
import shutil
import stat
import subprocess as sp
import sys
import tempfile

parser = argparse.ArgumentParser()
parser.add_argument("flash", type=Path)
parser.add_argument("--jq", type=Path)
args = parser.parse_args()
exe = args.flash.resolve()
jq = args.jq.resolve() if args.jq else None
bash = Path(shutil.which("bash")).resolve()
ref_path = str(bash.parent.parent / "usr/bin") if os.name == "nt" else "/usr/bin:/bin"
env = dict(os.environ, PATH="", TZ="UTC", LC_ALL="C", BASH_ENV="", ENV="")
for key in ("FLASH_SH_NO_APPLETS", "FLASH_SH_APPLET", "FLASH_SH_JQ", "FLASH_SH_CHMOD_COMPAT"):
    env.pop(key, None)

def run(cmd, data=b"", status=0, shell=exe, **kw):
    r = sp.run([shell, "--noprofile", "--norc", "-c", cmd], cwd=root, input=data,
               capture_output=True, env=dict(env, **kw), timeout=10)
    assert r.returncode == status, (cmd, r.returncode, r.stderr, r.stdout[:100])
    return r.stdout, r.stderr

def gnu(cmd, data=b"", status=0):
    return run(cmd, data, status, bash, PATH=ref_path)[0]

def compression():
    src = root / "中文.txt"
    src.write_bytes(b"hello\n" * 11)
    os.utime(src, (1600000000, 1600000000))
    for flags in ["-c", "-cn", "-cN", "-1c", "-9c"]:
        cmd = f"gzip {flags} 中文.txt"
        stream = run(cmd)[0]
        reference = gnu(cmd)
        assert gnu("gzip -dc", stream) == run("gunzip -c", reference)[0] == src.read_bytes()
        assert stream[3:8] == reference[3:8]
        if flags != "-cn":
            assert stream[10:].split(b"\0")[0] == src.name.encode()
    assert run("gzip -c", b"abc")[0][3:8] == bytes(5)
    for sec in (-1, 4294967296):
        os.utime(src, (sec, sec))
        assert run("gzip -c 中文.txt")[0][4:8]==bytes(4)
    os.utime(src, (1600000000,1600000000))
    run("gzip -kS .zz 中文.txt")
    src.unlink()
    (root / "中文.txt.zz").rename(root / "new.zz")
    run("gunzip --suffix=.zz -N new.zz")
    assert src.read_bytes() == b"hello\n" * 11 and src.stat().st_mtime == 1600000000
    for name in (b"../outside", b"..\\outside", b"C:foo", b"NUL.txt", b"com1", b"bad:ads"):
        stream = gzip.compress(b"safe", mtime=0)
        bad = root / "unsafe.gz"
        bad.write_bytes(stream[:3]+b"\x08"+stream[4:10]+name+b"\0"+stream[10:])
        run("gunzip -Nf unsafe.gz", status=1)
        assert bad.exists() and not (root.parent / "outside").exists()
    a = gzip.compress(b"abc",mtime=0)
    for stream in (a, gzip.compress(b"",mtime=0)):
        assert run("gzip -l",stream)[0] == gnu("gzip -l",stream), (run("gzip -l",stream),gnu("gzip -l",stream))
    assert run("gunzip", a+a)[0] == b"abcabc"
    assert run("gzip -l", a+a)[0].splitlines()[-1].split()[1] == b"6"
    assert run("gzip -t", a) == (b"",b"")
    assert b"352441c2" in run("gzip -lv",a)[0]
    (root/"noname.gz").write_bytes(a)
    run("gunzip -N noname.gz")
    assert (root/"noname").read_bytes()==b"abc"
    run("gzip -k noname")
    run("gzip -kf noname")
    assert gnu("gzip -dc noname.gz")==b"abc"
    assert b"fsh" in run("gzip -V")[0]
    assert run("gzip -vct",a)[1]
    for opt in ("--rsyncable","--synchronous"):
        assert b"GNU gzip" in run("gzip "+opt,status=1)[1]
    for stream in (a[:-1], a[:-8]+bytes(4)+a[-4:], a+a[:-1]):
        (root/"x.gz").write_bytes(stream)
        (root/"x").write_bytes(b"original")
        before = set(root.iterdir())
        run("gunzip -f x.gz",status=1)
        assert set(root.iterdir()) == before and (root/"x").read_bytes() == b"original"
    assert run("gzip -dq",a+b"x",2)==(b"abc",b"")
    assert run("gzip -d",a+b"x",2)[1]
    (root/"x.gz").write_bytes(a)
    run("gunzip -k x.gz",status=2)
    run("gunzip -kf x.gz")
    assert (root/"x").read_bytes() == b"abc"
    assert gzip.decompress(run("gzip -kc absent x",status=1)[0]) == b"abc"
    run("gzip -k x absent",status=1)
    run("gzip -k x x",status=2)
    (root/"other.tgz").write_bytes(a)
    run("gunzip other.tgz")
    assert (root/"other.tar").read_bytes() == b"abc"
    (root/"dir").mkdir()
    (root/"dir/a").write_bytes(b"data")
    os.link(root/"x",root/"dir/link")
    run("gzip -kr dir",status=2)
    assert gzip.decompress((root/"dir/a.gz").read_bytes())==b"data"
    assert not (root/"dir/link.gz").exists()
    assert b"(totals)" in run("gzip -l x.gz dir/a.gz")[0]
    if os.name=="nt":
        import ctypes
        from ctypes import wintypes
        open_file=ctypes.windll.kernel32.CreateFileW
        open_file.restype=wintypes.HANDLE
        handle=open_file(str(root/"x"),0x80000000,1,None,3,0,None)
        assert handle!=wintypes.HANDLE(-1).value
        try:
            before=set(root.iterdir())
            run("gunzip -f x.gz",status=1)
            assert set(root.iterdir())==before
        finally:
            ctypes.windll.kernel32.CloseHandle(wintypes.HANDLE(handle))
    # Exercise a real closed consumer with enough incompressible data to fill a pipe.
    (root/"random").write_bytes(os.urandom(256*1024))
    p=sp.Popen([exe,"gzip","-c","random"],env=dict(env,FLASH_SH_APPLET="1"),
               cwd=root,stdout=sp.PIPE)
    p.stdout.close()
    assert p.wait(timeout=5) in (141,-13)

def metadata():
    a=root/"a"
    a.write_bytes(b"A")
    (root/"b").write_bytes(b"B")
    run("install -D a one/two/data")
    run("install -d out; install a b out")
    assert (root/"out/b").read_bytes()==b"B"
    run("install missing b out",status=1)
    run("install -D a one/two/data/sub/file",status=1)
    assert (root/"one/two/data").read_bytes()==b"A"
    run("cp --reflink=never a copy; cp --reflink=auto b copy")
    run("cp --reflink=always a copy",status=1)
    assert (root/"copy").read_bytes()==b"B"
    run("cp a a",status=1)
    run("cp -i a copy",b"n\n",1)  # existing 9.7 contract, unlike PortableGit 9.0
    assert (root/"copy").read_bytes()==b"B"
    run("mv -b copy out/a")
    assert (root/"out/a~").read_bytes()==b"A"
    run("ln a link; ln -f b link")
    assert os.path.samefile(root/"link",root/"b")
    run("rm link missing",status=1)
    run("rmdir out",status=1)
    assert not (root/"link").exists() and (root/"out").exists()
    run("touch -d @1600000000 a; touch -r a b")
    assert a.stat().st_mtime_ns==(root/"b").stat().st_mtime_ns==1600000000000000000
    assert run("stat -c '%y %%' a")[0]==b"2020-09-13 12:26:40.000000000 +0000 %\n"
    assert run("TZ=UTC-8 stat -c %y a")[0].endswith(b"+0800\n")
    assert run("stat -c '%U %G %i %h' a")[0].strip()
    def acl():
        return sp.check_output([str(Path(os.environ["SystemRoot"])/"System32/icacls.exe"),a])
    if os.name=="nt":
        original=acl()
    run("chmod a-w a; chmod --reference=a b")
    assert not (root/"b").stat().st_mode & stat.S_IWUSR
    run("chmod a+w a b")
    if os.name=="nt":
        run("stat -c %u a",status=1)
        _,err=run("chmod 755 a b",status=1)
        assert err.count(b"chmod:")==1 and b"a-w/a+w" in err
        assert a.stat().st_mode & stat.S_IWUSR and (root/"b").stat().st_mode & stat.S_IWUSR
        run("chmod u=rw,go=r a",status=1)
        run("chmod 755 a",FLASH_SH_CHMOD_COMPAT="1")
        run("install -D -m 755 a forbidden/file",status=1)
        assert not (root/"forbidden").exists()
        run("chmod +x a")
        assert acl()==original
        assert a.stat().st_mode & stat.S_IWUSR
    else:
        run("umask 027; chmod 000 a; chmod +rw a")
        assert stat.S_IMODE(a.stat().st_mode)==0o640
        run("chmod u=rw,go=r a; chmod a+X a")
        assert stat.S_IMODE(a.stat().st_mode)==0o644
    if root.stat().st_dev != exe.parent.stat().st_dev:
        with tempfile.TemporaryDirectory(dir=exe.parent) as other:
            target=Path(other)/"moved"
            run(f"mv one/two/data '{target.as_posix()}'")
            assert target.read_bytes()==b"A" and not (root/"one/two/data").exists()
    else:
        print("SKIP cross-volume move")
    if os.name=="nt":
        import _winapi
        _winapi.CreateJunction(str(root/"out"),str(root/"out/junction"))
        try:
            run("gzip -kr out",status=2)
            run("chmod -R a+X out")
        finally:
            (root/"out/junction").rmdir()
    try:
        (root/"out/loop").symlink_to(root/"out",target_is_directory=True)
        (root/"broken").symlink_to(root/"absent")
    except OSError as e:
        print("SKIP symlinks",e)
    else:
        run("gzip -kr out",status=2)
        run("chmod -R a+X out")
        run("stat -L broken",status=1)
        assert run("stat -c %F broken")[0]==b"symbolic link\n"
        run("touch -h -d @1600000000 broken")
        assert (root/"broken").lstat().st_mtime_ns==1600000000000000000

def scripts():
    data=b'a,"b,c","d""e",\r\nf,"g\r\nh",i,\r\nj,,k,'
    for name in ("a","b"):
        (root/name).write_bytes(data)
    for cmd in ["awk --csv '{print NR,FNR,NF,$2,$3,$4}' a b",
                "gawk --csv '{print $0}' a", "awk --csv -F: '{print $2}' a",
                """awk --csv 'BEGIN {FS=":";RS=";"} {print NF,$2}' a""",
                """awk --csv '{n=split($0,a);print n,a[2]}' a"""]:
        out,err=run(cmd)
        assert out==gnu(cmd),(cmd,out,gnu(cmd))
        assert bool(err)==("-F" in cmd or "FS=" in cmd)
    for script in ("w leak","1 { w leak\n}","s/a/b/w leak","r a","R a","W leak","e echo x","s/a/b/e"):
        assert run("sed --sandbox -i '"+script+"' a",status=1)[0]==b""
        assert not (root/"leak").exists() and (root/"a").read_bytes()==data
    for opt in ("-u","--unbuffered","-un"):
        cmd="sed "+opt+(" p" if opt=="-un" else " s/a/b/")
        p=sp.Popen([exe,"-c",cmd],cwd=root,env=env,stdin=sp.PIPE,stdout=sp.PIPE)
        with concurrent.futures.ThreadPoolExecutor(1) as pool:
            try:
                p.stdin.write(b"a\n")
                p.stdin.flush()
                assert pool.submit(p.stdout.readline).result(3)==(b"a\n" if opt=="-un" else b"b\n")
            finally:
                p.stdin.close()
                p.wait(timeout=3)
    run("sed -i.bak 's/a/z/' a")
    assert (root/"a.bak").read_bytes()==data
    (root/"dir").mkdir()
    (root/"dir/text").write_bytes(b"one\ntwo\nthree\n")
    for cmd in ("grep -r two dir","egrep 'one|two' dir/text","fgrep one dir/text",
                "grep -C1 two dir/text","grep -m1 o dir/text","grep -z a","grep -a a"):
        assert run(cmd,b"a\0b\0")[0]==gnu(cmd,b"a\0b\0"),cmd
    run("grep -I a",b"a\0b\n",1)

def arguments():
    (root/"dir").mkdir()
    names=["-flag","two words","中文","a"*190]
    if os.name!="nt":
        names.append("first\nsecond")
    for name in names:
        (root/"dir"/name).touch()
    helper=root/"probe.py"
    helper.write_text("""import json,os,sys,time
from pathlib import Path
if sys.argv[1]=='clock':
    a=time.monotonic_ns()
    time.sleep(.2)
    Path(sys.argv[2]+'.json').write_text(json.dumps([a,time.monotonic_ns()]))
elif sys.argv[1]=='fail':
    Path(sys.argv[2]).touch()
    sys.exit(255)
else:
    print(json.dumps([Path.cwd().name,*sys.argv[1:]]))
""")
    probe=f"'{Path(sys.executable).as_posix()}' '{helper.as_posix()}'"
    cmd="find dir -type f -print0 | xargs -0 -n2 "+probe
    rows=[json.loads(l) for l in run(cmd)[0].splitlines()]
    assert len(rows)==(len(names)+1)//2 and sorted(x for row in rows for x in row[1:])==sorted("dir/"+n for n in names),rows
    rows=[json.loads(l) for l in run("find dir -type f -execdir "+probe+" {} +",PATH=ref_path)[0].splitlines()]
    assert all(row[0]=="dir" for row in rows) and sorted(Path(x).name for row in rows for x in row[1:])==sorted(names),rows
    assert run("find dir -name '-flag' -o -name 'two words' -print")[0]==b"dir/two words\n"
    run("find dir -name '-flag' -delete")
    assert not (root/"dir/-flag").exists() and helper.exists()
    assert run("xargs -r "+probe)[0]==b""
    run("xargs -n1 "+probe+" fail",b"stop later\n",124)
    run("xargs -n1 '"+Path(sys.executable).as_posix()+"' -c 'import sys;sys.exit(1)'",b"failure",123)
    assert (root/"stop").exists() and not (root/"later").exists()
    run("xargs -P2 -n1 "+probe+" clock",b"1 2 3 4 5 6")
    events=[]
    for file in root.glob("*.json"):
        start,end=json.loads(file.read_text())
        events.extend([(start,1),(end,-1)])
    active=peak=0
    for _,delta in sorted(events):
        active+=delta
        peak=max(active,peak)
    assert peak==2 and len(events)==12

def filters():
    if not jq:
        print("SKIP external jq")
        return
    assert sp.check_output([jq,"--version"]).strip()==b"jq-1.7.1"
    data=b'{"name":"fsh","version":1}\n{"name":"tools","version":2}\n'
    for spec,rc in [("-cr '.name'",0),("-e empty",4),("-e false",1),
                    ("-c --argjson min 2 'select(.version >= $min)'",0)]:
        cmd="jq "+spec
        builtin=run(cmd,data,rc)[0]
        assert run(cmd,data,rc,PATH=str(jq.parent),FLASH_SH_JQ="builtin")[0]==builtin
        assert run(cmd,data,rc,PATH=str(jq.parent))[0].replace(b"\r\n",b"\n")==builtin
    assert b"jq-1.7.1" in run("jq --version",PATH=str(jq.parent))[0]
    assert b"external jq" in run("jq --stream .",status=2)[1]
    assert b"external jq" in run("jq 'include \"example\"; .'",status=3)[1]
    assert b"line" in run("jq .",b"{",5)[1]
    assert run("jq .",b"9007199254740993")[0]==b"9007199254740993\n"

for suite in (compression,metadata,scripts,arguments,filters):
    with tempfile.TemporaryDirectory() as td:
        root=Path(td)/"work"
        root.mkdir()
        env["HOME"]=td
        suite()
        print("PASS",suite.__name__)
