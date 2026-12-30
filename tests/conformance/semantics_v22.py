"""Roadmap 2.2 S44-S49 and S54. Run in fresh directories, with bounded subprocesses."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile

WINDOWS = sys.platform == "win32"


def run(exe, root, script, mode="-c", flags=()):
    data = script.encode()
    if mode == "file":
        (root / "input.sh").write_bytes(data)
    args = {"file": ["input.sh"], "-c": ["-c", script], "stdin": ["-s"]}[mode]
    env = dict(os.environ, S46_SHELL=Path(exe).as_posix(), HOME=str(root), USERPROFILE=str(root), BASH_ENV="", ENV="")
    for key in ("SHELLOPTS", "BASHOPTS", "CDPATH", "POSIXLY_CORRECT", "GLOBIGNORE"):
        env.pop(key, None)
    return subprocess.run([exe, "--noprofile", "--norc", *flags, *args], cwd=root,
                          input=data if mode == "stdin" else b"", capture_output=True,
                          env=env, timeout=10)


comparisons = 0


def compare(script, *, flags=(), modes=("-c",), files=None, errors=None):
    global comparisons
    for mode in modes:
        results = []
        for exe in (reference, fsh):
            with tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                for name, body in (files or {}).items():
                    (root / name).write_bytes(body)
                r = run(exe, root, script, mode, flags)
                stderr = r.stderr
                if errors:
                    assert errors in stderr and len(stderr.splitlines()) == 1, r
                    stderr = errors
                snapshot = {p.name: p.read_bytes() for p in root.iterdir() if p.is_file()}
                results.append((r.returncode, r.stdout, stderr, snapshot))
        assert results[0] == results[1], (mode, script, results)
        comparisons += 1
        yield results[1]


def check(script, expected=b"", status=0, **kwargs):
    for rc, out, err, snapshot in compare(script, **kwargs):
        assert (rc, out, err) == (status, expected, kwargs.get("errors") or b""), (script, rc, out, err)
        assert "missed" not in snapshot, snapshot
        if ">> events" in script:
            assert snapshot["events"] == b"err:1\nerr:1\n"
        if "5>trace" in script:
            assert b"TTT:1: echo nested\n" in snapshot["trace"], snapshot


def errors():
    check("""set -eE -o pipefail; trap 'echo err:$?' ERR
f(){ false | cat; : > missed; }; f; : > missed""", b"err:1\n", 1)
    check("""set -eE; trap 'echo err:$? >> events' ERR
f(){ x=$(false); : > missed; }; f""", status=1)
    check("""set -eE; trap 'echo err:$?' ERR
f(){ false; echo step; }; if f; then echo ok; fi; f; : > missed""", b"step\nok\nerr:1\n", 1)
    check('set -u; a=(); declare -A m=(); printf "[%s]" "${a[@]}" "${m[@]}"; echo ${#a[@]}:${#m[@]}', b"[]0:0\n")
    check('set -u; a=(); echo "${a[0]}"; : > missed', status=127, errors=b"unbound variable")
    wrap = "f(){ exec missing_s44 2>/dev/null; echo fallback:$? > fallback; }; f"
    check(wrap + "; : > missed", status=127)
    check("shopt -s execfail; " + wrap + "; cat fallback", b"fallback:127\n")
    check("set -eE; trap 'echo err:$?' ERR; shopt -s execfail; " + wrap + "; : > missed", b"err:127\n", 127)


def debug():
    files = {"outer": b"source ./inner\n", "inner": b"echo nested\n"}
    check("""set -T; trap 'echo ret:$FUNCNAME:$LINENO' RETURN
source ./outer
f(){ if (( $1 )); then f 0; fi; }
f 1""", b"nested\nret::1\nret::2\nret:f:3\nret:f:3\n", files=files)
    check("""trap 'echo D:$BASH_COMMAND' DEBUG; source ./outer; echo done""",
          b"D:source ./outer\nnested\nD:echo done\ndone\n", files=files)
    check("""shopt -s extdebug; d(){ [[ $BASH_COMMAND != skip ]] || return 2; }
