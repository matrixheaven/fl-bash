"""Verify shell options, descriptors, byte handling, manifests and new syntax."""

import json
import os
from pathlib import Path
import shlex
import stat
import struct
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

    # Bash 5.3 current-environment substitutions retain side effects. The | form
    # takes its value from a temporary REPLY and restores the caller's value.
    current_substitutions = [
        ('x=old; y=${ x=new; printf ok; }; printf "%s/%s" "$x" "$y"', b"new/ok"),
        ('REPLY=old; y=${| REPLY=new; }; printf "%s/%s" "$REPLY" "$y"', b"old/new"),
        ('target=old; declare -n REPLY=target; y=${| REPLY=new; }; printf "%s/%s" "$target" "$y"', b"old/new"),
        ('unset REPLY; y=${| REPLY="a\nb\n"; }; printf "%s/%s" "${REPLY-unset}" "$y"', b"unset/a\nb\n"),
        ('x=0; y=${ x=1; z=${ printf inner; }; printf "outer"; }; printf "%s/%s/%s" "$x" "$z" "$y"', b"1/inner/outer"),
        ('x=${ printf "trim\n\n"; }; printf "<%s>" "$x"', b"<trim>"),
        ('REPLY=outer; f() { local REPLY=local; x=${| REPLY=inner; }; printf "%s/%s" "$REPLY" "$x"; }; f; printf "/%s" "$REPLY"', b"local/inner/outer"),
        ('x=old; y=${ x=new; printf data > current-sub-out; }; printf "%s/%s" "$x" "$y"', b"new/"),
    ]
    for syntax, stdout in current_substitutions:
        expect(reference, cwd, syntax, stdout)
        expect(fsh, cwd, syntax, stdout)
    # Parse-only mode accepts syntax but cannot run it. Read-only inspection and
    # checking remain fail-closed because the construct executes a command.
    marker = cwd / "current-substitution-ran"
    syntax = f': > {shlex.quote(str(marker))}; x=${{ echo value; }}'
    parsed = run(fsh, cwd, syntax, flags=("-n",))
    assert parsed.returncode == 0 and not marker.exists(), parsed
    inspected = run(fsh, cwd, syntax, flags=("--inspect",))
    assert inspected.returncode == 0 and b'"verdict":"denied"' in inspected.stdout and not marker.exists(), inspected
    denied = run(fsh, cwd, syntax, flags=("--check=read-only",))
    assert denied.returncode == 1 and not marker.exists(), denied
    status_script = 'x=${ false; }; printf "status:%s" "$?"'
    for exe in (reference, fsh):
        result = run(exe, cwd, status_script)
        assert (result.returncode, result.stdout, result.stderr) == (0, b"status:1", b""), result


def argument_vectors(fsh, reference, cwd):
    probe = cwd / "argv_probe.py"
    probe.write_text("import json,sys; print(json.dumps(sys.argv[1:],ensure_ascii=False))\n", encoding="utf-8")
    vector_cwd = cwd / "argv-case"
    vector_cwd.mkdir()
    (vector_cwd / "visible").write_text("", encoding="utf-8")
    (vector_cwd / ".hidden").write_text("", encoding="utf-8")
    py = shlex.quote(sys.executable)
    script_path = shlex.quote(str(probe))
    script = f'''
        probe() {{ {py} {script_path} "$@"; }}
        unset u; empty=''; empty_array=(); sparse=(); sparse[2]=two; sparse[7]='seven words'
        probe "${{u-}}"
        probe ${{u-}}
        probe "$empty"
        probe "${{empty_array[@]}}"
        probe "${{sparse[@]}}"
        set -- 'one two' '' three; probe "$@"; probe "$*"
        set -- first second; probe "pre$@post"
        probe "${{u:-${{empty:-nested}}}}"
        IFS=:; probe "$*"
        unset IFS; probe no-match-*
        shopt -s dotglob; probe *
        f() {{ probe "$@"; }}; f 'function arg' 'second value'
        (probe 'subshell arg' '')
    '''
    expected = [
        [""], [], [""], [], ["two", "seven words"],
        ["one two", "", "three"], ["one two  three"], ["prefirst", "secondpost"],
        ["nested"], ["first:second"], ["no-match-*"], [".hidden", "visible"],
        ["function arg", "second value"], ["subshell arg", ""],
    ]
    import json
    for exe in (reference, fsh):
        result = run(exe, vector_cwd, script)
        try:
            actual = [json.loads(line.decode("utf-8")) for line in result.stdout.splitlines()]
        except (UnicodeDecodeError, json.JSONDecodeError) as error:
            raise AssertionError(result) from error
        assert result.returncode == 0 and result.stderr == b"" and actual == expected, result


