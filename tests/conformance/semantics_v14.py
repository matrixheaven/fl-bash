"""Verify shell options, descriptors, byte handling, manifests and new syntax."""

import json
import os
from pathlib import Path
import shlex
import stat
import subprocess
import sys
import tempfile


WINDOWS = sys.platform == "win32"


def run(exe, cwd, script, data=None, flags=()):
    return subprocess.run([exe, "--noprofile", "--norc", *flags, "-c", script], cwd=cwd,
                          stdin=subprocess.DEVNULL if data is None else None,
                          input=data, capture_output=True, timeout=12)


def expect(exe, cwd, script, stdout, data=None):
    result = run(exe, cwd, script, data)
    assert (result.returncode, result.stdout, result.stderr) == (0, stdout, b""), result


def physical(fsh, cwd):
    (cwd / "actual" / "child").mkdir(parents=True)
    if WINDOWS:
        subprocess.run(["cmd.exe", "/d", "/c", "mklink", "/J", "link", r"actual\child"],
                       cwd=cwd, capture_output=True, check=True, timeout=5)
    else:
        (cwd / "link").symlink_to("actual/child", target_is_directory=True)
    expect(fsh, cwd, """
        set -e
        cd -P .
        base=$PWD
        cd link
        [[ $PWD == "$base/link" ]]
        set -P
        [[ $- == *P* ]]
        shopt -qo physical
        [[ $(pwd) == "$base/actual/child" ]]
        [[ $(pwd -L) == "$base/link" ]]
        cd ..
        [[ $PWD == "$base/actual" ]]
        cd "$base"
        cd -L link
        [[ $PWD == "$base/link" ]]
        set +P
        [[ $- != *P* ]]
        ! shopt -qo physical
        cd ..
        [[ $PWD == "$base" ]]
        set -o history; shopt -qo history
        set +o history; ! shopt -qo history
        set -o ignoreeof; shopt -qo ignoreeof
    """, b"")


def line_endings(fsh, cwd):
    (cwd / "bytes").write_bytes(b"a\r\nb\nc\xff\0\r\nlast\r")
    expect(fsh, cwd, r"""IFS= read -r x < bytes; printf '%s' "$x" """,
           b"a" if WINDOWS else b"a\r")
    expect(fsh, cwd, r"""
        shopt -s strict_line_endings
        while IFS= read -r x || [[ -n $x ]]; do printf '[%s]' "$x"; done < bytes
        cat bytes | (IFS= read -r x; printf '[%s]' "$x")
        x=$(printf 'a\r\n\n'); printf '[%s]' "$x"
        mapfile -t lines < bytes; printf '[%s]' "${lines[0]}" "${lines[1]}" "${lines[3]}"
        printf 'a\r\n' | wc -c | tr -d ' '
    """, b"[a\r][b][c\xff\r][last\r][a\r][a\r][a\r][b][last\r]3\n")
    (cwd / "mixed").write_bytes(b"a\r\nb\nb\r\nlast")
    expect(fsh, cwd, "sed -i 's/^b/B/' mixed; cat mixed", b"a\r\nB\nB\r\nlast")
    expect(fsh, cwd, r"""awk 'NR==1 {printf "%d", length($0)}' mixed""", b"2")
    # Simple loop body exercises native buffered iteration over more than one window.
    (cwd / "buffered").write_bytes(b"x\r\n" * 20000)
    expect(fsh, cwd, r"""
        shopt -s strict_line_endings
        n=0; while IFS= read -r x; do ((n+=${#x})); done < buffered
        printf '%s' "$n"
    """, b"40000")


