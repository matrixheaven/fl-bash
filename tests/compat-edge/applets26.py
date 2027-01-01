"""Offline v2.6 probes. Only the fixtures below are executable."""
import argparse, csv, gzip, hashlib, json, os, platform, re, shutil
import signal, subprocess as sp, tempfile, threading
from pathlib import Path
from run import environment, files, WIN

ROOT = Path(__file__).resolve().parents[2]
cases="""awk --csv '{print $2}' data.csv
base64 -w0 a
basename -a -s .txt a.txt b.txt
cat -A a
chmod 755 a
cmp -s a b
comm -12 a b
cp --parents sub/x out/
cut -c 1-2 a
cygpath -m /c/dir
date -u -d @0 +%F
diff -u --label A --label B a b
dirname -z a/b
dos2unix -n cr new
du -sb sub
egrep 'a|b' a
env -i X=yes
envsubst -v '$HOME'
expand -t 3 a
expr length abc
fgrep -x abc a
find sub -type f -printf '%f\\n'
fold -w 2 a
gawk --csv '{print $2}' data.csv
grep -oE '[a-z]+' a
gunzip -c z.gz
gzip -l z.gz
head -n -1 a
hostname
install -D a nested/path
join a b
jq -r '.x' j
ln a link
ls -i a
md5sum a
mkdir -p out/test
mktemp -u tmp.XXXXXX
mv -n a b
nl -ba a
nohup cat a
nproc --ignore=1
od -An -tx1 a
paste -sd, a
printenv LC_ALL
readlink -f a
realpath --relative-to=. sub/x
rev a
rm -f missing
rmdir -p empty/d
sed -E 's/(a)/[\\1]/g' a
seq -s, 3
sha256sum a
shuf -n 0 a
sleep 0
sort -h a
split -l 1 a part
stat -c '%y' a
tac a
tail -n +2 a
tee -a out/x
timeout 3 cat a
touch -r a b
tr a-z A-Z
uname -s
uniq -c a
unix2dos -n a new
unixpath 'C:\\dir'
wc -l a
whoami
winpath /c/dir
xargs -n1 echo
yes ok | head -n 2
gzip -c a
gzip -n -c a
gzip -t z.gz
gzip -kf a
gzip -kv a
gzip -kS .zz a
gzip -kr sub
gzip -k a
gunzip -c bad.gz
gzip -dc z.gz
stat -c '%n %s' a
stat -c '%U:%G' a
install -m 755 a new
ls --color=always -d sub
ls -lh a
cp --reflink=never a dest
find sub -type f -execdir echo {} \\;
sort --parallel=2 a
grep -P 'a(?=b)' a
sed --sandbox 's/a/x/' a
sed -i.bak 's/a/x/' a
awk -F, '{print $2}' data.csv
du --time sub
split -n l/2 a part
date -u -d '2023-03-01 -1 day' +%F
chmod u=rw,go=r a
sha256sum --tag a
touch -d @0 a
wc --total=only a b
cut --complement -b 1 a
xargs -P 2 -n1 echo
gzip -kc missing a
gzip -k z
gzip -k sub/x
gunzip -k z.gz
gzip -c -d members.gz""".splitlines()


# Deliberately do not use '--bad' for commands treating it as a filename/hostname.
edges = {
    "yes": "yes '' | head -n 1", "hostname": "hostname --help",
    "envsubst": "envsubst -v", "find": "find missing -print",
    "grep": "grep absent a", "egrep": "egrep absent a", "fgrep": "fgrep absent a",
    "jq": "jq -e '.absent' j", "gunzip": "gunzip -t bad.gz",
    "gzip": "gzip -k z", "awk": "awk 'BEGIN{exit 3}'", "gawk": "gawk 'BEGIN{exit 3}'",
    "sed": "sed --sandbox 'w leak' a", "xargs": "xargs -n0 echo",
    "chmod": "chmod 999 a", "cp": "cp a a", "install": "install a a",
    "stat": "stat missing", "mktemp": "mktemp x", "nohup": "nohup",
    "readlink": "readlink missing", "uname": "uname -s -s",
    "winpath": "winpath /", "unixpath": r"unixpath 'C:\'",
}
extra = ["chmod a-w a", "install a dest", "stat -c %s a", "ls -d sub",
         "unix2dos < a", "dos2unix < cr", "xargs -r echo < /dev/null",
         "mktemp -u tmp.XXXXXX; mktemp -u tmp.XXXXXX", "mkdir out",
         "grep -z abc a", "awk -F, '{print $2}' data.csv",
         "cp --reflink=auto a dest", "gzip -Nck a"]