def scopes_and_errors(fsh, reference, cwd):
    sourced = cwd / "source-args.sh"
    sourced.write_text('printf "source:%s:%s:%s\\n" "$#" "$1" "$2"; return 7\n', encoding="utf-8")
    cases = [
        ("x=global; target=before; f() { local x=local; declare -g made=global; local -n ref=target; ref=changed; }; f; printf '%s/%s/%s\\n' \"$x\" \"$made\" \"$target\"",
         b"global/global/changed\n"),
        (f"set -- parent arg; source {shlex.quote(str(sourced))} first 'two words'; st=$?; printf 'after:%s:%s:%s:%s\\n' \"$#\" \"$1\" \"$2\" \"$st\"",
         b"source:2:first:two words\nafter:2:parent:arg:7\n"),
        ("x=old; x=temp true; printf '%s\\n' \"$x\"; unset x; x=temp false; printf '%s:%s\\n' \"${x-unset}\" \"$?\"",
         b"old\nunset:1\n"),
        ("set -- parent arg; v=before; f() { v=changed; set -- child; false; }; if f; then :; fi; printf '%s:%s:%s:%s\\n' \"$v\" \"$#\" \"$1\" \"$2\"",
         b"changed:2:parent:arg\n"),
        ("set -E; trap 'printf \"ERR:%s:%s\\\\n\" \"$?\" \"$LINENO\"' ERR; f() { false; }; if f; then :; fi; false || :; (false); printf 'done\\n'",
         None),
        ("set -euo pipefail; false || :; if false; then :; fi; f() { false; echo suppressed; }; f || echo caught; (false || :); printf 'parent:%s\\n' \"$?\"",
         None),
    ]
    for script, expected in cases:
        left = run(reference, cwd, script)
        right = run(fsh, cwd, script)
        if expected is None:
            assert (right.returncode, right.stdout, right.stderr) == (left.returncode, left.stdout, left.stderr), (script, left, right)
        else:
            assert (left.returncode, left.stdout, left.stderr) == (0, expected, b""), left
            assert (right.returncode, right.stdout, right.stderr) == (0, expected, b""), right
    trap_script = '''set -E
        trap 'printf "ERR:%s:%s:%s\\n" "$?" "$LINENO" "${FUNCNAME[0]}"' ERR
        trap 'printf "EXIT:%s:%s\\n" "$?" "$LINENO"' EXIT
        f() { false; }
        if f; then :; fi
        false || :
        (false)
        false | true
        x=$(false)
        exit 0
    '''
    left = run(reference, cwd, trap_script)
    right = run(fsh, cwd, trap_script)
    assert (right.returncode, right.stdout, right.stderr) == (left.returncode, left.stdout, left.stderr), (left, right)
    return_script = '''set -T
        trap 'printf "RETURN:%s:%s\\n" "$?" "${FUNCNAME[0]}"' RETURN
        inner() { :; }
        outer() { inner; }
        outer
    '''
    left = run(reference, cwd, return_script)
    right = run(fsh, cwd, return_script)
    assert (right.returncode, right.stdout, right.stderr) == (left.returncode, left.stdout, left.stderr), (left, right)
    stack_script = '''inner() { printf "STACK:%s:%s:%s\\n" "${FUNCNAME[0]}" "${FUNCNAME[1]}" "${BASH_LINENO[0]}"; }
        outer() { inner; }
        outer
    '''
    left = run(reference, cwd, stack_script)
    right = run(fsh, cwd, stack_script)
    assert (right.returncode, right.stdout, right.stderr) == (left.returncode, left.stdout, left.stderr), (left, right)