trap d DEBUG; source ./skip.sh; echo after:$?""", b"start\nafter:2\n",
          files={"skip.sh": b"echo start; skip; : > missed\n"})
    check("""exec 5>trace; BASH_XTRACEFD=5; PS4='T:$LINENO: '; set -x
source ./outer; echo end 2>err; set +x""", b"nested\nend\n", files=files)
    check("""shopt -s extdebug
d(){ if [[ $BASH_COMMAND == skip ]]; then return 2; fi; }
f(){ echo before; skip; : > missed; }
trap d DEBUG; f; echo after:$?; trap - DEBUG
shopt -qo errtrace && echo traced; shopt -u extdebug
shopt -qo functrace || echo off""", b"before\nafter:2\ntraced\noff\n")


def scope():
    check("""shopt -s localvar_inherit; declare -i n=2; a=(ab cd); x=abc; declare -n ref=x
f(){ local n a ref; n+=3; echo "$n:${a[*]}:$ref"; ref=q; a[0]=changed; }
f; echo "$n:${a[*]}:$x" """, b"5:ab cd:x\n2:ab cd:abc\n")
    check("""x=global; f(){ local x=outer; g; echo "${x-unset}"; }; g(){ unset x; }
f; shopt -s localvar_unset; f; echo "$x" """, b"global\nunset\nglobal\n")
    check("""declare -A a=([1]=yes)
for mode in -u -s; do shopt "$mode" assoc_expand_once
i=0; [[ -v 'a[$((++i))]' ]]; echo "$?:$i"
i=0; test -v 'a[$((++i))]'; echo "$?:$i"; done""", b"0:1\n0:1\n0:1\n1:0\n")
    check("""set -a; s46a=(x y); declare -i s46n=1+2; set -k
"$S46_SHELL" --norc -c 'echo "$s46n:$s46t:${s46a-unset}:$*"' _ one s46t=ok
echo "${s46t-unset}" """, b"3:ok:unset:one\nunset\n")


def inputs():
    modes = ("file", "stdin", "-c")
    body = "if true; then\ncat <<'E'\n$literal\nE\nfi; echo same\necho later > later; cat later\n"
    check(body, flags=("-n",), modes=modes)
    check(body, b"$literal\nsame\n", flags=("-t",), modes=modes[:2])
    check(body, b"$literal\nsame\nlater\n", flags=("-t",))
    for rc, out, err, snapshot in compare(": > missed\nif true; then\n", flags=("-n",),
                                          modes=modes, errors=b"syntax error"):
        assert rc == 2 and not out and "missed" not in snapshot
    check("""shopt -s expand_aliases
alias a47='echo new'
alias a47='echo later'; a47
a47
set -o posix; shopt -q inherit_errexit && echo posix
set +o posix; shopt -qo posix || echo normal
""", b"new\nlater\nposix\nnormal\n", modes=modes)


def link(root, name, target):
    if WINDOWS:
        subprocess.run(["cmd.exe", "/d", "/c", "mklink", "/J", str(Path(name)), str(root / target)],
                       cwd=root, capture_output=True, check=True, timeout=5)
    else:
        (root / name).symlink_to(root / target, target_is_directory=True)


def paths():
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        for name in ["real/child", "pool/d", "d", "variable"]:
            (root / name).mkdir(parents=True)
        link(root, "via", "real/child")
        original = root / "real/child/data"
        original.write_bytes(b"keep")
        os.link(original, root / "hard")
        names = ["real/child/data", "hard", "via/data"]
        try:
            (root / "soft").symlink_to(original)
            names.append("soft")
        except OSError as error:
            if not WINDOWS or error.winerror != 1314:
                raise
            print("file symlink unavailable, testing hard link and junction")
        # TEMP can use short names or casing different from cd -P.
        script = """set -CeP; shopt -s cdable_vars; base=$(pwd -P)