def options_and_language(fsh, reference, cwd):
    cases = [
        ("probe() { printf '%s:%s\\n' \"$assigned\" \"$*\"; }\nset -k\nprobe before assigned=yes; "
         "shopt -qo keyword && [[ $- == *k* ]]\nset +k\nprintf '[%s]\\n' ordinary=value",
         (0, b"yes:before\n[ordinary=value]\n", b"")),
        ("echo first\nset -v\n# comment\necho second\nset +v\necho third",
         (0, b"first\nsecond\nthird\n", b"# comment\necho second\nset +v\n")),
        (r'''declare -A map=([alpha]=start ['with space']=kept)
            f() { local -n ref=$1; ref[alpha]=updated; }
            f map; printf '%s/%s\n' "${map[alpha]}" "${map[with space]}"''',
         (0, b"updated/kept\n", b"")),
        (r'''set -E; trap 'printf "ERR:%s\n" "$?"' ERR
            f() { false; echo func; }
            f; (false; echo subshell)''',
         (0, b"ERR:1\nfunc\nERR:1\nsubshell\n", b"")),
        ("set -euo pipefail\nprintf 'before\\n'; (exit 17) | cat; echo missed",
         (17, b"before\n", b"")),
        ("shopt -s expand_aliases\nalias run='printf \"expanded\\n\"'; type -t run\nrun",
         (0, b"alias\nexpanded\n", b"")),
        (r"""compgen -W 'z a z b' -X a -P prefix- -S -suffix
            compgen -V entries -W '"two words" third "two words"' -- t
            printf '[%s]\n' "${entries[@]}" """,
         (0, b"prefix-z-suffix\nprefix-z-suffix\nprefix-b-suffix\n[two words]\n[third]\n[two words]\n", b"")),
    ]
    for script, expected in cases:
        for exe in (reference, fsh):
            result = run(exe, cwd, script)
            assert (result.returncode, result.stdout, result.stderr) == expected, (script, result)

    data = b"if true; then\n  echo first\nfi; echo same-line\necho missed\n"
    (cwd / "startup.env").write_bytes(b"echo env-one\necho env-two\n")
    (cwd / "sourced.sh").write_bytes(b"echo source-one\necho source-two\n")
    for script, stdout in [
        (data, b"first\nsame-line\n"),
        (b"# comment\n" + data, b""),
        (b". ./sourced.sh\necho missed\n", b"source-one\nsource-two\n"),
    ]:
        (cwd / "onecmd.sh").write_bytes(script)
        for exe in (reference, fsh):
            for args, stdin in [(("-t", "onecmd.sh"), None), (("-t", "-s"), script)]:
                result = subprocess.run([exe, "--noprofile", "--norc", *args], cwd=cwd,
                                        input=stdin, capture_output=True, timeout=8)
                assert (result.returncode, result.stdout, result.stderr) == (0, stdout, b""), result
    for exe in (reference, fsh):
        result = run(exe, cwd, "echo one; echo two\necho three", flags=("-t",))
        assert (result.returncode, result.stdout, result.stderr) == (0, b"one\ntwo\nthree\n", b""), result
        for flag, stdout in [("-v", b"last\n"), ("-nv", b"")]:
            result = run(exe, cwd, "echo last", flags=(flag,))
            assert (result.returncode, result.stdout, result.stderr) == (0, stdout, b"echo last\n"), result
        result = subprocess.run([exe, "--noprofile", "--norc", "-t", "-s"],
                                input=data, cwd=cwd, env=dict(os.environ, BASH_ENV="./startup.env"),
                                capture_output=True, timeout=8)
        assert (result.returncode, result.stdout, result.stderr) == (0, b"env-one\nenv-two\nfirst\nsame-line\n", b""), result

    # Current-environment substitutions introduced in Bash 5.3 are classified
    # explicitly. All entry points must reject them before running the payload.
    for syntax, stdout in [
        ('x=${ printf left; }; printf "%s" "$x"', b"left"),
        ('x=${| REPLY=right; }; printf "%s" "$x"', b"right"),
    ]:
        expect(reference, cwd, syntax, stdout)
        for flags in [(), ("-n",), ("--inspect",), ("--check=read-only",)]:
            rejected = run(fsh, cwd, syntax, flags=flags)
            assert rejected.returncode == 2 and b"current-shell command substitution" in rejected.stdout + rejected.stderr, rejected


def masks(fsh, cwd):
    runner = shlex.quote(Path(fsh).as_posix())
    expect(fsh, cwd, f"""
        umask 022
        (umask 077; : > private; mkdir private-dir; {runner} -c 'umask; : > nested-private')
        umask
        echo "$(umask 007; umask; : > group-private)"
        umask 027 | cat
        umask
        umask 077
        : > owner-only
        (umask 022; : > owner-only)
    """, b"0077\n0022\n0007\n0022\n")
    if not WINDOWS:
        for name, mode in [("private", 0o600), ("private-dir", 0o700),
                           ("nested-private", 0o600), ("group-private", 0o660),
                           ("owner-only", 0o600)]:
            assert stat.S_IMODE((cwd / name).stat().st_mode) == mode, name