def syntax_entry_points(fsh, reference, cwd):
    malformed = [
        "printf before; echo 'unterminated",
        "printf before; if true; then\necho inside\n",
        "printf before; while true; do\necho inside\n",
        "printf before; case x in x)\necho inside\n",
        "printf before; echo $(echo $(echo nested)",
    ]
    for index, source in enumerate(malformed):
        path = cwd / f"syntax-{index}.sh"
        path.write_text(source, encoding="utf-8")
        for exe in (reference, fsh):
            for mode in ("command", "stdin", "file"):
                if mode == "command":
                    args, data = ["-c", source], None
                elif mode == "stdin":
                    args, data = ["-s"], source.encode()
                else:
                    args, data = [str(path)], None
                result = subprocess.run([exe, "--noprofile", "--norc", *args], cwd=cwd,
                                        input=data, capture_output=True, timeout=8)
                assert result.returncode == 2 and result.stdout == b"" and result.stderr, (exe, mode, source, result)
    valid = "cat <<A <<B\nfirst\nA\nsecond\nB\n"
    for exe in (reference, fsh):
        result = run(exe, cwd, valid)
        assert (result.returncode, result.stdout, result.stderr) == (0, b"second\n", b""), result
    located = cwd / "located-syntax-error.sh"
    located.write_text("echo before\nif true; then\necho inside\n", encoding="utf-8")
    results = [subprocess.run([exe, "--noprofile", "--norc", str(located)], cwd=cwd,
                              capture_output=True, timeout=8) for exe in (reference, fsh)]
    for result in results:
        assert result.returncode == 2 and result.stdout == b"before\n" and b"line 4:" in result.stderr, result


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


def fallback_options(fsh, reference, cwd):
    # Different shells prefix diagnostics differently. Compare counts and
    # the actual fallback file as well as status and stdout.
    cases = [
        "exec fsh_missing_21; echo continued",
        "shopt -s execfail; exec fsh_missing_21; echo fallback:$?; echo saved > fallback",
        "shopt -s execfail; shopt -u execfail; exec fsh_missing_21; echo bad > fallback",
        "set -e; shopt -s execfail; exec fsh_missing_21; echo bad > fallback",
        "set -e; shopt -s execfail; if exec fsh_missing_21; then echo bad; else echo else:$?; fi",
        "shopt -s execfail; (exec fsh_missing_21; echo bad); echo outer:$?",
        "shopt -s execfail; exec fsh_missing_21 >missing21/out; echo next:$?",
        "shopt -s execfail; exec false; echo bad > fallback",
        f"shopt -s execfail; exec {shlex.quote(Path(reference).as_posix())} -c 'exit 127'; echo bad",
        "mkdir sub; d=sub; shopt -s cdable_vars; cd d && echo ok",
        "mkdir '中 文'; d='中 文'; shopt -s cdable_vars; cd -P d; echo \"$?/${PWD##*/}\"",
        "shopt -s cdable_vars; d=; cd d; echo empty:$?",
        "shopt -s cdable_vars; d=missing21; cd d; echo missing:$?",
    ]
    for script in cases:
        results = []
        for exe in (reference, fsh):
            with tempfile.TemporaryDirectory(dir=cwd) as folder:
                result = run(exe, folder, script)
                marker = Path(folder) / "fallback"
                results.append((result.returncode, result.stdout, len(result.stderr.splitlines()),
                                marker.read_bytes() if marker.exists() else None))
        assert results[0] == results[1], (script, results)
    print(f"execfail and cdable_vars: {len(cases)} comparisons passed")


def ranges_and_errors(fsh, reference, cwd):
    with tempfile.TemporaryDirectory(dir=cwd) as folder:
        for stem in ("B", "m", "é", "-"):
            (Path(folder) / (stem + ".txt")).touch()
        for locale in ("C", "en_US.UTF-8"):
            if locale != "C" and not WINDOWS:
                locales = subprocess.run(["locale", "-a"], capture_output=True).stdout.lower()
                if b"en_us.utf8" not in locales.replace(b"-", b""):
                    print("en_US.UTF-8 unavailable, skipping non-C comparison")
                    continue
            script = "LC_ALL=" + locale + "\n" + r"""
for opt in -s -u -s; do
    shopt "$opt" globasciiranges
    for mode in -u -s; do
        shopt "$mode" nocaseglob nocasematch
        for pat in '[a-z]' '[A-Z]' '[!a-z]' '[-a]'; do
            for x in B é m -; do
                case $x in $pat) printf y;; *) printf n;; esac
                if [[ $x == $pat ]]; then printf y; else printf n; fi
            done
            set -- $pat.txt
            echo "$#"
        done
    done
done"""
            results = [run(exe, folder, script) for exe in (reference, fsh)]
            assert all(r.returncode == 0 and not r.stderr for r in results), results
            assert results[0].stdout == results[1].stdout, (locale, [r.stdout for r in results])
        for flag in ("-s", "-u"):
            script = f"shopt {flag} gnu_errfmt\nfsh_missing_22"
            for exe in (reference, fsh):
                r = run(exe, folder, script)
                loc = b":2: " if flag == "-s" else b": line 2: "
                assert r.returncode == 127 and not r.stdout and len(r.stderr.splitlines()) == 1, r
                assert loc + b"fsh_missing_22: command not found" in r.stderr, r
    print("range collation and diagnostic locations passed")