for p in %s; do if echo wrong > "$p"; then exit 10; fi; done
cd via
[[ $PWD == "$base/real/child" ]]
cd "$base"
CDPATH=pool; d=variable; cd d >/dev/null
[[ $PWD == "$base/pool/d" ]]
here=$PWD; old=$OLDPWD; stack=$(dirs -p); broken=absent
if cd broken; then exit 11; fi
[[ $PWD == "$here" && $OLDPWD == "$old" && $(dirs -p) == "$stack" ]]
echo here > actual
""" % " ".join(names)
        r = run(fsh, root, script)
        assert r.returncode == 0 and not r.stdout and len(r.stderr.splitlines()) == len(names) + 1, r
        assert original.read_bytes() == b"keep" and (root / "pool/d/actual").read_bytes() == b"here\n"
    share = os.environ.get("FSH_TEST_UNC")
    if WINDOWS and share:
        assert share.startswith("\\\\")
        with tempfile.TemporaryDirectory(dir=share) as tmp:
            root = Path(tmp)
            (root / "data").write_bytes(b"keep")
            r = run(fsh, root, "set -CP; cd . && ! echo wrong >data && cat data")
            assert r.returncode == 0 and r.stdout == b"keep", r
    elif WINDOWS:
        print("UNC skipped, no isolated FSH_TEST_UNC")


def patterns():
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        deep = "d/" * 36
        for name in ("B.txt", "m.txt", "é.txt", "中.txt", ".hidden/m.txt", deep + "B.txt"):
            path = root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.touch()
        sensitive = not (root / "b.txt").exists()
        if sensitive:
            (root / "b.txt").touch()
        print("case-sensitive directory", sensitive)
        link(root, "d/loop", "d")
        script = """shopt -s extglob globstar nocaseglob nocasematch
printf '%s\\n' **/@(b|@(M|é|中)).txt
[[ É == é ]] && echo folded
shopt -u nocaseglob nocasematch; shopt -s dotglob
printf '%s\\n' **/m.txt
[[ É != é ]] && echo exact
"""
        expected = ["B.txt", "m.txt", "é.txt", "中.txt", deep + "B.txt", "folded",
                    ".hidden/m.txt", "m.txt", "exact"]
        if sensitive:
            expected.append("b.txt")
        r = run(fsh, root, script)
        assert r.returncode == 0 and not r.stderr and sorted(r.stdout.decode().splitlines()) == sorted(expected), r
        # Exercise the separate non-fused walker on the same cycle.
        r = run(fsh, root, "shopt -s globstar; printf '%s\\n' **")
        assert r.returncode == 0 and not r.stderr, r
        rows = r.stdout.decode().splitlines()
        assert "d/loop" in rows and deep + "B.txt" in rows and not any("loop/" in x for x in rows), rows


def endings():
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        for strict in (True, False):
            for suffix in (b"\n", b"\r\n", b"\r", b""):
                original = b"X" + suffix
                (root / "data").write_bytes(original)
                script = """shopt %s strict_line_endings
cat data; cat data | cat
IFS= read -r v < data; printf '[%%s:%%s]' "$?" "$v"
cat data | (IFS= read -r v; printf '[%%s:%%s]' "$?" "$v")
printf '[%%s]' "$(cat data)"
sed -i 's/X/Y/' data; cat data
""" % ("-s" if strict else "-u")
                r = run(fsh, root, script)
                value = original.removesuffix(b"\n")
                if WINDOWS and not strict and suffix == b"\r\n":
                    value = b"X"
                read = (b"[0:" if suffix.endswith(b"\n") else b"[1:") + value + b"]"
                expected = original * 2 + read * 2 + b"[" + value + b"]Y" + suffix
                assert (r.returncode, r.stdout, r.stderr) == (0, expected, b""), (strict, suffix, r, expected)
                assert (root / "data").read_bytes() == b"Y" + suffix

if __name__ == "__main__":
    fsh, reference = (str(Path(arg).resolve(strict=True)) for arg in sys.argv[1:3])
    for test in (errors, debug, scope, inputs, paths, patterns, endings):
        test()
        print(test.__name__, "passed")
    print(f"S44-S47: {comparisons} paired comparisons passed (separate from cases.txt)")
