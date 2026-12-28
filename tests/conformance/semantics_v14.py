"""Verify fd tests, shell options, byte handling, masks and checksum manifests."""

from pathlib import Path
import shlex
import stat
import subprocess
import sys
import tempfile


WINDOWS = sys.platform == "win32"


def run(exe, cwd, script, data=None):
    return subprocess.run([exe, "--noprofile", "--norc", "-c", script], cwd=cwd,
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
                expect([reference, fsh][i], cwd, f"{cmd} -c manifest",
                       b"lf: OK\nwith space: OK\nbinary: OK\n")


def main():
    fsh, reference = (str(Path(value).resolve(strict=True)) for value in sys.argv[1:])
    with tempfile.TemporaryDirectory(prefix="fsh-v14-") as directory:
        cwd = Path(directory)
        expect(fsh, cwd, "echo x | (test -p /dev/stdin && echo pipe); test ! -p /dev/stdin",
               b"pipe\n")
        physical(fsh, cwd)
        line_endings(fsh, cwd)
        masks(fsh, cwd)
        checksums(fsh, reference, cwd)
    print("Virtual descriptors, physical paths, line endings, masks and checksum manifests passed.")


if __name__ == "__main__":
    main()