def translation_and_nolog(fsh, reference, cwd):
    script = """for flag in +o -o +o; do
    set "$flag" nolog
    shopt -qo nolog
    echo $?
    case :$SHELLOPTS: in *:nolog:*) echo listed;; *) echo absent;; esac
done"""
    for exe in (reference, fsh):
        expect(exe, cwd, script, b"1\nabsent\n0\nlisted\n1\nabsent\n")

    # A self-contained MO fixture, without a dependency on msgfmt or installed catalogs.
    messages = {"": "Content-Type: text/plain; charset=UTF-8\n",
                "hello": "你好 $name", "hi $name": "Hi $name",
                "literal": "$(touch unexpected-marker)"}
    count = len(messages)
    data = bytearray(struct.pack("<7I", 0x950412de, 0, count, 28, 28 + 8 * count, 0, 0))
    body = bytearray()
    for column in (0, 1):
        for pair in sorted(messages.items()):
            entry = pair[column].encode()
            data.extend(struct.pack("<II", len(entry), 28 + 16 * count + len(body)))
            body.extend(entry + b"\0")
    with tempfile.TemporaryDirectory(dir=cwd) as folder:
        root = Path(folder)
        catalog = root / "en_US/LC_MESSAGES/demo.mo"
        catalog.parent.mkdir(parents=True)
        catalog.write_bytes(data + body)
        env = dict(os.environ, LC_ALL="en_US.UTF-8", LANGUAGE="", TEXTDOMAIN="demo",
                   TEXTDOMAINDIR=root.as_posix(), BASH_ENV="", ENV="")
        script = r"""name=世界
echo $"hello" $"hi $name" "hello"
shopt -s noexpand_translation
echo $"hello" $"hi $name" $"miss $name"
shopt -u noexpand_translation
echo $"hello"
"""
        expected = "你好 世界 Hi 世界 hello\n你好 $name Hi $name miss 世界\n你好 世界\n".encode()
        for exe in (fsh, reference):
            if exe == reference and not WINDOWS:
                # A minimal Bash build may lack NLS or a non-C locale.
                continue
            result = subprocess.run([exe, "--noprofile", "--norc", "-c", script],
                                    env=env, cwd=root, capture_output=True, timeout=5)
            assert (result.returncode, result.stdout, result.stderr) == (0, expected, b""), result
        result = subprocess.run([fsh, "-c", 'echo $"literal"'], env=env, cwd=root,
                                capture_output=True, timeout=5)
        assert result.stdout == b"$(touch unexpected-marker)\n" and not (root / "unexpected-marker").exists(), result
    print("offline translations and nolog state passed")


def main():
    fsh, reference = (str(Path(value).resolve(strict=True)) for value in sys.argv[1:])
    with tempfile.TemporaryDirectory(prefix="fsh-v14-") as directory:
        cwd = Path(directory).resolve(strict=True)
        expect(fsh, cwd, "echo x | (test -p /dev/stdin && echo pipe); test ! -p /dev/stdin",
               b"pipe\n")
        physical(fsh, cwd)
        fallback_options(fsh, reference, cwd)
        ranges_and_errors(fsh, reference, cwd)
        translation_and_nolog(fsh, reference, cwd)
        options_and_language(fsh, reference, cwd)
        argument_vectors(fsh, reference, cwd)
        scopes_and_errors(fsh, reference, cwd)
        syntax_entry_points(fsh, reference, cwd)
        line_endings(fsh, cwd)
        masks(fsh, cwd)
        checksums(fsh, reference, cwd)
        new_syntax(fsh, reference, cwd)
    print("Virtual descriptors, options, line endings, masks, manifests, select and coproc passed.")


if __name__ == "__main__":
    main()