def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()

def invoke(argv, cwd, env, data=b''):
    # Concurrent bounded drains, including when a child inherits the pipes.
    p = sp.Popen(argv, cwd=cwd, env=env, stdin=sp.PIPE, stdout=sp.PIPE,
                 stderr=sp.PIPE, start_new_session=not WIN)
    def drain(stream, buf):
        buf.extend(stream.read(65537))
    out, err = bytearray(), bytearray()
    threads = [threading.Thread(target=drain, args=(s,b), daemon=True)
               for s,b in [(p.stdout,out),(p.stderr,err)]]
    for t in threads:
        t.start()
    try:
        p.stdin.write(data)
        p.stdin.close()
    except OSError as e:
        if not isinstance(e, BrokenPipeError) and not (WIN and e.errno == 22):
            raise
    try:
        p.wait(timeout=6)
        for t in threads:
            t.join(1)
        if any(t.is_alive() for t in threads) or max(len(out),len(err)) > 65536:
            raise RuntimeError(f"output overflow or inherited pipe: {argv}")
    finally:
        if p.poll() is None:
            if WIN:
                sp.run(["taskkill.exe","/T","/F","/PID",str(p.pid)],capture_output=True)
            else:
                os.killpg(p.pid,signal.SIGKILL)
            p.kill()
            p.wait()
    return p.returncode,bytes(out),bytes(err)

def env_for(home, path):
    return dict(environment(home), USERNAME=os.environ.get("USERNAME",os.environ.get("USER","")), LC_ALL="C", LANG="C", TZ="UTC", PATH=path,
                BASH_ENV="", ENV="", FLASH_SH_JQ="builtin", FLASH_SH_STRICT_PIPE="1")

def module(name):
    for mod, names in {
        "fs_ops":"mkdir rm rmdir cp mv touch ls ln readlink realpath mktemp du",
        "sys_ops":"date uname whoami env printenv sleep", "small":"nproc cmp",
        "workflow":"rev unix2dos dos2unix hostname", "metadata":"stat install",
        "gzip":"gzip gunzip", "awk":"awk gawk","grep":"grep egrep fgrep",
        "interop":"envsubst nohup", "sums":"md5sum sha256sum",
        "path":"cygpath unixpath winpath", "find":"find", "jq":"jq", "sed":"sed",
        "xargs":"xargs","diff":"diff","timeout":"timeout",
    }.items():
        if name in names.split():
            return mod
    return "text"

def inventory(fsh):
    names=sp.check_output([fsh,"--applets"]).decode().split()
    source=(ROOT/"src/applets/mod.rs").read_text("utf8")
    assert len(names)==71 and names==re.search(r'BUILTIN_APPLETS: &str = "([^"]+)"',source)[1].split()
    for lang in ("help","help.en"):
        blocks=(ROOT/f"src/applets/{lang}.txt").read_text("utf8").strip().split("\n\n")
        assert sorted(n for b in blocks for n in b.split()[0].split(","))==names
    rules=json.loads((ROOT/"completions/applets.json").read_text("utf8"))
    assert len(rules)==64
    assert sorted(n for r in rules for n in [r["command"],*r.get("aliases",[])])==names
    with (ROOT/"docs/compat/applet-v2.6-baseline.csv").open(encoding="utf8") as f:
        baseline=list(csv.DictReader(f))
    assert len(cases)==108 and [r["probe"] for r in baseline]==cases
    assert [c.split()[0] for c in cases[:72] if not c.startswith("chmod ")]==names
    with tempfile.TemporaryDirectory() as d:
        for rule in rules:
            for name in [rule["command"], *rule.get("aliases",[])]:
                for flag in ("--help","-h"):
                    if flag=="-h" and name in ("du","ls","sort","grep","egrep","fgrep","touch","nl","od"):
                        continue
                    status,out,err=invoke([fsh,"-c",name+" "+flag],d,env_for(d,""))
                    assert status==0 and b"Usage: " + name.encode() in out and not err,(name,flag)
    return names,rules,baseline