def checksums(fsh, reference, cwd):
    for name, data in [("lf", b"a\n"), ("with space", b"a\r\n"), ("binary", b"\xff\0b")]:
        (cwd / name).write_bytes(data)
    for cmd in ["md5sum", "sha256sum"]:
        for flag in ["", "-b", "-t"]:
            args = f'{cmd} {flag} lf "with space" binary'
            results = [run(exe, cwd, args) for exe in [fsh, reference]]
            assert all(r.returncode == 0 and not r.stderr for r in results), results
            assert results[0].stdout == results[1].stdout, (cmd, flag, results)
            marker = b" *" if (flag == "-b" or WINDOWS and not flag) else b"  "
            assert marker + b"with space\n" in results[0].stdout, results[0]
            for i, result in enumerate(results):
                (cwd / "manifest").write_bytes(result.stdout)
                checked = run([reference, fsh][i], cwd, f"{cmd} -c manifest")
                assert (checked.returncode, checked.stderr) == (0, b""), checked
                # Coreutils versions differ in how they display a filename
                # in the status output; the manifest itself was compared above.
                assert checked.stdout in (b"lf: OK\nwith space: OK\nbinary: OK\n",
                                          b"lf: OK\n'with space': OK\nbinary: OK\n"), checked


def new_syntax(fsh, reference, cwd):
    cases = [
        (r'''PS3='pick> '; select word in one two; do
            printf '[%s,%s]\n' "$REPLY" "$word"; [[ $word == two ]] && break
        done''', b"\n7\n2\n", (0, b"[7,]\n[2,two]\n", b"1) one\n2) two\npick> 1) one\n2) two\npick> pick> ")),
        ("PS3='pick> '; select word in one two; do :; done", b"",
         (1, b"\n", b"1) one\n2) two\npick> ")),
        (r'''set -e; coproc cat
            p=$COPROC_PID; r=${COPROC[0]}; w=${COPROC[1]}
            printf 'one\n' >&"$w"; IFS= read -r line <&"$r"
            exec {w}>&-; wait "$p"; printf '[%s]\n' "$line"
        ''', None, (0, b"[one]\n", b"")),
    ]
    for script, data, expected in cases:
        for exe in (reference, fsh):
            result = run(exe, cwd, script, data)
            assert (result.returncode, result.stdout, result.stderr) == expected, result

    # Named coprocesses transfer more than the capacity of either pipe. Close
    # the original input descriptor before draining output so cat sees EOF.
    (cwd / "bulk").write_bytes(bytes(range(256)) * 1024)
    expect(fsh, cwd, r'''
        set -e
        coproc WORK { cat > received; cat received; exit 19; }
        p=$WORK_PID; r=${WORK[0]}; w=${WORK[1]}
        cat bulk >&"$w"
        exec {w}>&-
        cat <&"$r" > roundtrip
        if wait "$p"; then exit 90; else [[ $? == 19 ]]; fi
        coproc AGAIN { echo ready; }
        p=$AGAIN_PID; new=${AGAIN[0]}; input=${AGAIN[1]}
        [[ $r == "$new" ]]
        IFS= read -r line <&"$new"
        wait "$p"
        printf '%s\n' "$line"
        [[ ! -v AGAIN_PID && ! -v AGAIN[0] ]]
    ''', b"ready\n")
    expect(fsh, cwd, r'''
        set -e
        coproc OUTER {
            coproc INNER { echo nested; }
            inner=$INNER_PID; r=${INNER[0]}
            IFS= read -r line <&"$r"
            wait "$inner"
            echo "$line"
        }
        outer=$OUTER_PID; r=${OUTER[0]}
        IFS= read -r line <&"$r"
        wait "$outer"
        echo "$line"
        [[ ! -v OUTER_PID && ! -v INNER_PID ]]
    ''', b"nested\n")
    assert (cwd / "roundtrip").read_bytes() == (cwd / "bulk").read_bytes()
    for feature, syntax in [
        ("select", "select x in one; do : > touched; done"),
        ("coproc", "coproc WORK { : > touched; }"),
    ]:
        result = run(fsh, cwd, syntax, flags=("-n",))
        assert (result.returncode, result.stdout, result.stderr) == (0, b"", b""), result
        result = run(fsh, cwd, syntax, flags=("--inspect",))
        assert result.returncode == 0 and feature in json.loads(result.stdout)["features"], result
        result = run(fsh, cwd, syntax, flags=("--check=read-only",))
        assert result.returncode == 1, result
        assert not (cwd / "touched").exists()


def main():
    fsh, reference = (str(Path(value).resolve(strict=True)) for value in sys.argv[1:])
    with tempfile.TemporaryDirectory(prefix="fsh-v14-") as directory:
        cwd = Path(directory).resolve(strict=True)
        expect(fsh, cwd, "echo x | (test -p /dev/stdin && echo pipe); test ! -p /dev/stdin",
               b"pipe\n")
        physical(fsh, cwd)
        options_and_language(fsh, reference, cwd)
        line_endings(fsh, cwd)
        masks(fsh, cwd)
        checksums(fsh, reference, cwd)
        new_syntax(fsh, reference, cwd)
    print("Virtual descriptors, options, line endings, masks, manifests, select and coproc passed.")


if __name__ == "__main__":
    main()