def references(names, bash, path, fsh):
    refs={}
    with tempfile.TemporaryDirectory() as d:
        env=env_for(d,path)
        for n in names:
            tool="cygpath" if n in ("winpath","unixpath") else n
            ref=shutil.which(tool,path=path)
            if not ref and WIN:
                ref=next((p for folder in path.split(os.pathsep) if (p:=Path(folder,tool)).is_file()),None)
            if not ref:
                refs[n]={"kind":"missing","module":module(n)}
                continue
            p=Path(ref).resolve()
            assert not p.samefile(fsh) and digest(p)!=digest(fsh)
            kind="wrapper" if p.read_bytes()[:2]==b"#!" else "executable"
            code='type -t '+tool+'; type -P '+tool
            _,resolved,_=invoke([bash,"--noprofile","--norc","-c",code],d,env)
            lines=resolved.decode(errors="replace").splitlines()
            if not lines:
                refs[n]={"kind":"missing","module":module(n)}
                continue
            if WIN:
                resolved_path=lines[-1]
                if resolved_path.startswith("/usr/bin/"):
                    resolved_path=str(bash.parent.parent/resolved_path[1:])
                elif re.match("^/[a-zA-Z]/",resolved_path):
                    resolved_path=resolved_path[1]+":"+resolved_path[2:]
                assert any(Path(resolved_path+s).is_file() and Path(resolved_path+s).samefile(p)
                           for s in ("",".exe")), (n,lines,p)
            if lines[0]=="builtin":
                kind="builtin"
                p=bash
            _,out,_=invoke([bash,"--noprofile","--norc","-c",tool+" --version"],d,env)
            refs[n]=dict(kind=kind,path=str(p),resolved=lines[-1],sha256=digest(p),
                         version=(out.decode(errors="replace").splitlines() or ["unknown"])[0],
                         module=module(n))
    return refs

def norm(b):
    if b.startswith(b'\x1f\x8b'):
        try:
            name=b[10:].split(b'\0')[0] if b[3]&8 else b''
            return ["gzip",gzip.decompress(b).hex(),name.hex(),int.from_bytes(b[4:8],"little")]
        except (EOFError,OSError):
            pass
    return b.hex()

def probe(exe,cmd,path):
    with tempfile.TemporaryDirectory() as td:
        p=Path(td)/"work"
        home=Path(td)/"home"
        home.mkdir()
        for sub in ("out","sub","empty/d"):
            (p/sub).mkdir(parents=True)
        for n,v in {'a':b'abc\nxyz\n','b':b'abc\nzzz\n','cr':b'a\r\n','sub/x':b'abc',
                    'data.csv':b'a,"b,c"\n','j':b'{"x":1}','z.gz':gzip.compress(b'abc',mtime=0),
                    'members.gz':gzip.compress(b'a',mtime=0)+gzip.compress(b'b',mtime=0),
                    'bad.gz':b'abc','z':b'data'}.items():
            (p/n).write_bytes(v)
            os.utime(p/n,(1600000000,1600000000))
        if " | " in cmd:
            cmd+='\nprintf "%s\\n" "${PIPESTATUS[*]}" > ../pipe'
        rc,out,err=invoke([exe,"--noprofile","--norc","-c",cmd],p,env_for(home,path),b"one\ntwo\n")
        pipe=p.parent/"pipe"
        stages=pipe.read_text().strip() if pipe.exists() else None
        if stages:
            rc=int(stages.split()[-1])
        raw=files(p)
        tree={}
        meta={}
        for key,(kind,content) in raw.items():
            st=(p/key).lstat()
            meta[key]=[st.st_mtime_ns,st.st_mode&0o7777,st.st_nlink]
            tree[key]=[kind,norm(bytes.fromhex(content)) if kind=="file" else content]
        diagnostics=[]
        for line in err.lower().splitlines():
            diagnostics.append(next((tag for tag,words in {
                "missing":[b"no such",b"not found",b"cannot find",b"os error 2)"],
                "option":[b"option",b"usage:"],"warning":[b"warning",b"exists",b"ignored"],
                "permission":[b"permission",b"denied",b"acls"]}.items()
                if any(w in line for w in words)),"other"))
        stdout=norm(out)
        if cmd.startswith("mktemp -u ") and rc==0:
            names=out.splitlines()
            assert len(set(names))==len(names)==cmd.count("mktemp")
            assert all(re.fullmatch(rb"tmp\.[a-zA-Z0-9]{6}",v) and not (p/os.fsdecode(v)).exists() for v in names)
            stdout="unique unused template"
        if cmd=="readlink -f a" and rc==0:
            target=os.fsdecode(out.strip())
            if WIN and re.match("^/[a-zA-Z]/",target):
                target=target[1]+":"+target[2:]
            if WIN and target.startswith("/tmp/"):
                target=Path(tempfile.gettempdir())/target[5:]
            assert Path(target).samefile(p/"a")
            stdout="resolved a"
        return dict(rc=rc,stdout=stdout,diagnostics=diagnostics,tree=tree,meta=meta,pipe=stages,
                    raw=dict(stdout=out.hex(),stderr=err.hex(),files=raw))

def main():
    parser=argparse.ArgumentParser()
    parser.add_argument("flash",type=Path)
    parser.add_argument("--bash",type=Path,default=shutil.which("bash"))
    parser.add_argument("--jq",type=Path)
    parser.add_argument("--id",action="append")
    parser.add_argument("--pinned", action="store_true", help="require the recorded Windows reference hashes and difference budget")
    parser.add_argument("--out",type=Path,default=ROOT/"target/audit26")
    a=parser.parse_args()
    fsh,bash=a.flash.resolve(),Path(a.bash).resolve()
    assert not fsh.samefile(bash)
    names,rules,baseline=inventory(fsh)
    path=str(bash.parent.parent/"usr/bin") if WIN else "/usr/bin:/bin"
    if a.jq:
        assert a.jq.is_file() and a.jq.resolve().name in ("jq.exe","jq")
        path+=os.pathsep+str(a.jq.resolve().parent)
    a.out.mkdir(parents=True,exist_ok=True)
    refs=references(names,bash,path,fsh)
    allowed=json.loads((ROOT/"docs/compat/applet-v2.6-diffs.json").read_text("utf8"))
    if a.pinned:
        pins=json.loads((ROOT/"docs/compat/applet-v2.6-refs.json").read_text("utf8"))
        assert digest(bash)==pins["runtime"],"Bash reference changed"
        for n in names:
            for field in ("sha256","kind","version","module"):
                assert refs[n].get(field)==pins["tools"][n].get(field),(n,field)
        from options26 import generate
        generated=a.out/"options.csv"
        generate(generated)
        assert generated.read_text("utf8")==(ROOT/"docs/compat/applet-v2.6-options.csv").read_text("utf8"),"stale option index"
    def save(name,obj):
        (a.out/name).write_text(json.dumps(obj,ensure_ascii=False,indent=2)+"\n","utf8")
    save("refs.json",dict(platform=platform.platform(),python=platform.python_version(),
                          bash=str(bash),runtime=digest(bash),flash=digest(fsh),tools=refs))
    probes={f"A{i:03}":c for i,c in enumerate(cases,1)}
    original_names = [c.split()[0] for c in cases[:72]]
    probes.update({f"B{i:03}":edges.get(n,n+" --fsh-invalid-option") for i,n in enumerate(original_names,1)})
    probes.update({f"C{i:03}":c for i,c in enumerate(extra,1)})
    # Preserve historical IDs for the retired chmod entry.
    probes={k:v for k,v in probes.items() if not v.startswith("chmod ")}
    results={}
    failures=[]
    for key in a.id or probes:
        cmd=probes[key]
        n=cmd.split()[0]
        got=probe(fsh,cmd,"" if n not in ("xargs","find","nohup","timeout") else path)
        row=dict(cmd=cmd,flash=got)
        if refs[n]["kind"]=="missing":
            results[key]=["missing reference"]
        else:
            refcmd=cmd.replace("unixpath ","cygpath -u ").replace("winpath ","cygpath -w ")
            if WIN and n=="jq":
                refcmd=refcmd.replace("jq ","jq -b ",1)
            ref=probe(bash,refcmd,path)
            row["reference"]=ref
            diff=[k for k in ("rc","stdout","diagnostics","tree","pipe") if ref[k]!=got[k]]
            for file in ref["meta"].keys() & got["meta"].keys():
                t,m,l=got["meta"][file]
                rt,rm,rl=ref["meta"][file]
                if l!=rl or (not WIN and m!=rm):
                    diff.append("mode/links:"+file)
                if (n=="touch" and file in ("a","b") or n in ("gzip","gunzip") and file.endswith(".gz")) and t!=rt:
                    diff.append("mtime:"+file)
            results[key]=diff
            if key.startswith("A") and baseline[int(key[1:])-1]["observation"]=="Observed match":
                if set(diff)&{"rc","stdout","tree","pipe"}:
                    failures.append(key)
        if a.pinned and set(results[key])-set(allowed.get(key,[])):
            failures.append(key)
        if key.startswith("B") and n not in ("yes","hostname","expr","uname","unixpath","winpath"):
            if got["rc"]==0:
                failures.append(key)
        save(key+".json",row)
    save("summary.json",results)
    for prefix in "ABC":
        rows=[v for k,v in results.items() if k.startswith(prefix)]
        print(prefix,len(rows),"same",rows.count([]),"skipped",rows.count(["missing reference"]))
    if failures:
        raise SystemExit("Probe regressions: "+str(failures))

if __name__=="__main__":
    main()
